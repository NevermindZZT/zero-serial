use crate::daemon::{Daemon, DaemonEvent};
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
use tokio::io::AsyncWriteExt;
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
}

impl UiChildGuard {
    fn new(endpoint: IpcEndpoint, session: String) -> Self {
        Self {
            child: None,
            _job: None,
            endpoint,
            session,
        }
    }

    /// Returns true if an already-open popup window is alive (so we can switch its panel via IPC).
    /// Otherwise spawns a fresh popup process for `panel` and returns false.
    fn open_or_switch(&mut self, panel: &str, terminal_hwnd: isize) -> bool {
        let already_alive = match self.child.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        };
        if already_alive {
            if let Some(child) = &self.child {
                win32::allow_set_foreground_pid(child.id());
            }
            win32::allow_set_foreground();
            return true;
        }
        win32::allow_set_foreground();
        self._job = None;
        self.child = spawn_ui_process(&self.endpoint, &self.session, panel, terminal_hwnd);
        if let Some(child) = &self.child {
            self._job = win32::ChildJobGuard::attach(child);
            win32::allow_set_foreground_pid(child.id());
        }
        false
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
        .arg(terminal_hwnd.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn().ok()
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

    let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(256);
    let stop = Arc::new(AtomicBool::new(false));

    let out_stop = stop.clone();
    let mut output_task = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        let mut buffer = Vec::new();
        let mut ticker = tokio::time::interval(Duration::from_millis(10));
        loop {
            tokio::select! {
                data = out_rx.recv() => {
                    let Some(data) = data else {
                        out_stop.store(true, Ordering::Release);
                        break;
                    };
                    buffer.extend_from_slice(&data);
                    if buffer.len() >= 16 * 1024 {
                        if stdout.write_all(&buffer).await.is_err() || stdout.flush().await.is_err() {
                            out_stop.store(true, Ordering::Release);
                            break;
                        }
                        buffer.clear();
                    }
                }
                _ = ticker.tick() => {
                    if !buffer.is_empty() {
                        if stdout.write_all(&buffer).await.is_err() || stdout.flush().await.is_err() {
                            out_stop.store(true, Ordering::Release);
                            break;
                        }
                        buffer.clear();
                    }
                }
            }
        }
        if !buffer.is_empty() {
            let _ = stdout.write_all(&buffer).await;
            let _ = stdout.flush().await;
        }
    });

    let cfg = daemon.config_snapshot().await;
    let mut local_echo = cfg.ui.local_echo;

    if let Some(rt) = daemon.runtime_info().await {
        if rt.mcp_enabled {
            notify(&out_tx, &format!("MCP: {}", rt.mcp_endpoint)).await;
        }
    }
    notify(
        &out_tx,
        "Shortcuts: Ctrl+O Connect | Ctrl+K Settings | Ctrl+E Quick Cmds | Ctrl+U Echo | Ctrl+\\ Quit",
    )
    .await;
    wt::set_terminal_title("zero-serial · Disconnected");

    // Subscribe to daemon events before initial connect so we catch SessionConnected
    let mut daemon_events = daemon.subscribe_events();
    let mut rx_forwarder: Option<JoinHandle<()>> = None;

    if let Some(profile) = initial_profile {
        if let Err(err) = daemon.connect(Some(session.clone()), profile).await {
            notify(&out_tx, &format!("Connect failed: {err}")).await;
        }
    } else if cfg.serial.auto_connect {
        if let Some(default_name) = &cfg.serial.default_profile {
            if let Some(profile) = cfg.profile(default_name) {
                if let Err(err) = daemon.connect(Some(session.clone()), profile).await {
                    notify(&out_tx, &format!("Auto-connect failed: {err}")).await;
                }
            }
        }
    }

    // Spawn blocking stdin key reader
    let (key_tx, mut key_rx) = mpsc::channel::<crossterm::event::KeyEvent>(128);
    let key_stop = stop.clone();
    let mut key_task = tokio::task::spawn_blocking(move || loop {
        if key_stop.load(Ordering::Acquire) || win32::is_console_close_requested() {
            break;
        }
        match event::poll(Duration::from_millis(25)) {
            Ok(true) => {
                if let Ok(Event::Key(key)) = event::read() {
                    if key.kind == KeyEventKind::Press && key_tx.blocking_send(key).is_err() {
                        break;
                    }
                }
            }
            Ok(false) => {}
            Err(_) => break,
        }
    });

    let mut notified_unconnected = false;
    let mut liveness_tick = tokio::time::interval(Duration::from_millis(250));
    let mut key_done = false;
    let mut output_done = false;

    loop {
        tokio::select! {
            _ = &mut key_task => {
                key_done = true;
                break;
            }
            _ = &mut output_task => {
                output_done = true;
                break;
            }
            _ = liveness_tick.tick() => {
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
                    }) if ev_sess == session => {
                        if let Some(task) = rx_forwarder.take() {
                            task.abort();
                        }
                        if let Ok((_sess, rx)) = daemon.subscribe(&session).await {
                            rx_forwarder = Some(spawn_rx_forwarder(rx, out_tx.clone()));
                        }
                        notified_unconnected = false;
                        let title = if matches!(profile_name.as_str(), "" | "manual" | "cli" | "local") {
                            format!("zero-serial · {port} @ {baudrate}")
                        } else {
                            format!("{profile_name} · {port} @ {baudrate}")
                        };
                        wt::set_terminal_title(&title);
                        notify(&out_tx, &format!("Connected {port} @ {baudrate}")).await;
                    }
                    Ok(DaemonEvent::SessionDisconnected { session: ev_sess }) if ev_sess == session => {
                        if let Some(task) = rx_forwarder.take() {
                            task.abort();
                        }
                        wt::set_terminal_title("zero-serial · Disconnected");
                        notify(&out_tx, "Disconnected").await;
                    }
                    Ok(DaemonEvent::Notice { text }) => {
                        notify(&out_tx, &text).await;
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            key = key_rx.recv() => {
                let Some(key) = key else { break };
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
                        if ui_child.open_or_switch("connect", hwnd) {
                            daemon.push_ui_panel("connect", hwnd);
                        }
                        continue;
                    }
                    KeyCode::Char('\x0f') => {
                        let hwnd = win32::capture_terminal_hwnd();
                        if ui_child.open_or_switch("connect", hwnd) {
                            daemon.push_ui_panel("connect", hwnd);
                        }
                        continue;
                    }
                    KeyCode::Char('k') | KeyCode::Char('K') if ctrl => {
                        let hwnd = win32::capture_terminal_hwnd();
                        if ui_child.open_or_switch("settings", hwnd) {
                            daemon.push_ui_panel("settings", hwnd);
                        }
                        continue;
                    }
                    KeyCode::Char('\x0b') => {
                        let hwnd = win32::capture_terminal_hwnd();
                        if ui_child.open_or_switch("settings", hwnd) {
                            daemon.push_ui_panel("settings", hwnd);
                        }
                        continue;
                    }
                    KeyCode::Char('e') | KeyCode::Char('E') if ctrl => {
                        let hwnd = win32::capture_terminal_hwnd();
                        if ui_child.open_or_switch("quick_cmds", hwnd) {
                            daemon.push_ui_panel("quick_cmds", hwnd);
                        }
                        continue;
                    }
                    KeyCode::Char('\x05') => {
                        let hwnd = win32::capture_terminal_hwnd();
                        if ui_child.open_or_switch("quick_cmds", hwnd) {
                            daemon.push_ui_panel("quick_cmds", hwnd);
                        }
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
                let Some(bytes) = key_to_bytes(key.code, key.modifiers) else {
                    continue;
                };
                if local_echo {
                    let _ = out_tx.send(bytes.clone()).await;
                }
                match daemon.send(&session, Bytes::from(bytes)).await {
                    Ok(_) => {
                        notified_unconnected = false;
                    }
                    Err(err) => {
                        if !notified_unconnected {
                            notified_unconnected = true;
                            notify(
                                &out_tx,
                                &format!("Not connected ({err}); press Ctrl+O to connect"),
                            )
                            .await;
                        }
                    }
                }
            }
        }
    }

    stop.store(true, Ordering::Release);
    if let Some(task) = rx_forwarder.take() {
        task.abort();
    }
    let _ = daemon.disconnect(&session).await;
    drop(key_rx);
    if !key_done {
        let _ = tokio::time::timeout(Duration::from_millis(200), key_task).await;
    }
    drop(out_tx);
    if !output_done {
        let _ = tokio::time::timeout(Duration::from_millis(200), output_task).await;
    }
    Ok(())
}

