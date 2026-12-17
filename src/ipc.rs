use crate::config::Config;
use crate::daemon::{Daemon, DaemonEvent};
use crate::logging;
use crate::model::{IpcEndpoint, QuickCommand, SerialProfile};
use crate::wire::{read_frame, write_frame};
use anyhow::{bail, Context, Result};
use base64::Engine;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{timeout, Duration};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcRequest {
    #[serde(default)]
    pub id: Option<String>,
    pub op: String,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub profile: Option<SerialProfile>,
    #[serde(default)]
    pub quick_command: Option<QuickCommand>,
    #[serde(default)]
    pub config: Option<Config>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub data: Option<String>,
    #[serde(default)]
    pub payload_b64: Option<String>,
    #[serde(default)]
    pub hex_mode: bool,
    #[serde(default)]
    pub newline: Option<String>,
    #[serde(default)]
    pub cursor: Option<u64>,
    #[serde(default)]
    pub max_bytes: Option<usize>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub wait: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcResponse {
    pub kind: String,
    pub id: Option<String>,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcEvent {
    pub kind: String,
    pub event: String,
    pub session: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_b64: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dropped: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_hwnd: Option<isize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unexpected: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

pub struct IpcServer {
    endpoint: IpcEndpoint,
    shutdown: Option<oneshot::Sender<()>>,
}

impl IpcServer {
    pub async fn bind(daemon: Daemon, bind: SocketAddr, token: String) -> Result<Self> {
        let listener = TcpListener::bind(bind)
            .await
            .with_context(|| format!("bind IPC listener {bind}"))?;
        let address = listener.local_addr()?;
        let (shutdown_sender, mut shutdown_receiver) = oneshot::channel();
        let daemon = Arc::new(daemon);
        let token_for_task = token.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_receiver => break,
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, peer)) => {
                                let daemon = daemon.clone();
                                let token = token_for_task.clone();
                                tokio::spawn(async move {
                                    if let Err(error) = handle_client(stream, daemon, token).await {
                                        tracing::debug!(%peer, %error, "IPC client closed");
                                    }
                                });
                            }
                            Err(error) => tracing::error!(%error, "IPC accept failed"),
                        }
                    }
                }
            }
        });
        Ok(Self {
            endpoint: IpcEndpoint {
                host: address.ip().to_string(),
                port: address.port(),
                token,
            },
            shutdown: Some(shutdown_sender),
        })
    }

    pub fn endpoint(&self) -> &IpcEndpoint {
        &self.endpoint
    }

    pub async fn shutdown(mut self) {
        if let Some(sender) = self.shutdown.take() {
            let _ = sender.send(());
        }
    }
}

