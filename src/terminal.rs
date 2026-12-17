use crate::daemon::{Daemon, DaemonEvent};
use crate::highlight::{CompiledHighlighter, StreamHighlighter};
use crate::ipc::{IpcEvent, IpcRequest, IpcResponse};
use crate::model::{IpcEndpoint, SerialProfile};
use crate::win32;
use crate::wire::{read_frame, write_frame};
use crate::wt;
use anyhow::{bail, Context, Result};
use base64::Engine;
use bytes::Bytes;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

struct RawModeGuard {
    _ime: Option<win32::ImeDisableGuard>,
}

impl RawModeGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode().context("enable terminal raw mode")?;
        let ime = win32::ImeDisableGuard::enter();
        Ok(Self { _ime: ime })
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
    }
}

struct UiChildGuard {
    child: Option<Child>,
    _job: Option<win32::ChildJobGuard>,
    endpoint: IpcEndpoint,
    session: String,
    spawn_closed_seq: usize,
}

impl UiChildGuard {
    fn new(endpoint: IpcEndpoint, session: String) -> Self {
        Self {
            child: None,
            _job: None,
            endpoint,
            session,
            spawn_closed_seq: 0,
        }
    }

    fn prewarm(&mut self, closed_seq: usize) {
        let already_alive = match self.child.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        };
        if already_alive {
            return;
        }
        self._job = None;
        self.spawn_closed_seq = closed_seq;
        self.child = spawn_ui_process(&self.endpoint, &self.session, "connect", 0, true);
        if let Some(child) = &self.child {
            self._job = win32::ChildJobGuard::attach(child);
            win32::allow_set_foreground_pid(child.id());
        }
    }

    /// Returns true if a live/starting popup host handles the request via IPC;
    /// spawns a fresh pre-warmed popup host if no live host is present.
    fn open_or_switch(
        &mut self,
        panel: &str,
        terminal_hwnd: isize,
        ui_subscribed: bool,
        closed_seq: usize,
    ) -> bool {
        let already_alive = match self.child.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        };
        let child_is_closing = !ui_subscribed && closed_seq != self.spawn_closed_seq;
        if already_alive && !child_is_closing {
            if let Some(child) = &self.child {
                win32::allow_set_foreground_pid(child.id());
            }
            win32::allow_set_foreground();
            return true;
        }
        win32::allow_set_foreground();
        self._job = None;
        self.spawn_closed_seq = closed_seq;
        self.child = spawn_ui_process(&self.endpoint, &self.session, panel, terminal_hwnd, true);
        if let Some(child) = &self.child {
            self._job = win32::ChildJobGuard::attach(child);
            win32::allow_set_foreground_pid(child.id());
        }
        // Always push the target panel so the pre-warmed host immediately shows `panel` once ready.
        false
    }

    fn poll_unexpected_exit(&mut self) -> Option<String> {
        let child = self.child.as_mut()?;
        match child.try_wait() {
            Ok(Some(status)) => {
                self.child = None;
                self._job = None;
                if status.success() {
                    None
                } else {
                    Some(format!(
                        "Popup UI exited abnormally ({status}); crash log: {}",
                        crate::config::config_dir().join("last_crash.log").display()
                    ))
                }
            }
            Ok(None) | Err(_) => None,
        }
    }
}