fn spawn_rx_forwarder(
    mut receiver: broadcast::Receiver<Bytes>,
    out_tx: mpsc::Sender<Vec<u8>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match receiver.recv().await {
                Ok(data) => {
                    if out_tx.send(data.to_vec()).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(dropped)) => {
                    let notice = format!(
                        "\r\n[zst] terminal display lagged; {dropped} broadcast events skipped\r\n"
                    );
                    if out_tx.send(notice.into_bytes()).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

async fn notify(out_tx: &mpsc::Sender<Vec<u8>>, msg: &str) {
    let line = format!("\r\n[zst] {msg}\r\n");
    let _ = out_tx.send(line.into_bytes()).await;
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
        let mut buffer = Vec::new();
        let mut ticker = tokio::time::interval(Duration::from_millis(10));
        loop {
            tokio::select! {
                data = output_receiver.recv() => {
                    let Some(data) = data else {
                        output_stop.store(true, Ordering::Release);
                        break;
                    };
                    buffer.extend_from_slice(&data);
                    if buffer.len() >= 16 * 1024 {
                        if let Err(error) = stdout.write_all(&buffer).await {
                            output_stop.store(true, Ordering::Release);
                            return Err(error.into());
                        }
                        if let Err(error) = stdout.flush().await {
                            output_stop.store(true, Ordering::Release);
                            return Err(error.into());
                        }
                        buffer.clear();
                    }
                }
                _ = ticker.tick() => {
                    if !buffer.is_empty() {
                        if let Err(error) = stdout.write_all(&buffer).await {
                            output_stop.store(true, Ordering::Release);
                            return Err(error.into());
                        }
                        if let Err(error) = stdout.flush().await {
                            output_stop.store(true, Ordering::Release);
                            return Err(error.into());
                        }
                        buffer.clear();
                    }
                }
            }
        }
        if !buffer.is_empty() {
            stdout.write_all(&buffer).await?;
            stdout.flush().await?;
        }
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
    use super::key_to_bytes;
    use crossterm::event::{KeyCode, KeyModifiers};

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
}
