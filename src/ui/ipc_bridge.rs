use crate::config::Config;
use crate::daemon::QuickCommandExecution;
use crate::instance::{CleanupReport, InstanceInfo, ReleaseReport};
use crate::ipc::{self, IpcEvent, IpcResponse};
use crate::model::{IpcEndpoint, PortInfo, RuntimeInfo, SerialProfile, SessionStatus, UiLanguage};
use crate::ui::i18n;
use crate::win32;
use crate::wire::{read_frame, write_frame};
use anyhow::{bail, Context, Result};
use eframe::egui;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, Mutex};
use std::time::Duration;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::sync::oneshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupPanel {
    Connect,
    QuickCmds,
    Settings,
}

impl PopupPanel {
    pub fn from_name(name: &str) -> Self {
        match name {
            "quick_cmds" => Self::QuickCmds,
            "settings" | "config" => Self::Settings,
            _ => Self::Connect,
        }
    }

    pub fn title(&self, lang: UiLanguage) -> &'static str {
        let t = i18n::tr(lang);
        match self {
            Self::Connect => t.win_connect,
            Self::QuickCmds => t.win_quick_cmds,
            Self::Settings => t.win_settings,
        }
    }

    pub fn size(&self) -> [f32; 2] {
        match self {
            Self::Connect => [640.0, 580.0],
            Self::QuickCmds => [740.0, 580.0],
            Self::Settings => [980.0, 720.0],
        }
    }

    pub fn min_size(&self) -> [f32; 2] {
        match self {
            Self::Connect => [560.0, 490.0],
            Self::QuickCmds => [620.0, 480.0],
            Self::Settings => [860.0, 620.0],
        }
    }
}

#[derive(Debug, Clone)]
pub enum UiSignal {
    ShowPanelReady {
        panel: PopupPanel,
        terminal_hwnd: isize,
        snapshot: Box<SnapshotData>,
    },
    PortsUpdated(Vec<PortInfo>),
    InstancesUpdated(Vec<InstanceInfo>),
    ParentClosed,
}

#[derive(Debug, Clone)]
pub struct SnapshotData {
    pub config: Config,
    pub ports: Vec<PortInfo>,
    pub status: Option<SessionStatus>,
    pub runtime: Option<RuntimeInfo>,
    pub log_path: Option<String>,
    pub instances: Vec<InstanceInfo>,
}

pub struct IpcBridge {
    endpoint: IpcEndpoint,
    session: String,
    rt: Option<tokio::runtime::Runtime>,
    listener_shutdown: Arc<Mutex<Option<oneshot::Sender<()>>>>,
}

impl Drop for IpcBridge {
    fn drop(&mut self) {
        self.begin_shutdown();
        if let Some(rt) = self.rt.take() {
            rt.shutdown_timeout(Duration::from_millis(40));
        }
    }
}

