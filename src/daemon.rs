use crate::config::{self, Config};
use crate::highlight::CompiledHighlighter;
use crate::logging::LogOptions;
use crate::model::{
    PortInfo, QuickCommand, ReadResult, RuntimeInfo, SerialProfile, SessionStatus, DEFAULT_SESSION,
};
use crate::session::Session;
use anyhow::{bail, Result};
use bytes::Bytes;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, Mutex, RwLock};
use uuid::Uuid;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct QuickCommandExecution {
    pub name: String,
    pub lines: usize,
    pub line_delay_ms: u64,
    pub sent_bytes: usize,
    pub started_async: bool,
}

#[derive(Debug, Clone)]
pub enum DaemonEvent {
    SessionConnected {
        session: String,
        profile_name: String,
        port: String,
        baudrate: u32,
        highlight_preset: Option<String>,
        profile: SerialProfile,
    },
    SessionDisconnected {
        session: String,
        unexpected: bool,
        reason: Option<String>,
        port: Option<String>,
        profile_name: Option<String>,
    },
    ConfigUpdated,
    ShowPanel {
        panel: String,
        terminal_hwnd: isize,
    },
    Notice {
        session: Option<String>,
        text: String,
    },
}

pub struct UiSubscriberGuard {
    count: Arc<AtomicUsize>,
    closed_seq: Arc<AtomicUsize>,
}

impl Drop for UiSubscriberGuard {
    fn drop(&mut self) {
        self.count.fetch_sub(1, Ordering::AcqRel);
        self.closed_seq.fetch_add(1, Ordering::AcqRel);
    }
}

#[derive(Clone)]
pub struct Daemon {
    config: Arc<RwLock<Config>>,
    config_path: Option<PathBuf>,
    sessions: Arc<RwLock<HashMap<String, Arc<Session>>>>,
    session_aliases: Arc<RwLock<HashMap<String, String>>>,
    reservations: Arc<Mutex<HashSet<String>>>,
    runtime: Arc<RwLock<Option<RuntimeInfo>>>,
    live_token: Arc<RwLock<String>>,
    events: broadcast::Sender<DaemonEvent>,
    pending_panel: Arc<std::sync::Mutex<Option<(String, isize, Instant)>>>,
    active_ui_subscribers: Arc<AtomicUsize>,
    ui_closed_seq: Arc<AtomicUsize>,
}

impl Daemon {
    pub fn new(config: Config) -> Self {
        Self::with_config_path(config, Some(config::config_path()))
    }