async fn handle_client(stream: TcpStream, daemon: Arc<Daemon>, token: String) -> Result<()> {
    let (mut reader, mut writer) = stream.into_split();
    let frame = timeout(Duration::from_secs(5), read_frame(&mut reader))
        .await
        .context("IPC handshake timeout")??
        .ok_or_else(|| anyhow::anyhow!("IPC client disconnected before handshake"))?;
    let hello: IpcRequest = match serde_json::from_slice(&frame) {
        Ok(hello) => hello,
        Err(error) => {
            write_response(
                &mut writer,
                response_error(None, format!("invalid handshake: {error}")),
            )
            .await?;
            bail!("decode IPC handshake: {error}");
        }
    };
    if hello.op != "hello" || hello.token.as_deref() != Some(token.as_str()) {
        write_response(
            &mut writer,
            IpcResponse {
                kind: "response".to_string(),
                id: hello.id,
                ok: false,
                result: None,
                error: Some("unauthorized".to_string()),
            },
        )
        .await?;
        bail!("IPC authentication failed");
    }
    write_response(
        &mut writer,
        IpcResponse {
            kind: "response".to_string(),
            id: hello.id,
            ok: true,
            result: Some(json!({"protocol": 2})),
            error: None,
        },
    )
    .await?;

    let (event_sender, mut event_receiver) = mpsc::channel::<IpcEvent>(128);
    let mut subscription_task: Option<JoinHandle<()>> = None;
    let mut ui_task: Option<JoinHandle<()>> = None;

    loop {
        tokio::select! {
            frame = timeout(Duration::from_secs(3600), read_frame(&mut reader)) => {
                let frame = match frame {
                    Ok(result) => result?,
                    Err(_) => break,
                };
                let Some(frame) = frame else { break };
                let request: IpcRequest = match serde_json::from_slice(&frame) {
                    Ok(request) => request,
                    Err(error) => {
                        write_response(&mut writer, response_error(None, format!("invalid IPC request: {error}"))).await?;
                        continue;
                    }
                };
                let request_id = request.id.clone();
                match request.op.as_str() {
                    "attach" => {
                        if let Some(task) = subscription_task.take() { task.abort(); }
                        let session_id = request.session.clone().unwrap_or_else(|| "local".to_string());
                        let (session, mut receiver) = match daemon.subscribe(&session_id).await {
                            Ok(value) => value,
                            Err(error) => {
                                write_response(&mut writer, response_error(request_id, error.to_string())).await?;
                                continue;
                            }
                        };
                        let sender = event_sender.clone();
                        let event_session = session_id.clone();
                        let mut daemon_events = daemon.subscribe_events();
                        subscription_task = Some(tokio::spawn(async move {
                            loop {
                                tokio::select! {
                                    rx_res = receiver.recv() => {
                                        match rx_res {
                                            Ok(data) => {
                                                let event = IpcEvent {
                                                    kind: "event".to_string(),
                                                    event: "rx".to_string(),
                                                    session: event_session.clone(),
                                                    data_b64: Some(base64::engine::general_purpose::STANDARD.encode(&data)),
                                                    cursor: Some(session.current_cursor()),
                                                    dropped: None,
                                                    panel: None,
                                                    terminal_hwnd: None,
                                                    unexpected: None,
                                                    reason: None,
                                                };
                                                if sender.send(event).await.is_err() { break; }
                                            }
                                            Err(broadcast::error::RecvError::Lagged(count)) => {
                                                let event = IpcEvent {
                                                    kind: "event".to_string(),
                                                    event: "rx_lagged".to_string(),
                                                    session: event_session.clone(),
                                                    data_b64: None,
                                                    cursor: Some(session.current_cursor()),
                                                    dropped: Some(count),
                                                    panel: None,
                                                    terminal_hwnd: None,
                                                    unexpected: None,
                                                    reason: None,
                                                };
                                                if sender.send(event).await.is_err() { break; }
                                            }
                                            Err(broadcast::error::RecvError::Closed) => break,
                                        }
                                    }
                                    ev_res = daemon_events.recv() => {
                                        match ev_res {
                                            Ok(DaemonEvent::SessionDisconnected { session: ev_sess, unexpected, reason, .. }) if ev_sess == event_session => {
                                                let event = IpcEvent {
                                                    kind: "event".to_string(),
                                                    event: "disconnected".to_string(),
                                                    session: event_session.clone(),
                                                    data_b64: None,
                                                    cursor: None,
                                                    dropped: None,
                                                    panel: None,
                                                    terminal_hwnd: None,
                                                    unexpected: Some(unexpected),
                                                    reason,
                                                };
                                                let _ = sender.send(event).await;
                                                break;
                                            }
                                            Ok(DaemonEvent::Notice { session: ev_sess, text })
                                                if ev_sess.as_deref().is_none_or(|s| s == event_session) =>
                                            {
                                                let event = IpcEvent {
                                                    kind: "event".to_string(),
                                                    event: "notice".to_string(),
                                                    session: event_session.clone(),
                                                    data_b64: None,
                                                    cursor: None,
                                                    dropped: None,
                                                    panel: None,
                                                    terminal_hwnd: None,
                                                    unexpected: None,
                                                    reason: Some(text),
                                                };
                                                if sender.send(event).await.is_err() { break; }
                                            }
                                            Ok(_) => {}
                                            Err(broadcast::error::RecvError::Lagged(_)) => {}
                                            Err(broadcast::error::RecvError::Closed) => break,
                                        }
                                    }
                                }
                            }
                        }));
                        write_response(&mut writer, response_ok(request_id, json!({"session": session_id}))).await?;
                    }
                    "subscribe_ui" => {
                        if let Some(task) = ui_task.take() { task.abort(); }
                        let mut receiver = daemon.subscribe_events();
                        let sender = event_sender.clone();
                        let initial_pending = daemon.take_recent_pending_panel(Duration::from_secs(3));
                        let ui_guard = daemon.enter_ui_subscriber();
                        ui_task = Some(tokio::spawn(async move {
                            let _ui_guard = ui_guard;
                            if let Some((panel, terminal_hwnd)) = initial_pending {
                                let event = IpcEvent {
                                    kind: "event".to_string(),
                                    event: "show_panel".to_string(),
                                    session: String::new(),
                                    data_b64: None,
                                    cursor: None,
                                    dropped: None,
                                    panel: Some(panel),
                                    terminal_hwnd: Some(terminal_hwnd),
                                    unexpected: None,
                                    reason: None,
                                };
                                if sender.send(event).await.is_err() { return; }
                            }
                            loop {
                                match receiver.recv().await {
                                    Ok(DaemonEvent::ShowPanel { panel, terminal_hwnd }) => {
                                        let event = IpcEvent {
                                            kind: "event".to_string(),
                                            event: "show_panel".to_string(),
                                            session: String::new(),
                                            data_b64: None,
                                            cursor: None,
                                            dropped: None,
                                            panel: Some(panel),
                                            terminal_hwnd: Some(terminal_hwnd),
                                            unexpected: None,
                                            reason: None,
                                        };
                                        if sender.send(event).await.is_err() { break; }
                                    }
                                    Ok(_) => {}
                                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                                    Err(broadcast::error::RecvError::Closed) => break,
                                }
                            }
                        }));
                        write_response(&mut writer, response_ok(request_id, json!({"subscribed": true}))).await?;
                    }
                    "detach" => {
                        if let Some(task) = subscription_task.take() { task.abort(); }
                        write_response(&mut writer, response_ok(request_id, json!({"detached": true}))).await?;
                    }
                    "ui_closing" => {
                        if let Some(task) = ui_task.take() { task.abort(); }
                        write_response(&mut writer, response_ok(request_id, json!({"closing": true}))).await?;
                        break;
                    }
                    "close" => break,
                    _ => {
                        let response = match dispatch(&daemon, request).await {
                            Ok(result) => response_ok(request_id, result),
                            Err(error) => response_error(request_id, format!("{error:#}")),
                        };
                        write_response(&mut writer, response).await?;
                    }
                }
            }
            event = event_receiver.recv() => {
                let Some(event) = event else { break };
                let payload = serde_json::to_vec(&event)?;
                write_frame(&mut writer, &payload).await?;
            }
        }
    }
    if let Some(task) = subscription_task {
        task.abort();
    }
    if let Some(task) = ui_task {
        task.abort();
    }
    Ok(())
}