impl IpcBridge {
    pub fn new(endpoint: IpcEndpoint, session: String) -> Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .context("create UI tokio runtime")?;
        Ok(Self {
            endpoint,
            session,
            rt: Some(rt),
            listener_shutdown: Arc::new(Mutex::new(None)),
        })
    }

    fn rt(&self) -> &tokio::runtime::Runtime {
        self.rt.as_ref().expect("IPC bridge runtime active")
    }

    pub fn begin_shutdown(&self) {
        if let Ok(mut guard) = self.listener_shutdown.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(());
            }
        }
    }

    pub fn start_panel_listener(
        &self,
        ctx: egui::Context,
        tx: std_mpsc::Sender<UiSignal>,
        popup_hwnd: Arc<AtomicIsize>,
        prewarm: bool,
    ) {
        let endpoint = self.endpoint.clone();
        let session = self.session.clone();
        let (shut_tx, shut_rx) = oneshot::channel();
        if let Ok(mut guard) = self.listener_shutdown.lock() {
            *guard = Some(shut_tx);
        }
        self.rt().spawn(async move {
            let clean_exit = listen_ui_events(
                &endpoint,
                &session,
                ctx.clone(),
                tx.clone(),
                &popup_hwnd,
                prewarm,
                shut_rx,
            )
            .await;
            if !matches!(clean_exit, Ok(true)) {
                let _ = tx.send(UiSignal::ParentClosed);
                ctx.request_repaint();
            }
        });
    }

    pub fn spawn_async_refresh(
        &self,
        ctx: egui::Context,
        tx: std_mpsc::Sender<UiSignal>,
        panel: PopupPanel,
    ) {
        let _guard = self.rt().enter();
        spawn_async_refresh_inner(self.endpoint.clone(), ctx, tx, panel);
    }

    pub fn fetch_fast_snapshot(&self) -> Result<SnapshotData> {
        let endpoint = self.endpoint.clone();
        let session = self.session.clone();
        self.rt()
            .block_on(async move { fetch_fast_snapshot_async(&endpoint, &session).await })
    }

    pub fn fetch_snapshot(&self) -> Result<SnapshotData> {
        self.fetch_fast_snapshot()
    }

    pub fn list_ports(&self) -> Result<Vec<PortInfo>> {
        let endpoint = self.endpoint.clone();
        self.rt().block_on(async move {
            let val = ipc::request(&endpoint, ipc::request_with_defaults("list_ports")).await?;
            Ok(serde_json::from_value(
                val.get("ports")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!([])),
            )?)
        })
    }

    pub fn connect(&self, profile: SerialProfile) -> Result<SessionStatus> {
        let endpoint = self.endpoint.clone();
        let session = self.session.clone();
        self.rt().block_on(async move {
            let mut req = ipc::request_with_defaults("connect");
            req.session = Some(session);
            req.profile = Some(profile);
            let val = ipc::request(&endpoint, req).await?;
            Ok(serde_json::from_value(val)?)
        })
    }

    pub fn disconnect(&self) -> Result<()> {
        let endpoint = self.endpoint.clone();
        let session = self.session.clone();
        self.rt().block_on(async move {
            let mut req = ipc::request_with_defaults("disconnect");
            req.session = Some(session);
            ipc::request(&endpoint, req).await?;
            Ok(())
        })
    }

    pub fn run_quick_cmd(&self, name: &str) -> Result<QuickCommandExecution> {
        let endpoint = self.endpoint.clone();
        let session = self.session.clone();
        let name = name.to_string();
        self.rt().block_on(async move {
            let mut req = ipc::request_with_defaults("run_quick_cmd");
            req.session = Some(session);
            req.name = Some(name);
            req.wait = false;
            let val = ipc::request(&endpoint, req).await?;
            Ok(serde_json::from_value(val)?)
        })
    }

    pub fn save_config(&self, config: &Config) -> Result<Config> {
        let endpoint = self.endpoint.clone();
        let cfg = config.clone();
        self.rt().block_on(async move {
            let mut req = ipc::request_with_defaults("save_config");
            req.config = Some(cfg);
            let val = ipc::request(&endpoint, req).await?;
            Ok(serde_json::from_value(val)?)
        })
    }

    pub fn refresh_mcp_token(&self) -> Result<String> {
        let endpoint = self.endpoint.clone();
        self.rt().block_on(async move {
            let val =
                ipc::request(&endpoint, ipc::request_with_defaults("refresh_mcp_token")).await?;
            val.get("token")
                .and_then(|v| v.as_str())
                .map(String::from)
                .ok_or_else(|| anyhow::anyhow!("missing token in response"))
        })
    }

    pub fn list_instances(&self) -> Result<Vec<InstanceInfo>> {
        let endpoint = self.endpoint.clone();
        self.rt().block_on(async move {
            let val = ipc::request(&endpoint, ipc::request_with_defaults("list_instances")).await?;
            Ok(serde_json::from_value(
                val.get("instances")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!([])),
            )?)
        })
    }

    pub fn release_port(&self, port: &str, force: bool) -> Result<ReleaseReport> {
        let endpoint = self.endpoint.clone();
        let port = port.to_string();
        self.rt().block_on(async move {
            let mut req = ipc::request_with_defaults("release_port");
            req.name = Some(port);
            req.force = force;
            let val = ipc::request(&endpoint, req).await?;
            Ok(serde_json::from_value(val)?)
        })
    }

    pub fn cleanup_instances(
        &self,
        target_pid: Option<u32>,
        force_all: bool,
    ) -> Result<CleanupReport> {
        let endpoint = self.endpoint.clone();
        self.rt().block_on(async move {
            let mut req = ipc::request_with_defaults("cleanup_instances");
            req.name = target_pid.map(|p| p.to_string());
            req.force = force_all;
            let val = ipc::request(&endpoint, req).await?;
            Ok(serde_json::from_value(val)?)
        })
    }
}