    pub fn with_config_path(config: Config, config_path: Option<PathBuf>) -> Self {
        let initial_token = config
            .service
            .mcp_token
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().simple().to_string());
        let (events, _) = broadcast::channel(64);
        Self {
            config: Arc::new(RwLock::new(config)),
            config_path,
            sessions: Arc::new(RwLock::new(HashMap::new())),
            session_aliases: Arc::new(RwLock::new(HashMap::new())),
            reservations: Arc::new(Mutex::new(HashSet::new())),
            runtime: Arc::new(RwLock::new(None)),
            live_token: Arc::new(RwLock::new(initial_token)),
            events,
            pending_panel: Arc::new(std::sync::Mutex::new(None)),
            active_ui_subscribers: Arc::new(AtomicUsize::new(0)),
            ui_closed_seq: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn enter_ui_subscriber(&self) -> UiSubscriberGuard {
        self.active_ui_subscribers.fetch_add(1, Ordering::AcqRel);
        UiSubscriberGuard {
            count: self.active_ui_subscribers.clone(),
            closed_seq: self.ui_closed_seq.clone(),
        }
    }

    pub fn has_active_ui(&self) -> bool {
        self.active_ui_subscribers.load(Ordering::Acquire) > 0
    }

    pub fn ui_closed_seq(&self) -> usize {
        self.ui_closed_seq.load(Ordering::Acquire)
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.events.subscribe()
    }

    pub fn push_ui_panel(&self, panel: &str, terminal_hwnd: isize) {
        if let Ok(mut pending) = self.pending_panel.lock() {
            *pending = Some((panel.to_string(), terminal_hwnd, Instant::now()));
        }
        let _ = self.events.send(DaemonEvent::ShowPanel {
            panel: panel.to_string(),
            terminal_hwnd,
        });
    }

    pub fn take_recent_pending_panel(&self, max_age: Duration) -> Option<(String, isize)> {
        let mut guard = self.pending_panel.lock().ok()?;
        let (panel, hwnd, at) = guard.take()?;
        if at.elapsed() <= max_age {
            Some((panel, hwnd))
        } else {
            None
        }
    }

    pub fn notify(&self, text: impl Into<String>) {
        let _ = self.events.send(DaemonEvent::Notice {
            session: None,
            text: text.into(),
        });
    }

    pub fn notify_session(&self, session: impl Into<String>, text: impl Into<String>) {
        let _ = self.events.send(DaemonEvent::Notice {
            session: Some(session.into()),
            text: text.into(),
        });
    }

    pub async fn resolve_session_id(&self, requested: &str) -> String {
        if self.sessions.read().await.contains_key(requested) {
            return requested.to_string();
        }
        self.session_aliases
            .read()
            .await
            .get(requested)
            .cloned()
            .unwrap_or_else(|| requested.to_string())
    }

    pub async fn register_session_alias(&self, alias: &str, target: &str) {
        if alias == target || alias.trim().is_empty() {
            return;
        }
        self.session_aliases
            .write()
            .await
            .insert(alias.to_string(), target.to_string());
    }

    pub async fn detach_alias(&self, alias: &str) -> Option<String> {
        if self.sessions.read().await.contains_key(alias) {
            return None;
        }
        self.session_aliases.write().await.remove(alias)
    }

    pub async fn find_connected_session_by_port(
        &self,
        port: &str,
    ) -> Option<(String, SerialProfile, SessionStatus)> {
        let target = port.trim();
        if target.is_empty() {
            return None;
        }
        let sessions = self.sessions.read().await;
        let mut matches: Vec<_> = sessions
            .iter()
            .filter(|(_, s)| {
                s.state() == "connected" && s.profile().port.eq_ignore_ascii_case(target)
            })
            .map(|(id, s)| (id.clone(), s.profile().clone(), s.status()))
            .collect();
        matches.sort_by(|(a, _, _), (b, _, _)| {
            (a != DEFAULT_SESSION, a.as_str()).cmp(&(b != DEFAULT_SESSION, b.as_str()))
        });
        matches.into_iter().next()
    }

    pub async fn find_connected_session(
        &self,
        session_id: &str,
    ) -> Option<(String, SerialProfile, SessionStatus)> {
        let resolved = self.resolve_session_id(session_id).await;
        let sessions = self.sessions.read().await;
        let s = sessions.get(&resolved)?;
        if s.state() == "connected" {
            Some((resolved, s.profile().clone(), s.status()))
        } else {
            None
        }
    }

    pub async fn find_any_connected_session(
        &self,
    ) -> Option<(String, SerialProfile, SessionStatus)> {
        let sessions = self.sessions.read().await;
        let mut connected: Vec<_> = sessions
            .iter()
            .filter(|(_, s)| s.state() == "connected")
            .map(|(id, s)| (id.clone(), s.profile().clone(), s.status()))
            .collect();
        connected.sort_by(|(a, _, _), (b, _, _)| {
            (a != DEFAULT_SESSION, a.as_str()).cmp(&(b != DEFAULT_SESSION, b.as_str()))
        });
        connected.into_iter().next()
    }

    pub fn live_token_store(&self) -> Arc<RwLock<String>> {
        self.live_token.clone()
    }

    pub async fn set_live_token(&self, token: String) {
        *self.live_token.write().await = token.clone();
        let mut rt_guard = self.runtime.write().await;
        if let Some(rt) = rt_guard.as_mut() {
            rt.ipc.token = token;
            if let Ok(json) = serde_json::to_string_pretty(&*rt) {
                let path = config::runtime_path();
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(path, json);
            }
        }
    }

    pub async fn live_token(&self) -> String {
        self.live_token.read().await.clone()
    }

    pub async fn config_snapshot(&self) -> Config {
        self.config.read().await.clone()
    }

    pub async fn update_config<F>(&self, updater: F) -> Result<Config>
    where
        F: FnOnce(&mut Config) -> Result<()>,
    {
        let mut guard = self.config.write().await;
        let mut next = guard.clone();
        updater(&mut next)?;
        next.normalize();
        next.validate_highlights()?;
        if let Some(path) = &self.config_path {
            next.save_to(path)?;
        }
        *guard = next.clone();
        drop(guard);
        let _ = self.events.send(DaemonEvent::ConfigUpdated);
        Ok(next)
    }

    pub async fn replace_config(&self, mut next: Config) -> Result<Config> {
        next.normalize();
        next.validate_highlights()?;
        if let Some(path) = &self.config_path {
            next.save_to(path)?;
        }
        let maybe_static = next.service.mcp_token.clone();
        {
            let mut guard = self.config.write().await;
            *guard = next.clone();
        }
        if let Some(tok) = maybe_static {
            if !tok.is_empty() && tok != self.live_token().await {
                self.set_live_token(tok).await;
                self.notify("MCP token updated and active immediately");
            }
        }
        let _ = self.events.send(DaemonEvent::ConfigUpdated);
        Ok(next)
    }

    pub async fn refresh_mcp_token(&self, custom: Option<String>) -> Result<String> {
        let token = custom
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| Uuid::new_v4().simple().to_string());
        if !token.is_ascii() {
            bail!("MCP token must contain ASCII characters only");
        }
        self.update_config(|cfg| {
            cfg.service.mcp_token = Some(token.clone());
            Ok(())
        })
        .await?;
        self.set_live_token(token.clone()).await;
        self.notify("MCP token refreshed and active immediately");
        Ok(token)
    }