async fn dispatch(daemon: &Daemon, request: IpcRequest) -> Result<Value> {
    let session = request
        .session
        .clone()
        .unwrap_or_else(|| "local".to_string());
    match request.op.as_str() {
        "ping" => Ok(json!({"pong": true})),
        "list_ports" => Ok(json!({"ports": daemon.list_ports().await?})),
        "list_sessions" => Ok(json!({"sessions": daemon.list_sessions().await})),
        "status" | "get_status" => Ok(serde_json::to_value(daemon.status(&session).await?)?),
        "session_profile" => {
            let sess = daemon.session(&session).await?;
            Ok(serde_json::to_value(sess.profile())?)
        }
        "runtime_info" => Ok(serde_json::to_value(daemon.runtime_info().await)?),
        "refresh_mcp_token" => {
            let new_token = daemon.refresh_mcp_token(request.token).await?;
            Ok(json!({"token": new_token}))
        }
        "get_config" => Ok(serde_json::to_value(daemon.config_snapshot().await)?),
        "get_snapshot" => {
            let config = daemon.config_snapshot().await;
            let status = daemon.status(&session).await.ok();
            let runtime = daemon.runtime_info().await;
            let log_path = daemon
                .session(&session)
                .await
                .ok()
                .and_then(|s| s.log_path());
            Ok(json!({
                "config": config,
                "status": status,
                "runtime": runtime,
                "log_path": log_path,
            }))
        }
        "save_config" => {
            let next = request
                .config
                .ok_or_else(|| anyhow::anyhow!("config is required"))?;
            let saved = daemon.replace_config(next).await?;
            Ok(serde_json::to_value(saved)?)
        }
        "upsert_profile" => {
            let profile = request
                .profile
                .ok_or_else(|| anyhow::anyhow!("profile is required"))?;
            let saved = daemon.upsert_profile(profile).await?;
            Ok(serde_json::to_value(saved)?)
        }
        "delete_profile" => {
            let name = request
                .name
                .ok_or_else(|| anyhow::anyhow!("profile name is required"))?;
            let saved = daemon.delete_profile(&name).await?;
            Ok(serde_json::to_value(saved)?)
        }
        "upsert_quick_cmd" => {
            let cmd = request
                .quick_command
                .ok_or_else(|| anyhow::anyhow!("quick_command is required"))?;
            let saved = daemon.upsert_quick_command(cmd).await?;
            Ok(serde_json::to_value(saved)?)
        }
        "delete_quick_cmd" => {
            let name = request
                .name
                .ok_or_else(|| anyhow::anyhow!("command name is required"))?;
            let saved = daemon.delete_quick_command(&name).await?;
            Ok(serde_json::to_value(saved)?)
        }
        "connect" => {
            let config = daemon.config_snapshot().await;
            let profile = if let Some(profile) = request.profile {
                profile
            } else if let Some(name) = request.name {
                config
                    .profile(&name)
                    .ok_or_else(|| anyhow::anyhow!("profile not found: {name}"))?
            } else {
                bail!("connect requires profile or name");
            };
            Ok(serde_json::to_value(
                daemon.connect(Some(session), profile).await?,
            )?)
        }
        "disconnect" => {
            daemon.disconnect(&session).await?;
            Ok(json!({"disconnected": true}))
        }
        "send" => {
            let data = decode_payload(&request)?;
            let sent = daemon.send(&session, data).await?;
            Ok(json!({"sent_bytes": sent}))
        }
        "read" => {
            let config = daemon.config_snapshot().await;
            let max_bytes = request
                .max_bytes
                .unwrap_or(config.service.max_read_bytes)
                .min(config.service.max_read_bytes);
            Ok(serde_json::to_value(
                daemon
                    .read(&session, request.cursor.unwrap_or(0), max_bytes)
                    .await?,
            )?)
        }
        "list_quick_cmds" => {
            let config = daemon.config_snapshot().await;
            Ok(json!({"commands": config.quick_commands}))
        }
        "run_quick_cmd" => {
            let name = request
                .name
                .ok_or_else(|| anyhow::anyhow!("command name is required"))?;
            let exec = daemon
                .execute_quick_cmd(&session, &name, request.wait)
                .await?;
            Ok(serde_json::to_value(exec)?)
        }
        "log_path" => {
            let session = daemon.session(&session).await?;
            Ok(json!({"path": session.log_path()}))
        }
        "read_log_tail" => {
            let session = daemon.session(&session).await?;
            session.flush_log().await?;
            let path = session
                .log_path()
                .ok_or_else(|| anyhow::anyhow!("logging is disabled"))?;
            let lines = request.max_bytes.unwrap_or(50);
            let entries = logging::read_tail(std::path::Path::new(&path), lines).await?;
            Ok(json!({"path": path, "entries": entries}))
        }
        "save_log" => {
            let session = daemon.session(&session).await?;
            session.flush_log().await?;
            let source = session
                .log_path()
                .ok_or_else(|| anyhow::anyhow!("logging is disabled"))?;
            if let Some(destination) = request.data.filter(|s| !s.trim().is_empty()) {
                if let Some(parent) = std::path::Path::new(&destination).parent() {
                    if !parent.as_os_str().is_empty() {
                        tokio::fs::create_dir_all(parent).await?;
                    }
                }
                tokio::fs::copy(&source, &destination).await?;
                Ok(json!({"path": destination}))
            } else {
                Ok(json!({"path": source}))
            }
        }
        "list_instances" => Ok(json!({
            "instances": crate::instance::list_active_instances()
        })),
        "release_port" => {
            let port = request
                .name
                .ok_or_else(|| anyhow::anyhow!("port name is required"))?;
            let report = crate::instance::release_port_holders(&port, request.force).await;
            Ok(serde_json::to_value(report)?)
        }
        "cleanup_instances" => {
            if let Some(pid_text) = request.name.as_deref() {
                if let Ok(pid) = pid_text.trim().parse::<u32>() {
                    crate::instance::kill_instance_pid(pid)?;
                    return Ok(json!({"terminated_pids": [pid]}));
                }
            }
            let report = if request.force {
                crate::instance::kill_all_other_instances()
            } else {
                crate::instance::cleanup_orphans_on_startup()
            };
            Ok(serde_json::to_value(report)?)
        }
        _ => bail!("unknown IPC operation: {}", request.op),
    }
}