fn parse_snapshot_value(val: serde_json::Value) -> Result<SnapshotData> {
    let config: Config = serde_json::from_value(
        val.get("config")
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("missing config in get_snapshot"))?,
    )?;
    let status = val
        .get("status")
        .cloned()
        .and_then(|v| serde_json::from_value::<Option<SessionStatus>>(v).ok())
        .flatten();
    let runtime = val
        .get("runtime")
        .cloned()
        .and_then(|v| serde_json::from_value::<Option<RuntimeInfo>>(v).ok())
        .flatten();
    let log_path = val
        .get("log_path")
        .and_then(|v| v.as_str())
        .map(String::from);

    Ok(SnapshotData {
        config,
        ports: Vec::new(),
        status,
        runtime,
        log_path,
        instances: Vec::new(),
    })
}

async fn connect_authenticated_ipc(
    endpoint: &IpcEndpoint,
) -> Result<(OwnedReadHalf, OwnedWriteHalf)> {
    let address = endpoint.address();
    let stream = TcpStream::connect(&address)
        .await
        .with_context(|| format!("connect IPC {address}"))?;
    let (mut reader, mut writer) = stream.into_split();

    let mut hello = ipc::request_with_defaults("hello");
    hello.token = Some(endpoint.token.clone());
    write_frame(&mut writer, &serde_json::to_vec(&hello)?).await?;
    let hello_frame = tokio::time::timeout(Duration::from_secs(5), read_frame(&mut reader))
        .await?
        .context("read hello")?
        .ok_or_else(|| anyhow::anyhow!("IPC closed on hello"))?;
    let hello_resp: IpcResponse = serde_json::from_slice(&hello_frame)?;
    if !hello_resp.ok {
        bail!("IPC auth failed");
    }
    Ok((reader, writer))
}

async fn fetch_fast_snapshot_async(endpoint: &IpcEndpoint, session: &str) -> Result<SnapshotData> {
    let mut req = ipc::request_with_defaults("get_snapshot");
    req.session = Some(session.to_string());
    let val = ipc::request(endpoint, req).await?;
    parse_snapshot_value(val)
}

async fn fetch_snapshot_persistent(
    rpc: &mut Option<(OwnedReadHalf, OwnedWriteHalf)>,
    endpoint: &IpcEndpoint,
    session: &str,
) -> Result<SnapshotData> {
    for _attempt in 0..2 {
        if rpc.is_none() {
            *rpc = Some(connect_authenticated_ipc(endpoint).await?);
        }
        let (reader, writer) = rpc.as_mut().expect("rpc populated");
        let mut req = ipc::request_with_defaults("get_snapshot");
        req.session = Some(session.to_string());
        let io_res: Result<SnapshotData> = tokio::time::timeout(Duration::from_secs(2), async {
            write_frame(writer, &serde_json::to_vec(&req)?).await?;
            let Some(frame) = read_frame(reader).await? else {
                bail!("persistent IPC closed");
            };
            let resp: IpcResponse = serde_json::from_slice(&frame)?;
            if !resp.ok {
                bail!(resp.error.unwrap_or_else(|| "get_snapshot failed".into()));
            }
            parse_snapshot_value(resp.result.unwrap_or(serde_json::Value::Null))
        })
        .await
        .context("get_snapshot timed out")?;
        match io_res {
            Ok(snap) => return Ok(snap),
            Err(_) => {
                *rpc = None;
            }
        }
    }
    fetch_fast_snapshot_async(endpoint, session).await
}