    pub async fn upsert_profile(&self, profile: SerialProfile) -> Result<Config> {
        self.update_config(|cfg| cfg.upsert_profile(profile)).await
    }

    pub async fn delete_profile(&self, name: &str) -> Result<Config> {
        self.update_config(|cfg| {
            if !cfg.delete_profile(name) {
                bail!("profile not found: {name}");
            }
            Ok(())
        })
        .await
    }

    pub async fn upsert_quick_command(&self, cmd: QuickCommand) -> Result<Config> {
        self.update_config(|cfg| cfg.upsert_quick_command(cmd))
            .await
    }

    pub async fn delete_quick_command(&self, name: &str) -> Result<Config> {
        self.update_config(|cfg| {
            if !cfg.delete_quick_command(name) {
                bail!("quick command not found: {name}");
            }
            Ok(())
        })
        .await
    }

    pub async fn set_runtime_info(&self, info: RuntimeInfo) {
        *self.live_token.write().await = info.ipc.token.clone();
        *self.runtime.write().await = Some(info);
    }

    pub async fn runtime_info(&self) -> Option<RuntimeInfo> {
        self.runtime.read().await.clone()
    }

    pub async fn connect(
        &self,
        session_id: Option<String>,
        profile: SerialProfile,
    ) -> Result<SessionStatus> {
        self.connect_with_policy(session_id, profile, true).await
    }

    pub async fn connect_preserving_live_peers(
        &self,
        session_id: Option<String>,
        profile: SerialProfile,
    ) -> Result<SessionStatus> {
        self.connect_with_policy(session_id, profile, false).await
    }

    async fn connect_with_policy(
        &self,
        session_id: Option<String>,
        mut profile: SerialProfile,
        release_live_peers: bool,
    ) -> Result<SessionStatus> {
        let id = session_id
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_SESSION.to_string());
        if profile.name.is_empty() {
            profile.name = id.clone();
        }
        if profile.port.is_empty() {
            bail!("serial port is required");
        }

        {
            let mut reservations = self.reservations.lock().await;
            if !reservations.insert(id.clone()) {
                bail!("session connection already in progress: {id}");
            }
        }
        let already_connected = {
            let sessions = self.sessions.read().await;
            sessions
                .get(&id)
                .map(|existing| existing.state() == "connected")
                .unwrap_or(false)
        };
        if already_connected {
            self.reservations.lock().await.remove(&id);
            bail!("session already exists: {id}");
        }