pub fn decode_payload(request: &IpcRequest) -> Result<Bytes> {
    if let Some(payload) = &request.payload_b64 {
        let data = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .context("invalid base64 payload")?;
        return Ok(Bytes::from(data));
    }
    let data = request.data.as_deref().unwrap_or_default();
    Ok(Bytes::from(decode_text_or_hex(
        data,
        request.hex_mode,
        request.newline.as_deref().unwrap_or_default(),
    )?))
}

pub fn decode_text_or_hex(data: &str, hex_mode: bool, newline: &str) -> Result<Vec<u8>> {
    let mut bytes = if hex_mode {
        decode_hex_bytes(data)?
    } else {
        unescape_text(data).into_bytes()
    };
    bytes.extend_from_slice(unescape_text(newline).as_bytes());
    Ok(bytes)
}

/// Encodes `data` verbatim (without backslash unescaping in text mode) or as hex bytes,
/// appending `newline` (unescaped for convenience when passing `\\r` / `\\n`).
pub fn decode_verbatim_or_hex(data: &str, hex_mode: bool, newline: &str) -> Result<Vec<u8>> {
    let mut bytes = if hex_mode {
        decode_hex_bytes(data)?
    } else {
        data.as_bytes().to_vec()
    };
    bytes.extend_from_slice(unescape_text(newline).as_bytes());
    Ok(bytes)
}