impl Drop for UiChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn spawn_ui_process(
    endpoint: &IpcEndpoint,
    session: &str,
    panel: &str,
    terminal_hwnd: isize,
    prewarm: bool,
) -> Option<Child> {
    let exe = std::env::current_exe().ok()?;
    let mut cmd = Command::new(exe);
    cmd.arg("ui")
        .arg("--panel")
        .arg(panel)
        .arg("--address")
        .arg(endpoint.address())
        .arg("--token")
        .arg(&endpoint.token)
        .arg("--session")
        .arg(session)
        .arg("--terminal-hwnd")
        .arg(terminal_hwnd.to_string());
    if prewarm {
        cmd.arg("--prewarm");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn().ok()
}

enum OutItem {
    Raw(Vec<u8>),
    SerialRx(Vec<u8>),
    SetHighlighter(Option<CompiledHighlighter>),
}

/// Ensures every byte written to Windows Console `stdout` is valid UTF-8 so raw
/// non-UTF-8 serial bytes (e.g. bootloader/binary dumps) never trigger
/// `InvalidData` ("Windows stdio in console mode does not support writing non-UTF-8 byte sequences").
struct ConsoleUtf8Buffer {
    pending: [u8; 4],
    pending_len: usize,
    out: Vec<u8>,
}

impl ConsoleUtf8Buffer {
    fn new() -> Self {
        Self {
            pending: [0; 4],
            pending_len: 0,
            out: Vec::with_capacity(4096),
        }
    }

    fn has_pending_utf8(&self) -> bool {
        self.pending_len > 0
    }

    fn len(&self) -> usize {
        self.out.len()
    }

    fn is_empty(&self) -> bool {
        self.out.is_empty()
    }

    fn push(&mut self, bytes: &[u8]) {
        let mut rest = bytes;

        while self.pending_len > 0 && !rest.is_empty() {
            if self.pending_len < self.pending.len() {
                self.pending[self.pending_len] = rest[0];
                self.pending_len += 1;
                rest = &rest[1..];
            } else {
                // Defensive cap: max UTF-8 scalar is 4 bytes, so pending_len==4 must resolve below.
                self.flush_orphan();
                break;
            }
            loop {
                match std::str::from_utf8(&self.pending[..self.pending_len]) {
                    Ok(s) => {
                        self.out.extend_from_slice(s.as_bytes());
                        self.pending_len = 0;
                        break;
                    }
                    Err(err) => {
                        let valid = err.valid_up_to();
                        if valid > 0 {
                            self.out.extend_from_slice(&self.pending[..valid]);
                        }
                        if let Some(bad_len) = err.error_len() {
                            self.out.extend_from_slice("\u{FFFD}".as_bytes());
                            let consumed = (valid + bad_len).min(self.pending_len);
                            self.pending.copy_within(consumed..self.pending_len, 0);
                            self.pending_len -= consumed;
                            if self.pending_len == 0 {
                                break;
                            }
                        } else {
                            if valid > 0 {
                                self.pending.copy_within(valid..self.pending_len, 0);
                                self.pending_len -= valid;
                            }
                            break;
                        }
                    }
                }
            }
        }

        while !rest.is_empty() {
            match std::str::from_utf8(rest) {
                Ok(s) => {
                    self.out.extend_from_slice(s.as_bytes());
                    break;
                }
                Err(err) => {
                    let valid = err.valid_up_to();
                    if valid > 0 {
                        self.out.extend_from_slice(&rest[..valid]);
                    }
                    if let Some(bad_len) = err.error_len() {
                        self.out.extend_from_slice("\u{FFFD}".as_bytes());
                        rest = &rest[valid + bad_len..];
                    } else {
                        let rem = &rest[valid..];
                        let take = rem.len().min(4);
                        self.pending[..take].copy_from_slice(&rem[..take]);
                        self.pending_len = take;
                        break;
                    }
                }
            }
        }
    }

    fn flush_orphan(&mut self) {
        while self.pending_len > 0 {
            match std::str::from_utf8(&self.pending[..self.pending_len]) {
                Ok(s) => {
                    self.out.extend_from_slice(s.as_bytes());
                    self.pending_len = 0;
                }
                Err(err) => {
                    let valid = err.valid_up_to();
                    if valid > 0 {
                        self.out.extend_from_slice(&self.pending[..valid]);
                    }
                    self.out.extend_from_slice("\u{FFFD}".as_bytes());
                    let bad = err.error_len().unwrap_or(self.pending_len - valid).max(1);
                    let consumed = (valid + bad).min(self.pending_len);
                    self.pending.copy_within(consumed..self.pending_len, 0);
                    self.pending_len -= consumed;
                }
            }
        }
    }

    async fn flush_to(&mut self, stdout: &mut tokio::io::Stdout) -> Result<()> {
        let _ = stdout;
        if self.out.is_empty() {
            return Ok(());
        }
        let chunk = std::mem::take(&mut self.out);
        tokio::task::spawn_blocking(move || -> Result<()> {
            use std::io::Write as _;
            let mut handle = std::io::stdout().lock();
            handle.write_all(&chunk).context("write stdout")?;
            handle.flush().context("flush stdout")?;
            Ok(())
        })
        .await
        .context("stdout writer task panicked")??;
        Ok(())
    }
}

pub async fn run_bridge(
    daemon: Daemon,
    ipc_endpoint: IpcEndpoint,
    session: String,
    initial_profile: Option<SerialProfile>,
) -> Result<()> {
    win32::install_console_ctrl_handler();
    let had_console = win32::has_live_console();
    let _raw_guard = RawModeGuard::enter()?;
    let mut ui_child = UiChildGuard::new(ipc_endpoint, session.clone());

    let (out_tx, mut out_rx) = mpsc::channel::<OutItem>(256);
    let stop = Arc::new(AtomicBool::new(false));

    let out_stop = stop.clone();
    let mut output_task = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        let mut hl_buf = Vec::new();
        let mut console = ConsoleUtf8Buffer::new();
        let mut idle_utf8_ticks = 0u8;
        let mut highlighter = StreamHighlighter::new(None);
        let mut ticker = tokio::time::interval(Duration::from_millis(10));
        loop {
            tokio::select! {
                item = out_rx.recv() => {
                    let Some(item) = item else {
                        out_stop.store(true, Ordering::Release);
                        break;
                    };
                    match item {
                        OutItem::Raw(data) => {
                            highlighter.flush_all(&mut hl_buf);
                            if !hl_buf.is_empty() {
                                console.push(&hl_buf);
                                hl_buf.clear();
                            }
                            console.push(&data);
                        }
                        OutItem::SerialRx(data) => {
                            highlighter.feed(&data, &mut hl_buf);
                            if !hl_buf.is_empty() {
                                console.push(&hl_buf);
                                hl_buf.clear();
                            }
                        }
                        OutItem::SetHighlighter(compiled) => {
                            highlighter.set_compiled(compiled, &mut hl_buf);
                            if !hl_buf.is_empty() {
                                console.push(&hl_buf);
                                hl_buf.clear();
                            }
                        }
                    }
                    idle_utf8_ticks = 0;
                    if console.len() >= 16 * 1024 {
                        if let Err(err) = console.flush_to(&mut stdout).await {
                            out_stop.store(true, Ordering::Release);
                            return Err(err);
                        }
                    }
                }
                _ = ticker.tick() => {
                    highlighter.flush_idle(&mut hl_buf);
                    if !hl_buf.is_empty() {
                        console.push(&hl_buf);
                        hl_buf.clear();
                        idle_utf8_ticks = 0;
                    } else if console.has_pending_utf8() {
                        idle_utf8_ticks = idle_utf8_ticks.saturating_add(1);
                        if idle_utf8_ticks >= 4 {
                            console.flush_orphan();
                            idle_utf8_ticks = 0;
                        }
                    }
                    if !console.is_empty() {
                        if let Err(err) = console.flush_to(&mut stdout).await {
                            out_stop.store(true, Ordering::Release);
                            return Err(err);
                        }
                    }
                }
            }
        }
        highlighter.flush_all(&mut hl_buf);
        if !hl_buf.is_empty() {
            console.push(&hl_buf);
            hl_buf.clear();
        }
        console.flush_orphan();
        console.flush_to(&mut stdout).await?;
        Ok::<(), anyhow::Error>(())
    });

    let cfg = daemon.config_snapshot().await;
    let mut local_echo = cfg.ui.local_echo;

    let ver = env!("CARGO_PKG_VERSION");
    if let Some(rt) = daemon.runtime_info().await {
        if rt.mcp_enabled {
            notify(
                &out_tx,
                &format!("zero-serial v{ver} | MCP: {}", rt.mcp_endpoint),
            )
            .await;
        } else {
            notify(&out_tx, &format!("zero-serial v{ver}")).await;
        }
    } else {
        notify(&out_tx, &format!("zero-serial v{ver}")).await;
    }
    notify(
        &out_tx,
        "Shortcuts: Ctrl+O Connect | Ctrl+K Settings | Ctrl+E Quick Cmds | Ctrl+U Echo | Ctrl+\\ Quit",
    )
    .await;
    wt::set_terminal_title("zero-serial · Disconnected");

    // Subscribe to daemon events before initial connect so we catch SessionConnected
    let mut daemon_events = daemon.subscribe_events();
    ui_child.prewarm(daemon.ui_closed_seq());
    let mut rx_forwarder: Option<JoinHandle<()>> = None;
    let mut bound_profile: Option<SerialProfile> = None;
    let mut is_connected = false;
    let mut can_quick_reconnect = false;
    let mut reconnect_in_flight = false;
    let mut hinted_since_disconnect = false;
    let (reconnect_tx, mut reconnect_rx) =
        mpsc::channel::<std::result::Result<(), (SerialProfile, String)>>(4);

    if let Some(profile) = initial_profile {
        bound_profile = Some(profile.clone());
        if let Err(err) = daemon.connect(Some(session.clone()), profile.clone()).await {
            can_quick_reconnect = true;
            wt::set_terminal_title(&format!("zero-serial · Disconnected ({})", profile.port));
            notify_colored(
                &out_tx,
                "\x1b[33m",
                &format!(
                    "Connect failed ({} @ {}): {err:#}",
                    profile.port, profile.baudrate
                ),
            )
            .await;
            notify(
                &out_tx,
                "Press Enter to quick-reconnect, or Ctrl+O to change port",
            )
            .await;
        }
    } else if cfg.serial.auto_connect {
        if let Some(default_name) = &cfg.serial.default_profile {
            if let Some(profile) = cfg.profile(default_name) {
                bound_profile = Some(profile.clone());
                if let Err(err) = daemon.connect(Some(session.clone()), profile.clone()).await {
                    can_quick_reconnect = true;
                    wt::set_terminal_title(&format!(
                        "zero-serial · Disconnected ({})",
                        profile.port
                    ));
                    notify_colored(
                        &out_tx,
                        "\x1b[33m",
                        &format!(
                            "Auto-connect failed ({} @ {}): {err:#}",
                            profile.port, profile.baudrate
                        ),
                    )
                    .await;
                    notify(
                        &out_tx,
                        "Press Enter to quick-reconnect, or Ctrl+O to change port",
                    )
                    .await;
                }
            }
        }
    }

    // Spawn blocking stdin key reader
    let (key_tx, mut key_rx) = mpsc::channel::<crossterm::event::KeyEvent>(128);
    let key_stop = stop.clone();
    let mut key_task = tokio::task::spawn_blocking(move || -> Result<()> {
        loop {
            if key_stop.load(Ordering::Acquire) || win32::is_console_close_requested() {
                break;
            }
            match event::poll(Duration::from_millis(25)) {
                Ok(true) => match event::read() {
                    Ok(Event::Key(key)) => {
                        if key.kind == KeyEventKind::Press && key_tx.blocking_send(key).is_err() {
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(err) => return Err(anyhow::Error::from(err).context("read console event")),
                },
                Ok(false) => {}
                Err(err) => return Err(anyhow::Error::from(err).context("poll console event")),
            }
        }
        Ok(())
    });

    let (tx_in_tx, mut tx_in_rx) = mpsc::channel::<Vec<u8>>(256);
    let tx_daemon = daemon.clone();
    let tx_session = session.clone();
    let tx_out = out_tx.clone();
    let tx_stop = stop.clone();
    let tx_task = tokio::spawn(async move {
        let mut notified_unconnected = false;
        while let Some(bytes) = tx_in_rx.recv().await {
            if tx_stop.load(Ordering::Acquire) {
                break;
            }
            match tokio::time::timeout(
                Duration::from_secs(2),
                tx_daemon.send(&tx_session, Bytes::from(bytes)),
            )
            .await
            {
                Ok(Ok(_)) => {
                    notified_unconnected = false;
                }
                Ok(Err(err)) => {
                    if !notified_unconnected {
                        notified_unconnected = true;
                        notify(&tx_out, &format!("TX aborted ({err})")).await;
                    }
                }
                Err(_) => {
                    notify(
                        &tx_out,
                        "Serial TX timed out (port stalled); Ctrl+O / Ctrl+\\ remain active",
                    )
                    .await;
                }
            }
        }
    });

    let mut liveness_tick = tokio::time::interval(Duration::from_millis(250));
    let mut key_done = false;
    let mut output_done = false;
    let mut exit_err: Option<anyhow::Error> = None;

    loop {
        tokio::select! {
            res = &mut key_task => {
                key_done = true;
                match res {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => exit_err = Some(err),
                    Err(err) => exit_err = Some(anyhow::anyhow!("terminal input task panicked: {err}")),
                }
                break;
            }
            res = &mut output_task => {
                output_done = true;
                match res {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => exit_err = Some(err),
                    Err(err) => exit_err = Some(anyhow::anyhow!("terminal output task panicked: {err}")),
                }
                break;
            }
            _ = liveness_tick.tick() => {
                if let Some(msg) = ui_child.poll_unexpected_exit() {
                    notify(&out_tx, &msg).await;
                }
                if win32::is_console_close_requested()
                    || (had_console && !win32::has_live_console())
                {
                    break;
                }
            }
            ev = daemon_events.recv() => {
                match ev {
                    Ok(DaemonEvent::SessionConnected {
                        session: ev_sess,
                        profile_name,
                        port,
                        baudrate,
                        highlight_preset,
                        profile,
                    }) if ev_sess == session => {
                        bound_profile = Some(profile);
                        is_connected = true;
                        can_quick_reconnect = false;
                        reconnect_in_flight = false;
                        hinted_since_disconnect = false;
                        if let Some(task) = rx_forwarder.take() {
                            task.abort();
                        }
                        let compiled = daemon.resolve_session_highlighter(&session).await;
                        let _ = out_tx.send(OutItem::SetHighlighter(compiled)).await;
                        if let Ok((_sess, rx)) = daemon.subscribe(&session).await {
                            rx_forwarder = Some(spawn_rx_forwarder(rx, out_tx.clone()));
                        }
                        let title = if matches!(profile_name.as_str(), "" | "manual" | "cli" | "local") {
                            format!("zero-serial · {port} @ {baudrate}")
                        } else {
                            format!("{profile_name} · {port} @ {baudrate}")
                        };
                        wt::set_terminal_title(&title);
                        let hl_tag = match highlight_preset.as_deref() {
                            Some(name) => format!(" [Highlight: {name}]"),
                            None => String::new(),
                        };
                        notify(&out_tx, &format!("Connected {port} @ {baudrate}{hl_tag}")).await;
                    }
                    Ok(DaemonEvent::SessionDisconnected {
                        session: ev_sess,
                        unexpected,
                        reason,
                        port,
                        profile_name,
                    }) if ev_sess == session => {
                        if let Some(task) = rx_forwarder.take() {
                            task.abort();
                        }
                        let _ = out_tx.send(OutItem::SetHighlighter(None)).await;
                        is_connected = false;
                        reconnect_in_flight = false;
                        hinted_since_disconnect = false;
                        if unexpected {
                            can_quick_reconnect = bound_profile.is_some();
                            let port_label = port
                                .as_deref()
                                .or_else(|| bound_profile.as_ref().map(|p| p.port.as_str()))
                                .unwrap_or("serial");
                            let baud_label = bound_profile
                                .as_ref()
                                .map(|p| format!(" @ {}", p.baudrate))
                                .unwrap_or_default();
                            let title_prefix = profile_name
                                .as_deref()
                                .filter(|n| !matches!(*n, "" | "manual" | "cli" | "local"))
                                .unwrap_or("zero-serial");
                            wt::set_terminal_title(&format!(
                                "{title_prefix} · Disconnected ({port_label})"
                            ));
                            let reason_text = reason
                                .as_deref()
                                .unwrap_or("serial port disconnected unexpectedly");
                            notify_colored(
                                &out_tx,
                                "\x1b[31m",
                                &format!(
                                    "Serial disconnected abnormally ({port_label}{baud_label}): {reason_text}"
                                ),
                            )
                            .await;
                            if can_quick_reconnect {
                                notify(
                                    &out_tx,
                                    "Press Enter to quick-reconnect, or Ctrl+O to change port",
                                )
                                .await;
                            }
                        } else {
                            can_quick_reconnect = false;
                            wt::set_terminal_title("zero-serial · Disconnected");
                            notify(&out_tx, "Disconnected").await;
                        }
                    }
                    Ok(DaemonEvent::ConfigUpdated) => {
                        let compiled = daemon.resolve_session_highlighter(&session).await;
                        let _ = out_tx.send(OutItem::SetHighlighter(compiled)).await;
                    }
                    Ok(DaemonEvent::Notice {
                        session: ev_sess,
                        text,
                    }) if ev_sess.as_deref().is_none_or(|s| s == session) => {
                        notify(&out_tx, &text).await;
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => {
                        exit_err = Some(anyhow::anyhow!("daemon event channel closed unexpectedly"));
                        break;
                    }
                }
            }
            Some(rec_res) = reconnect_rx.recv() => {
                reconnect_in_flight = false;
                if let Err((prof, err_msg)) = rec_res {
                    can_quick_reconnect = bound_profile.is_some();
                    hinted_since_disconnect = false;
                    notify_colored(
                        &out_tx,
                        "\x1b[31m",
                        &format!(
                            "Reconnect failed ({} @ {}): {err_msg}",
                            prof.port, prof.baudrate
                        ),
                    )
                    .await;
                    notify(
                        &out_tx,
                        "Press Enter to retry, or Ctrl+O to change port",
                    )
                    .await;
                }
            }
            key = key_rx.recv() => {
                let Some(key) = key else {
                    if !key_done {
                        key_done = true;
                        match (&mut key_task).await {
                            Ok(Ok(())) => {}
                            Ok(Err(err)) => exit_err = Some(err),
                            Err(err) => {
                                exit_err =
                                    Some(anyhow::anyhow!("terminal input task panicked: {err}"));
                            }
                        }
                    }
                    break;
                };
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                match key.code {
                    KeyCode::Char('\\') if ctrl => {
                        notify(&out_tx, "Exiting (Ctrl+\\)").await;
                        break;
                    }
                    KeyCode::Char('\x1c') => {
                        notify(&out_tx, "Exiting (Ctrl+\\)").await;
                        break;
                    }
                    KeyCode::Char('o') | KeyCode::Char('O') if ctrl => {
                        let hwnd = win32::capture_terminal_hwnd();
                        let _ = ui_child.open_or_switch(
                            "connect",
                            hwnd,
                            daemon.has_active_ui(),
                            daemon.ui_closed_seq(),
                        );
                        daemon.push_ui_panel("connect", hwnd);
                        continue;
                    }
                    KeyCode::Char('\x0f') => {
                        let hwnd = win32::capture_terminal_hwnd();
                        let _ = ui_child.open_or_switch(
                            "connect",
                            hwnd,
                            daemon.has_active_ui(),
                            daemon.ui_closed_seq(),
                        );
                        daemon.push_ui_panel("connect", hwnd);
                        continue;
                    }
                    KeyCode::Char('k') | KeyCode::Char('K') if ctrl => {
                        let hwnd = win32::capture_terminal_hwnd();
                        let _ = ui_child.open_or_switch(
                            "settings",
                            hwnd,
                            daemon.has_active_ui(),
                            daemon.ui_closed_seq(),
                        );
                        daemon.push_ui_panel("settings", hwnd);
                        continue;
                    }
                    KeyCode::Char('\x0b') => {
                        let hwnd = win32::capture_terminal_hwnd();
                        let _ = ui_child.open_or_switch(
                            "settings",
                            hwnd,
                            daemon.has_active_ui(),
                            daemon.ui_closed_seq(),
                        );
                        daemon.push_ui_panel("settings", hwnd);
                        continue;
                    }
                    KeyCode::Char('e') | KeyCode::Char('E') if ctrl => {
                        let hwnd = win32::capture_terminal_hwnd();
                        let _ = ui_child.open_or_switch(
                            "quick_cmds",
                            hwnd,
                            daemon.has_active_ui(),
                            daemon.ui_closed_seq(),
                        );
                        daemon.push_ui_panel("quick_cmds", hwnd);
                        continue;
                    }
                    KeyCode::Char('\x05') => {
                        let hwnd = win32::capture_terminal_hwnd();
                        let _ = ui_child.open_or_switch(
                            "quick_cmds",
                            hwnd,
                            daemon.has_active_ui(),
                            daemon.ui_closed_seq(),
                        );
                        daemon.push_ui_panel("quick_cmds", hwnd);
                        continue;
                    }
                    KeyCode::Char('u') | KeyCode::Char('U') if ctrl => {
                        local_echo = !local_echo;
                        let state = if local_echo { "ON" } else { "OFF" };
                        notify(&out_tx, &format!("Local echo {state}")).await;
                        continue;
                    }
                    KeyCode::Char('\x15') => {
                        local_echo = !local_echo;
                        let state = if local_echo { "ON" } else { "OFF" };
                        notify(&out_tx, &format!("Local echo {state}")).await;
                        continue;
                    }
                    _ => {}
                }
                if !is_connected {
                    if can_quick_reconnect {
                        if is_quick_reconnect_key(&key) {
                            if !reconnect_in_flight {
                                if let Some(prof) = bound_profile.clone() {
                                    reconnect_in_flight = true;
                                    notify(
                                        &out_tx,
                                        &format!("Reconnecting {} @ {}...", prof.port, prof.baudrate),
                                    )
                                    .await;
                                    let rec_daemon = daemon.clone();
                                    let rec_session = session.clone();
                                    let rec_tx = reconnect_tx.clone();
                                    tokio::spawn(async move {
                                        let res = rec_daemon
                                            .connect(Some(rec_session), prof.clone())
                                            .await;
                                        let _ = rec_tx
                                            .send(match res {
                                                Ok(_) => Ok(()),
                                                Err(err) => Err((prof, format!("{err:#}"))),
                                            })
                                            .await;
                                    });
                                }
                            }
                            continue;
                        }
                        if !hinted_since_disconnect {
                            hinted_since_disconnect = true;
                            notify(
                                &out_tx,
                                "Serial disconnected; press Enter to quick-reconnect or Ctrl+O to connect",
                            )
                            .await;
                        }
                    } else if !hinted_since_disconnect {
                        hinted_since_disconnect = true;
                        notify(&out_tx, "Not connected; press Ctrl+O to connect").await;
                    }
                    continue;
                }
                let Some(bytes) = key_to_bytes(key.code, key.modifiers) else {
                    continue;
                };
                if local_echo {
                    let _ = out_tx.send(OutItem::Raw(bytes.clone())).await;
                }
                if tx_in_tx.try_send(bytes).is_err() {
                    notify(&out_tx, "Serial TX queue is full; dropping keystroke").await;
                }
            }
        }
    }

    stop.store(true, Ordering::Release);
    drop(tx_in_tx);
    tx_task.abort();
    if let Some(task) = rx_forwarder.take() {
        task.abort();
    }
    let _ = tokio::time::timeout(Duration::from_millis(800), daemon.disconnect(&session)).await;
    drop(key_rx);
    if !key_done {
        let _ = tokio::time::timeout(Duration::from_millis(200), key_task).await;
    }
    drop(out_tx);
    if !output_done {
        let _ = tokio::time::timeout(Duration::from_millis(200), output_task).await;
    }
    match exit_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

fn spawn_rx_forwarder(
    mut receiver: broadcast::Receiver<Bytes>,
    out_tx: mpsc::Sender<OutItem>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match receiver.recv().await {
                Ok(data) => {
                    if out_tx.send(OutItem::SerialRx(data.to_vec())).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(dropped)) => {
                    let notice = format!(
                        "\r\n[zst] terminal display lagged; {dropped} broadcast events skipped\r\n"
                    );
                    if out_tx
                        .send(OutItem::Raw(notice.into_bytes()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

fn is_quick_reconnect_key(key: &crossterm::event::KeyEvent) -> bool {
    let blocked_mods = key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    !blocked_mods
        && matches!(
            key.code,
            KeyCode::Enter | KeyCode::Char('\r') | KeyCode::Char('\n')
        )
}

async fn notify(out_tx: &mpsc::Sender<OutItem>, msg: &str) {
    let line = format!("\r\n[zst] {msg}\r\n");
    let _ = out_tx.send(OutItem::Raw(line.into_bytes())).await;
}

async fn notify_colored(out_tx: &mpsc::Sender<OutItem>, ansi_prefix: &str, msg: &str) {
    let line = format!("\r\n{ansi_prefix}[zst] {msg}\x1b[0m\r\n");
    let _ = out_tx.send(OutItem::Raw(line.into_bytes())).await;
}

/// Attach raw terminal passthrough to an already-running `serve` daemon over IPC.
pub async fn run(endpoint: &IpcEndpoint, session: String) -> Result<()> {
    let address = endpoint.address();
    let stream = TcpStream::connect(&address)
        .await
        .with_context(|| format!("connect IPC {address}"))?;
    let (mut reader, mut writer) = stream.into_split();

    let mut hello = request("hello");
    hello.token = Some(endpoint.token.clone());
    send_request(&mut writer, &hello).await?;
    let hello_response =
        tokio::time::timeout(Duration::from_secs(5), read_message(&mut reader)).await??;
    expect_ok(hello_response, "IPC handshake")?;

    let mut attach = request("attach");
    attach.session = Some(session.clone());
    send_request(&mut writer, &attach).await?;
    let attach_response =
        tokio::time::timeout(Duration::from_secs(5), read_message(&mut reader)).await??;
    expect_ok(attach_response, "attach")?;

    let stop = Arc::new(AtomicBool::new(false));
    let (input_sender, mut input_receiver) = mpsc::channel::<IpcRequest>(128);
    let (output_sender, mut output_receiver) = mpsc::channel::<Vec<u8>>(128);

    let writer_stop = stop.clone();
    let mut writer_task = tokio::spawn(async move {
        while let Some(request) = input_receiver.recv().await {
            if let Err(error) = write_frame(&mut writer, &serde_json::to_vec(&request)?).await {
                writer_stop.store(true, Ordering::Release);
                return Err(error);
            }
        }
        Ok::<(), anyhow::Error>(())
    });

    let reader_stop = stop.clone();
    let mut reader_task = tokio::spawn(async move {
        loop {
            let Some(frame) = read_frame(&mut reader).await? else {
                reader_stop.store(true, Ordering::Release);
                break;
            };
            let value: serde_json::Value = serde_json::from_slice(&frame)?;
            if value.get("kind").and_then(serde_json::Value::as_str) == Some("event") {
                let event: IpcEvent = serde_json::from_value(value)?;
                if event.event == "rx" {
                    if let Some(data) = event.data_b64 {
                        let bytes = base64::engine::general_purpose::STANDARD.decode(data)?;
                        if output_sender.send(bytes).await.is_err() {
                            reader_stop.store(true, Ordering::Release);
                            break;
                        }
                    }
                } else if event.event == "rx_lagged" {
                    let dropped = event.dropped.unwrap_or(0);
                    let notice = format!(
                        "\r\n[zst] terminal display lagged; {} broadcast events were skipped\r\n",
                        dropped
                    );
                    if output_sender.send(notice.into_bytes()).await.is_err() {
                        reader_stop.store(true, Ordering::Release);
                        break;
                    }
                } else if event.event == "disconnected" {
                    let reason = event
                        .reason
                        .as_deref()
                        .unwrap_or("serial port disconnected");
                    let notice = if event.unexpected.unwrap_or(false) {
                        format!(
                            "\r\n\x1b[31m[zst] Serial disconnected abnormally: {reason}\x1b[0m\r\n"
                        )
                    } else {
                        format!("\r\n[zst] Disconnected ({reason})\r\n")
                    };
                    let _ = output_sender.send(notice.into_bytes()).await;
                    reader_stop.store(true, Ordering::Release);
                    break;
                } else if event.event == "notice" {
                    if let Some(msg) = event.reason {
                        let notice = format!("\r\n[zst] {msg}\r\n");
                        if output_sender.send(notice.into_bytes()).await.is_err() {
                            reader_stop.store(true, Ordering::Release);
                            break;
                        }
                    }
                }
            } else if let Ok(response) = serde_json::from_value::<IpcResponse>(value) {
                if !response.ok {
                    let notice = format!(
                        "\r\n[zst] IPC error: {}\r\n",
                        response.error.unwrap_or_default()
                    );
                    if output_sender.send(notice.into_bytes()).await.is_err() {
                        reader_stop.store(true, Ordering::Release);
                        break;
                    }
                }
            }
        }
        Ok::<(), anyhow::Error>(())
    });

    let output_stop = stop.clone();
    let mut output_task = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        let mut console = ConsoleUtf8Buffer::new();
        let mut idle_utf8_ticks = 0u8;
        let mut ticker = tokio::time::interval(Duration::from_millis(10));
        loop {
            tokio::select! {
                data = output_receiver.recv() => {
                    let Some(data) = data else {
                        output_stop.store(true, Ordering::Release);
                        break;
                    };
                    console.push(&data);
                    idle_utf8_ticks = 0;
                    if console.len() >= 16 * 1024 {
                        if let Err(error) = console.flush_to(&mut stdout).await {
                            output_stop.store(true, Ordering::Release);
                            return Err(error);
                        }
                    }
                }
                _ = ticker.tick() => {
                    if console.has_pending_utf8() {
                        idle_utf8_ticks = idle_utf8_ticks.saturating_add(1);
                        if idle_utf8_ticks >= 4 {
                            console.flush_orphan();
                            idle_utf8_ticks = 0;
                        }
                    }
                    if !console.is_empty() {
                        if let Err(error) = console.flush_to(&mut stdout).await {
                            output_stop.store(true, Ordering::Release);
                            return Err(error);
                        }
                    }
                }
            }
        }
        console.flush_orphan();
        console.flush_to(&mut stdout).await?;
        Ok::<(), anyhow::Error>(())
    });

    let input_stop = stop.clone();
    let mut input_task =
        tokio::task::spawn_blocking(move || input_loop(input_sender, session, input_stop));

    let mut input_done = false;
    let first_result = tokio::select! {
        result = &mut input_task => {
            input_done = true;
            result.context("terminal input task")?
        }
        result = &mut reader_task => result.context("terminal reader task")?,
        result = &mut writer_task => result.context("terminal writer task")?,
        result = &mut output_task => result.context("terminal output task")?,
    };
    stop.store(true, Ordering::Release);
    reader_task.abort();
    writer_task.abort();
    output_task.abort();
    if !input_done {
        let _ = tokio::time::timeout(Duration::from_millis(200), input_task).await;
    }
    first_result
}

fn input_loop(
    sender: mpsc::Sender<IpcRequest>,
    session: String,
    stop: Arc<AtomicBool>,
) -> Result<()> {
    let _raw_guard = RawModeGuard::enter()?;
    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        if !event::poll(Duration::from_millis(50))? {
            continue;
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('\\') {
            break;
        }
        let Some(payload) = key_to_bytes(key.code, key.modifiers) else {
            continue;
        };
        let mut request = crate::ipc::request_with_defaults("send");
        request.session = Some(session.clone());
        request.payload_b64 = Some(base64::engine::general_purpose::STANDARD.encode(payload));
        sender
            .blocking_send(request)
            .context("send terminal input")?;
    }
    Ok(())
}

pub fn key_to_bytes(code: KeyCode, modifiers: KeyModifiers) -> Option<Vec<u8>> {
    let alt = modifiers.contains(KeyModifiers::ALT);
    match code {
        KeyCode::Enter => Some(if alt { vec![0x1b, b'\r'] } else { vec![b'\r'] }),
        KeyCode::Backspace => Some(if alt { vec![0x1b, 0x08] } else { vec![0x08] }),
        KeyCode::Tab => Some(vec![b'\t']),
        KeyCode::BackTab => Some(b"\x1b[Z".to_vec()),
        KeyCode::Esc => Some(vec![0x1b]),
        KeyCode::Up => Some(b"\x1b[A".to_vec()),
        KeyCode::Down => Some(b"\x1b[B".to_vec()),
        KeyCode::Left => Some(b"\x1b[D".to_vec()),
        KeyCode::Right => Some(b"\x1b[C".to_vec()),
        KeyCode::Home => Some(b"\x1b[H".to_vec()),
        KeyCode::End => Some(b"\x1b[F".to_vec()),
        KeyCode::Insert => Some(b"\x1b[2~".to_vec()),
        KeyCode::Delete => Some(b"\x1b[3~".to_vec()),
        KeyCode::PageUp => Some(b"\x1b[5~".to_vec()),
        KeyCode::PageDown => Some(b"\x1b[6~".to_vec()),
        KeyCode::F(1) => Some(b"\x1bOP".to_vec()),
        KeyCode::F(2) => Some(b"\x1bOQ".to_vec()),
        KeyCode::F(3) => Some(b"\x1bOR".to_vec()),
        KeyCode::F(4) => Some(b"\x1bOS".to_vec()),
        KeyCode::F(5) => Some(b"\x1b[15~".to_vec()),
        KeyCode::F(6) => Some(b"\x1b[17~".to_vec()),
        KeyCode::F(7) => Some(b"\x1b[18~".to_vec()),
        KeyCode::F(8) => Some(b"\x1b[19~".to_vec()),
        KeyCode::F(9) => Some(b"\x1b[20~".to_vec()),
        KeyCode::F(10) => Some(b"\x1b[21~".to_vec()),
        KeyCode::F(11) => Some(b"\x1b[23~".to_vec()),
        KeyCode::F(12) => Some(b"\x1b[24~".to_vec()),
        KeyCode::Char(character) => {
            if modifiers.contains(KeyModifiers::CONTROL) {
                let lower = character.to_ascii_lowercase();
                if lower.is_ascii_lowercase() {
                    let ctrl_byte = lower as u8 - b'a' + 1;
                    return Some(if alt {
                        vec![0x1b, ctrl_byte]
                    } else {
                        vec![ctrl_byte]
                    });
                }
            }
            let mut bytes = character.to_string().into_bytes();
            if alt {
                bytes.insert(0, 0x1b);
            }
            Some(bytes)
        }
        _ => None,
    }
}

fn request(op: &str) -> IpcRequest {
    crate::ipc::request_with_defaults(op)
}

async fn send_request<W>(writer: &mut W, request: &IpcRequest) -> Result<()>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    write_frame(writer, &serde_json::to_vec(request)?).await
}

async fn read_message<R>(reader: &mut R) -> Result<serde_json::Value>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let Some(frame) = read_frame(reader).await? else {
        bail!("IPC server closed connection");
    };
    Ok(serde_json::from_slice(&frame)?)
}

fn expect_ok(value: serde_json::Value, operation: &str) -> Result<()> {
    let response: IpcResponse = serde_json::from_value(value)?;
    if response.ok {
        Ok(())
    } else {
        bail!(
            "{} failed: {}",
            operation,
            response.error.unwrap_or_default()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{is_quick_reconnect_key, key_to_bytes, ConsoleUtf8Buffer};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[test]
    fn quick_reconnect_triggers_only_on_unmodified_enter() {
        assert!(is_quick_reconnect_key(&KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE
        )));
        assert!(is_quick_reconnect_key(&KeyEvent::new(
            KeyCode::Char('\r'),
            KeyModifiers::NONE
        )));
        assert!(!is_quick_reconnect_key(&KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::CONTROL
        )));
        assert!(!is_quick_reconnect_key(&KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::ALT
        )));
        assert!(!is_quick_reconnect_key(&KeyEvent::new(
            KeyCode::Char('a'),
            KeyModifiers::NONE
        )));
    }

    #[test]
    fn encodes_alt_and_ctrl_and_fn_keys() {
        assert_eq!(
            key_to_bytes(KeyCode::Char('c'), KeyModifiers::CONTROL),
            Some(vec![0x03])
        );
        assert_eq!(
            key_to_bytes(KeyCode::Char('b'), KeyModifiers::ALT),
            Some(vec![0x1b, b'b'])
        );
        assert_eq!(
            key_to_bytes(KeyCode::Up, KeyModifiers::NONE),
            Some(b"\x1b[A".to_vec())
        );
    }

    #[test]
    fn sanitizes_invalid_binary_and_preserves_split_utf8() {
        let mut buf = ConsoleUtf8Buffer::new();
        let zh = "中文测试".as_bytes();
        // Split multibyte UTF-8 across chunks
        buf.push(&zh[..2]);
        assert!(buf.is_empty());
        assert!(buf.has_pending_utf8());
        buf.push(&zh[2..]);
        assert!(!buf.has_pending_utf8());
        assert_eq!(std::str::from_utf8(&buf.out).unwrap(), "中文测试");
        buf.out.clear();

        // Feed MTK-style binary non-UTF-8 bytes mixed with ASCII + ANSI
        buf.push(b"ALPS\xFF\xFE\x92\x80\x1b[32mOK\x1b[0m\r\n");
        buf.flush_orphan();
        let text = std::str::from_utf8(&buf.out).unwrap();
        assert!(text.starts_with("ALPS"));
        assert!(text.contains("\u{FFFD}"));
        assert!(text.ends_with("\x1b[32mOK\x1b[0m\r\n"));
    }
}