        let cfg = self.config_snapshot().await;
        if cfg.service.auto_release_port_conflict {
            let release = crate::instance::release_port_holders_with_policy(
                &profile.port,
                true,
                release_live_peers,
            )
            .await;
            if release.total_released() > 0 {
                self.notify_session(
                    &id,
                    format!(
                        "Released {} from {} leftover/existing instance(s)",
                        release.port,
                        release.total_released()
                    ),
                );
            }
        }
        let log_dir = cfg.effective_log_dir();
        let log_options = LogOptions {
            format: cfg.service.log_format,
            timestamp: cfg.service.log_timestamp,
        };
        let profile_name_copy = profile.name.clone();
        let port_copy = profile.port.clone();
        let baud_copy = profile.baudrate;
        let highlight_preset_copy = match cfg.profile(&profile.name) {
            Some(saved_prof) => saved_prof.highlight_preset.clone(),
            None => profile.highlight_preset.clone(),
        };
        let profile_event_copy = profile.clone();
        let opened = Session::open(
            id.clone(),
            profile,
            cfg.service.rx_capacity,
            cfg.service.tx_queue,
            log_dir.as_deref(),
            log_options,
        )
        .await;
        let session = match opened {
            Ok(session) => session,
            Err(error) => {
                self.reservations.lock().await.remove(&id);
                return Err(error);
            }
        };
        let status = session.status();
        let mut sessions = self.sessions.write().await;
        if let Some(existing) = sessions.get(&id) {
            if existing.state() == "connected" {
                drop(sessions);
                session.stop();
                self.reservations.lock().await.remove(&id);
                bail!("session already exists: {id}");
            }
        }
        if let Some(old) = sessions.remove(&id) {
            old.stop();
        }
        sessions.insert(id.clone(), session.clone());
        drop(sessions);
        self.session_aliases.write().await.remove(&id);
        self.reservations.lock().await.remove(&id);
        crate::instance::update_current_port(
            Some(port_copy.clone()),
            Some(profile_name_copy.clone()),
            Some(baud_copy),
        );