/// Encodes a [`QuickCommand`] into one TX frame per line.
///
/// Every line (including empty lines) gets the unescaped `cmd.newline` appended.
/// Text lines are preserved verbatim without backslash unescaping.
pub fn encode_quick_command_frames(cmd: &QuickCommand) -> Result<Vec<Vec<u8>>> {
    let nl = unescape_text(&cmd.newline);
    let nl_bytes = nl.as_bytes();
    if cmd.hex_mode {
        if cmd.data.contains('\n') {
            let mut frames = Vec::new();
            for raw_line in cmd.data.split('\n') {
                let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
                let mut frame = if line.trim().is_empty() {
                    Vec::new()
                } else {
                    decode_hex_bytes(line)?
                };
                frame.extend_from_slice(nl_bytes);
                frames.push(frame);
            }
            return Ok(frames);
        }
        let mut frame = decode_hex_bytes(&cmd.data)?;
        frame.extend_from_slice(nl_bytes);
        return Ok(vec![frame]);
    }

    let mut frames = Vec::new();
    for raw_line in cmd.data.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let mut frame = Vec::with_capacity(line.len() + nl_bytes.len());
        frame.extend_from_slice(line.as_bytes());
        frame.extend_from_slice(nl_bytes);
        frames.push(frame);
    }
    Ok(frames)
}

fn decode_hex_bytes(data: &str) -> Result<Vec<u8>> {
    let cleaned = data
        .split_whitespace()
        .collect::<String>()
        .replace("0x", "")
        .replace("0X", "");
    hex::decode(cleaned).context("invalid hexadecimal payload")
}

pub fn unescape_text(data: &str) -> String {
    let mut output = String::with_capacity(data.len());
    let mut chars = data.chars();
    while let Some(character) = chars.next() {
        if character != '\\' {
            output.push(character);
            continue;
        }
        match chars.next() {
            Some('n') => output.push('\n'),
            Some('r') => output.push('\r'),
            Some('t') => output.push('\t'),
            Some('\\') => output.push('\\'),
            Some(other) => {
                output.push('\\');
                output.push(other);
            }
            None => output.push('\\'),
        }
    }
    output
}

pub fn escape_newline(newline: &str) -> String {
    newline
        .replace('\\', "\\\\")
        .replace('\r', "\\r")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

async fn write_response<W>(writer: &mut W, response: IpcResponse) -> Result<()>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    let payload = serde_json::to_vec(&response)?;
    write_frame(writer, &payload).await
}

fn response_ok(id: Option<String>, result: Value) -> IpcResponse {
    IpcResponse {
        kind: "response".to_string(),
        id,
        ok: true,
        result: Some(result),
        error: None,
    }
}

fn response_error(id: Option<String>, error: String) -> IpcResponse {
    IpcResponse {
        kind: "response".to_string(),
        id,
        ok: false,
        result: None,
        error: Some(error),
    }
}

pub async fn request(endpoint: &IpcEndpoint, request: IpcRequest) -> Result<Value> {
    request_with_timeout(endpoint, request, Duration::from_secs(5)).await
}