fn spawn_async_refresh_inner(
    endpoint: IpcEndpoint,
    ctx: egui::Context,
    tx: std_mpsc::Sender<UiSignal>,
    panel: PopupPanel,
) {
    match panel {
        PopupPanel::QuickCmds => {}
        PopupPanel::Connect => {
            tokio::spawn(async move {
                if let Ok(val) =
                    ipc::request(&endpoint, ipc::request_with_defaults("list_ports")).await
                {
                    if let Some(ports_val) = val.get("ports").cloned() {
                        if let Ok(ports) = serde_json::from_value::<Vec<PortInfo>>(ports_val) {
                            if tx.send(UiSignal::PortsUpdated(ports)).is_ok() {
                                ctx.request_repaint();
                            }
                        }
                    }
                }
            });
        }
        PopupPanel::Settings => {
            tokio::spawn(async move {
                let ep_ports = endpoint.clone();
                let ep_inst = endpoint;
                let ports_fut = ipc::request(&ep_ports, ipc::request_with_defaults("list_ports"));
                let inst_fut = ipc::request(&ep_inst, ipc::request_with_defaults("list_instances"));
                let (ports_res, inst_res) = tokio::join!(ports_fut, inst_fut);
                if let Ok(val) = ports_res {
                    if let Some(ports_val) = val.get("ports").cloned() {
                        if let Ok(ports) = serde_json::from_value::<Vec<PortInfo>>(ports_val) {
                            let _ = tx.send(UiSignal::PortsUpdated(ports));
                        }
                    }
                }
                if let Ok(val) = inst_res {
                    if let Some(inst_val) = val.get("instances").cloned() {
                        if let Ok(instances) = serde_json::from_value::<Vec<InstanceInfo>>(inst_val)
                        {
                            let _ = tx.send(UiSignal::InstancesUpdated(instances));
                        }
                    }
                }
                ctx.request_repaint();
            });
        }
    }
}

async fn listen_ui_events(
    endpoint: &IpcEndpoint,
    session: &str,
    ctx: egui::Context,
    tx: std_mpsc::Sender<UiSignal>,
    popup_hwnd: &AtomicIsize,
    prewarm: bool,
    mut shutdown_rx: oneshot::Receiver<()>,
) -> Result<bool> {
    let (mut reader, mut writer) = connect_authenticated_ipc(endpoint).await?;

    let sub = ipc::request_with_defaults("subscribe_ui");
    write_frame(&mut writer, &serde_json::to_vec(&sub)?).await?;
    let sub_frame = tokio::time::timeout(Duration::from_secs(5), read_frame(&mut reader))
        .await?
        .context("read subscribe_ui")?
        .ok_or_else(|| anyhow::anyhow!("IPC closed on subscribe_ui"))?;
    let sub_resp: IpcResponse = serde_json::from_slice(&sub_frame)?;
    if !sub_resp.ok {
        bail!("subscribe_ui failed");
    }

    // Keep an authenticated persistent RPC socket open so subsequent popup openings fetch
    // config + status in a single loopback frame (~0.1ms) without TCP/auth handshake overhead.
    let mut rpc_conn = connect_authenticated_ipc(endpoint).await.ok();

    loop {
        tokio::select! {
            _ = &mut shutdown_rx => {
                let closing = ipc::request_with_defaults("ui_closing");
                if let Ok(bytes) = serde_json::to_vec(&closing) {
                    let _ = tokio::time::timeout(
                        Duration::from_millis(25),
                        write_frame(&mut writer, &bytes),
                    )
                    .await;
                }
                return Ok(true);
            }
            frame_res = read_frame(&mut reader) => {
                let Some(frame) = frame_res? else {
                    break;
                };
                let Ok(val) = serde_json::from_slice::<serde_json::Value>(&frame) else {
                    continue;
                };
                if val.get("kind").and_then(|v| v.as_str()) == Some("event") {
                    if let Ok(ev) = serde_json::from_value::<IpcEvent>(val) {
                        if ev.event == "show_panel" {
                            let panel = PopupPanel::from_name(ev.panel.as_deref().unwrap_or("connect"));
                            let hwnd = ev.terminal_hwnd.unwrap_or(0);
                            if let Ok(snapshot) = fetch_snapshot_persistent(&mut rpc_conn, endpoint, session).await {
                                if tx
                                    .send(UiSignal::ShowPanelReady {
                                        panel,
                                        terminal_hwnd: hwnd,
                                        snapshot: Box::new(snapshot),
                                    })
                                    .is_err()
                                {
                                    break;
                                }
                                spawn_async_refresh_inner(endpoint.clone(), ctx.clone(), tx.clone(), panel);
                                ctx.request_repaint();
                                if prewarm {
                                    let wnd = popup_hwnd.load(Ordering::Acquire);
                                    if wnd != 0 {
                                        win32::prepare_and_wake_popup_async(wnd, hwnd, panel.size());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(false)
}