        let daemon_watch = self.clone();
        let watched_id = id.clone();
        let watched_session = session.clone();
        let mut stop_rx = watched_session.subscribe_stop();
        tokio::spawn(async move {
            loop {
                if *stop_rx.borrow() {
                    break;
                }
                if stop_rx.changed().await.is_err() {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            if watched_session.was_manual_stop() {
                return;
            }
            daemon_watch
                .handle_unexpected_session_exit(&watched_id, &watched_session)
                .await;
        });

        let _ = self.events.send(DaemonEvent::SessionConnected {
            session: id,
            profile_name: profile_name_copy,
            port: port_copy,
            baudrate: baud_copy,
            highlight_preset: highlight_preset_copy,
            profile: profile_event_copy,
        });
        Ok(status)
    }

    #[cfg(test)]
    pub(crate) async fn insert_test_session(&self, session: Arc<Session>) {
        let id = session.id().to_string();
        self.sessions
            .write()
            .await
            .insert(id.clone(), session.clone());
        let daemon_watch = self.clone();
        let watched_id = id;
        let mut stop_rx = session.subscribe_stop();
        tokio::spawn(async move {
            loop {
                if *stop_rx.borrow() {
                    break;
                }
                if stop_rx.changed().await.is_err() {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            if session.was_manual_stop() {
                return;
            }
            daemon_watch
                .handle_unexpected_session_exit(&watched_id, &session)
                .await;
        });
    }

    async fn handle_unexpected_session_exit(&self, session_id: &str, exited: &Arc<Session>) {
        let (removed, next_active) = {
            let mut guard = self.sessions.write().await;
            let matches = guard
                .get(session_id)
                .is_some_and(|current| Arc::ptr_eq(current, exited));
            if !matches {
                return;
            }
            let removed = guard.remove(session_id);
            let next = guard
                .values()
                .find(|s| s.state() == "connected")
                .map(|s| s.profile().clone());
            (removed, next)
        };

        let Some(removed) = removed else {
            return;
        };
        self.purge_aliases_targeting(session_id).await;
        let _ = removed.flush_log().await;
        match next_active {
            Some(prof) => crate::instance::update_current_port(
                Some(prof.port),
                Some(prof.name),
                Some(prof.baudrate),
            ),
            None => crate::instance::update_current_port(None, None, None),
        }
        let prof = removed.profile();
        let reason = removed
            .last_error()
            .unwrap_or_else(|| "serial port disconnected unexpectedly".to_string());
        let _ = self.events.send(DaemonEvent::SessionDisconnected {
            session: session_id.to_string(),
            unexpected: true,
            reason: Some(reason),
            port: Some(prof.port.clone()),
            profile_name: Some(prof.name.clone()),
        });
    }

    async fn purge_aliases_targeting(&self, target: &str) {
        self.session_aliases
            .write()
            .await
            .retain(|_, v| v != target);
    }

    pub async fn disconnect(&self, session_id: &str) -> Result<()> {
        let resolved = self.resolve_session_id(session_id).await;
        let (session, next_active) = {
            let mut guard = self.sessions.write().await;
            let removed = guard.remove(&resolved);
            let next = guard
                .values()
                .find(|s| s.state() == "connected")
                .map(|s| s.profile().clone());
            (removed, next)
        };
        if let Some(session) = session {
            session.stop_and_wait(Duration::from_millis(600)).await;
            self.purge_aliases_targeting(&resolved).await;
            match next_active {
                Some(prof) => crate::instance::update_current_port(
                    Some(prof.port),
                    Some(prof.name),
                    Some(prof.baudrate),
                ),
                None => crate::instance::update_current_port(None, None, None),
            }
            let prof = session.profile();
            let _ = self.events.send(DaemonEvent::SessionDisconnected {
                session: resolved,
                unexpected: false,
                reason: None,
                port: Some(prof.port.clone()),
                profile_name: Some(prof.name.clone()),
            });
            return Ok(());
        }
        bail!("session not found: {session_id}");
    }

    pub async fn session(&self, session_id: &str) -> Result<Arc<Session>> {
        let resolved = self.resolve_session_id(session_id).await;
        self.sessions
            .read()
            .await
            .get(&resolved)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("session not found: {session_id}"))
    }

    pub async fn subscribe(
        &self,
        session_id: &str,
    ) -> Result<(Arc<Session>, broadcast::Receiver<Bytes>)> {
        let session = self.session(session_id).await?;
        let receiver = session.subscribe();
        Ok((session, receiver))
    }

    pub async fn send(&self, session_id: &str, data: Bytes) -> Result<usize> {
        self.session(session_id).await?.send(data).await
    }

    pub async fn execute_quick_cmd(
        &self,
        session_id: &str,
        name: &str,
        wait: bool,
    ) -> Result<QuickCommandExecution> {
        let config = self.config_snapshot().await;
        let command = config
            .quick_command(name)
            .ok_or_else(|| anyhow::anyhow!("quick command not found: {name}"))?;
        let frames = crate::ipc::encode_quick_command_frames(&command)?;
        let line_count = frames.len();
        let delay_ms = command.line_delay_ms;
        let session = self.session(session_id).await?;
        if session.state() != "connected" {
            bail!("session {session_id} is not connected");
        }

        if !wait && line_count > 1 && delay_ms > 0 {
            let cmd_name = command.name.clone();
            let daemon = self.clone();
            let notice_sess = session.id().to_string();
            tokio::spawn(async move {
                if let Err(err) = session
                    .send_frames(frames, Duration::from_millis(delay_ms))
                    .await
                {
                    daemon.notify_session(
                        notice_sess,
                        format!("Quick command '{cmd_name}' failed: {err}"),
                    );
                }
            });
            return Ok(QuickCommandExecution {
                name: command.name,
                lines: line_count,
                line_delay_ms: delay_ms,
                sent_bytes: 0,
                started_async: true,
            });
        }

        let sent_bytes = session
            .send_frames(frames, Duration::from_millis(delay_ms))
            .await?;
        Ok(QuickCommandExecution {
            name: command.name,
            lines: line_count,
            line_delay_ms: delay_ms,
            sent_bytes,
            started_async: false,
        })
    }

    pub async fn read(
        &self,
        session_id: &str,
        cursor: u64,
        max_bytes: usize,
    ) -> Result<ReadResult> {
        Ok(self.session(session_id).await?.read(cursor, max_bytes))
    }

    pub async fn status(&self, session_id: &str) -> Result<SessionStatus> {
        Ok(self.session(session_id).await?.status())
    }

    pub async fn resolve_session_highlighter(
        &self,
        session_id: &str,
    ) -> Option<CompiledHighlighter> {
        let session = self.session(session_id).await.ok()?;
        let prof = session.profile();
        let cfg = self.config_snapshot().await;
        let preset_name = match cfg.profile(&prof.name) {
            Some(saved) => saved.highlight_preset,
            None => prof.highlight_preset.clone(),
        };
        let rules = cfg.resolve_highlight_rules(preset_name.as_deref())?;
        CompiledHighlighter::compile(&rules).ok()
    }

    pub async fn list_sessions(&self) -> Vec<SessionStatus> {
        let sessions = self.sessions.read().await;
        let mut result: Vec<_> = sessions.values().map(|session| session.status()).collect();
        result.sort_by(|left, right| left.session.cmp(&right.session));
        result
    }

    pub async fn list_ports(&self) -> Result<Vec<PortInfo>> {
        tokio::task::spawn_blocking(list_ports_sync).await?
    }
}

fn list_ports_sync() -> Result<Vec<PortInfo>> {
    let ports = serialport::available_ports()?;
    Ok(ports
        .into_iter()
        .filter(|info| crate::win32::is_dos_device_present(&info.port_name))
        .map(|info| {
            let mut result = PortInfo {
                port: info.port_name,
                description: String::new(),
                hardware_id: String::new(),
                vid: None,
                pid: None,
                serial_number: None,
                manufacturer: None,
                product: None,
            };
            match info.port_type {
                serialport::SerialPortType::UsbPort(usb) => {
                    result.description = usb
                        .product
                        .clone()
                        .unwrap_or_else(|| "USB serial".to_string());
                    result.hardware_id = format!("USB VID={:04x} PID={:04x}", usb.vid, usb.pid);
                    result.vid = Some(usb.vid);
                    result.pid = Some(usb.pid);
                    result.serial_number = usb.serial_number;
                    result.manufacturer = usb.manufacturer;
                    result.product = usb.product;
                }
                serialport::SerialPortType::BluetoothPort => {
                    result.description = "Bluetooth serial".to_string();
                    result.hardware_id = "Bluetooth".to_string();
                }
                serialport::SerialPortType::PciPort => {
                    result.description = "PCI serial".to_string();
                    result.hardware_id = "PCI".to_string();
                }
                serialport::SerialPortType::Unknown => {
                    result.description = "Serial port".to_string();
                }
            }
            result
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{Daemon, DaemonEvent};
    use crate::config::Config;
    use crate::model::{QuickCommand, SerialProfile};
    use crate::session::Session;
    use std::time::Duration;

    #[tokio::test]
    async fn daemon_updates_and_persists_config() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let daemon = Daemon::with_config_path(Config::default(), Some(cfg_path.clone()));

        daemon
            .upsert_profile(SerialProfile {
                name: "uart0".to_string(),
                port: "COM9".to_string(),
                ..Default::default()
            })
            .await
            .unwrap();
        daemon
            .upsert_quick_command(QuickCommand {
                name: "ver".to_string(),
                data: "AT+GMR".to_string(),
                ..Default::default()
            })
            .await
            .unwrap();

        let reloaded = Config::load_from(&cfg_path).unwrap();
        assert_eq!(reloaded.profiles.len(), 1);
        assert_eq!(reloaded.profiles[0].name, "uart0");
        assert_eq!(reloaded.quick_commands.len(), 1);
        assert_eq!(reloaded.quick_commands[0].name, "ver");
    }

    #[tokio::test]
    async fn unexpected_session_drop_emits_error_disconnect_and_cleans_session() {
        let daemon = Daemon::with_config_path(Config::default(), None);
        let mut rx = daemon.subscribe_events();
        let sess = Session::test_dummy(
            "local",
            SerialProfile {
                name: "COM8-debug".to_string(),
                port: "COM8".to_string(),
                baudrate: 921600,
                ..Default::default()
            },
        );
        daemon.insert_test_session(sess.clone()).await;

        sess.simulate_unexpected_drop("serial RX error: device unplugged");
        let ev = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        match ev {
            DaemonEvent::SessionDisconnected {
                session,
                unexpected,
                reason,
                port,
                ..
            } => {
                assert_eq!(session, "local");
                assert!(unexpected);
                assert_eq!(port.as_deref(), Some("COM8"));
                assert!(reason
                    .as_deref()
                    .is_some_and(|r| r.contains("device unplugged")));
            }
            other => panic!("unexpected daemon event: {other:?}"),
        }
        assert!(daemon.session("local").await.is_err());
    }

    #[test]
    fn ui_subscriber_guard_tracks_active_and_closed_seq() {
        let daemon = Daemon::with_config_path(Config::default(), None);
        assert!(!daemon.has_active_ui());
        let initial_seq = daemon.ui_closed_seq();

        let guard = daemon.enter_ui_subscriber();
        assert!(daemon.has_active_ui());
        assert_eq!(daemon.ui_closed_seq(), initial_seq);

        drop(guard);
        assert!(!daemon.has_active_ui());
        assert_eq!(daemon.ui_closed_seq(), initial_seq + 1);
    }
}