pub async fn request_with_timeout(
    endpoint: &IpcEndpoint,
    mut request: IpcRequest,
    op_timeout: Duration,
) -> Result<Value> {
    let address = endpoint.address();
    timeout(op_timeout, async move {
        let stream = TcpStream::connect(&address)
            .await
            .with_context(|| format!("connect IPC {address}"))?;
        let (mut reader, mut writer) = stream.into_split();
        let mut hello = request_with_defaults("hello");
        hello.token = Some(endpoint.token.clone());
        write_frame(&mut writer, &serde_json::to_vec(&hello)?).await?;
        let response = read_response(&mut reader).await?;
        if !response.ok {
            bail!(response
                .error
                .unwrap_or_else(|| "IPC handshake failed".to_string()));
        }
        if request.id.is_none() {
            request.id = Some(Uuid::new_v4().to_string());
        }
        write_frame(&mut writer, &serde_json::to_vec(&request)?).await?;
        let response = read_response(&mut reader).await?;
        if response.ok {
            Ok(response.result.unwrap_or(Value::Null))
        } else {
            bail!(response
                .error
                .unwrap_or_else(|| "IPC request failed".to_string()));
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("IPC request timed out after {}ms", op_timeout.as_millis()))?
}

async fn read_response<R>(reader: &mut R) -> Result<IpcResponse>
where
    R: tokio::io::AsyncRead + Unpin,
{
    loop {
        let Some(frame) = read_frame(reader).await? else {
            bail!("IPC server closed connection");
        };
        let value: Value = serde_json::from_slice(&frame)?;
        if value.get("kind").and_then(Value::as_str) == Some("event") {
            continue;
        }
        return Ok(serde_json::from_value(value)?);
    }
}

pub fn request_with_defaults(op: &str) -> IpcRequest {
    IpcRequest {
        id: Some(Uuid::new_v4().to_string()),
        op: op.to_string(),
        token: None,
        session: None,
        profile: None,
        quick_command: None,
        config: None,
        name: None,
        data: None,
        payload_b64: None,
        hex_mode: false,
        newline: None,
        cursor: None,
        max_bytes: None,
        force: false,
        wait: false,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        decode_text_or_hex, encode_quick_command_frames, escape_newline, request_with_defaults,
        unescape_text,
    };
    use crate::model::QuickCommand;

    #[test]
    fn decodes_hex_and_appends_newline() {
        let bytes = decode_text_or_hex("01 0x02", true, "\\r\\n").unwrap();
        assert_eq!(bytes, vec![1, 2, b'\r', b'\n']);
    }

    #[test]
    fn encodes_multiline_quick_command_with_per_line_newline_and_blank_lines() {
        let cmd = QuickCommand {
            name: "multi".to_string(),
            data: "echo a\\tb\n\necho c\r\necho d".to_string(),
            hex_mode: false,
            newline: "\r".to_string(),
            line_delay_ms: 100,
            group: String::new(),
            note: String::new(),
        };
        let frames = encode_quick_command_frames(&cmd).unwrap();
        assert_eq!(
            frames,
            vec![
                b"echo a\\tb\r".to_vec(),
                b"\r".to_vec(),
                b"echo c\r".to_vec(),
                b"echo d\r".to_vec(),
            ]
        );
    }

    #[test]
    fn encodes_multiline_hex_quick_command_per_line() {
        let cmd = QuickCommand {
            name: "hex_multi".to_string(),
            data: "01 03\n\n02 04".to_string(),
            hex_mode: true,
            newline: "".to_string(),
            line_delay_ms: 50,
            group: String::new(),
            note: String::new(),
        };
        let frames = encode_quick_command_frames(&cmd).unwrap();
        assert_eq!(frames, vec![vec![0x01, 0x03], Vec::new(), vec![0x02, 0x04]]);
    }

    #[test]
    fn unescapes_text_without_touching_unknown_sequences() {
        assert_eq!(unescape_text("AT\\r\\n\\x"), "AT\r\n\\x");
        assert_eq!(escape_newline("\r\n"), "\\r\\n");
    }

    #[test]
    fn request_defaults_are_safe() {
        let request = request_with_defaults("read");
        assert_eq!(request.op, "read");
        assert!(request.token.is_none());
        assert!(request.id.is_some());
    }

    #[tokio::test]
    async fn dispatch_get_snapshot_returns_fast_state() {
        let daemon = super::Daemon::with_config_path(crate::config::Config::default(), None);
        let req = request_with_defaults("get_snapshot");
        let val = super::dispatch(&daemon, req).await.unwrap();
        assert!(val.get("config").is_some());
        assert!(val.get("status").is_some());
        assert!(val.get("runtime").is_some());
        assert!(val.get("log_path").is_some());
    }
}
