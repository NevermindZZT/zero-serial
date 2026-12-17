use crate::daemon::Daemon;
use crate::instance::{self, InstanceInfo};
use crate::ipc::{self, decode_verbatim_or_hex, escape_newline, unescape_text};
use crate::logging;
use crate::model::{IpcEndpoint, SerialProfile, SessionStatus, DEFAULT_SESSION};
use anyhow::{bail, Context, Result};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::{oneshot, RwLock};
use tokio::time::{timeout, Duration};

const DEFAULT_MCP_PROTOCOL_VERSION: &str = "2025-06-18";
const SUPPORTED_MCP_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2024-11-05", "2025-11-25"];

#[derive(Clone)]
struct RemoteSessionTarget {
    endpoint: IpcEndpoint,
    session: String,
    port: String,
    pid: u32,
}

#[derive(Clone)]
struct McpState {
    daemon: Daemon,
    token: Arc<RwLock<String>>,
    remote_sessions: Arc<RwLock<HashMap<String, RemoteSessionTarget>>>,
}

impl McpState {
    fn new(daemon: Daemon, token: Arc<RwLock<String>>) -> Self {
        Self {
            daemon,
            token,
            remote_sessions: Arc::new(RwLock::new(HashMap::new())),
        }
    }
}

pub struct McpServer {
    pub address: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
}

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Option<Value>,
}

impl McpServer {
    pub async fn bind(daemon: Daemon, bind: SocketAddr, token: String) -> Result<Self> {
        let listener = TcpListener::bind(bind)
            .await
            .with_context(|| format!("bind MCP listener {bind}"))?;
        let address = listener.local_addr()?;
        let live_token = daemon.live_token_store();
        *live_token.write().await = token;
        let state = McpState::new(daemon, live_token);
        let app = Router::new()
            .route("/mcp", post(handle_mcp).get(handle_get))
            .with_state(state);
        let (shutdown_sender, shutdown_receiver) = oneshot::channel();
        tokio::spawn(async move {
            let result = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_receiver.await;
                })
                .await;
            if let Err(error) = result {
                tracing::error!(%error, "MCP HTTP server stopped with error");
            }
        });
        Ok(Self {
            address,
            shutdown: Some(shutdown_sender),
        })
    }

    pub async fn shutdown(mut self) {
        if let Some(sender) = self.shutdown.take() {
            let _ = sender.send(());
        }
    }
}

async fn handle_get() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [("allow", "POST")],
        "MCP endpoint requires POST",
    )
        .into_response()
}

async fn handle_mcp(
    State(state): State<McpState>,
    headers: HeaderMap,
    Json(request): Json<JsonRpcRequest>,
) -> Response {
    let expected = format!("Bearer {}", state.token.read().await.as_str());
    let supplied = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if supplied != expected {
        return (
            StatusCode::UNAUTHORIZED,
            [("www-authenticate", "Bearer")],
            Json(json!({
                "jsonrpc": "2.0",
                "id": request.id,
                "error": {"code": -32001, "message": "Unauthorized"}
            })),
        )
            .into_response();
    }

    let protocol_version = match request_protocol_version(&headers) {
        Ok(version) => version,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": request.id,
                    "error": {"code": -32600, "message": format!("{error:#}")}
                })),
            )
                .into_response();
        }
    };

    if request.id.is_none() {
        return StatusCode::ACCEPTED.into_response();
    }

    let id = request.id.clone().unwrap_or(Value::Null);
    let result = match request.method.as_str() {
        "initialize" => Ok(json!({
            "protocolVersion": protocol_version,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "zero-serial", "version": env!("CARGO_PKG_VERSION")}
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tool_definitions()})),
        "tools/call" => match call_tool(&state, request.params).await {
            Ok(value) => Ok(tool_result(value, false)),
            Err(error) => Ok(tool_result(json!({"error": format!("{error:#}")}), true)),
        },
        "notifications/initialized" => Ok(json!({})),
        _ => Err(anyhow::anyhow!("method not found: {}", request.method)),
    };

    let response = match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(error) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": -32601, "message": format!("{error:#}")}
        }),
    };
    Json(response).into_response()
}

fn request_protocol_version(headers: &HeaderMap) -> Result<String> {
    let Some(value) = headers.get("mcp-protocol-version") else {
        return Ok(DEFAULT_MCP_PROTOCOL_VERSION.to_string());
    };
    let version = value
        .to_str()
        .context("invalid MCP-Protocol-Version header")?;
    if !SUPPORTED_MCP_PROTOCOL_VERSIONS.contains(&version) {
        bail!("unsupported MCP protocol version: {version}");
    }
    Ok(version.to_string())
}

enum SessionTarget {
    Local(String),
    Remote(RemoteSessionTarget),
}

fn live_port_peers() -> Vec<InstanceInfo> {
    instance::list_active_instances()
        .into_iter()
        .filter(|inst| !inst.is_self && !inst.orphan && inst.port.is_some() && inst.ipc.is_some())
        .collect()
}

fn find_peer_by_port(port: &str) -> Option<RemoteSessionTarget> {
    let target = port.trim();
    if target.is_empty() {
        return None;
    }
    live_port_peers().into_iter().find_map(|inst| {
        let port_name = inst.port.clone()?;
        let endpoint = inst.ipc.clone()?;
        if port_name.eq_ignore_ascii_case(target) {
            Some(RemoteSessionTarget {
                endpoint,
                session: if inst.session.trim().is_empty() {
                    DEFAULT_SESSION.to_string()
                } else {
                    inst.session
                },
                port: port_name,
                pid: inst.pid,
            })
        } else {
            None
        }
    })
}

fn parse_peer_session_spec(spec: &str) -> Option<(u32, String)> {
    let rest = spec.strip_prefix("peer:")?;
    let (pid_str, sess) = rest.split_once(':')?;
    let pid = pid_str.parse::<u32>().ok()?;
    let sess_name = if sess.trim().is_empty() {
        DEFAULT_SESSION.to_string()
    } else {
        sess.to_string()
    };
    Some((pid, sess_name))
}

async fn resolve_target(state: &McpState, requested: &str) -> Result<SessionTarget> {
    if state.daemon.session(requested).await.is_ok() {
        return Ok(SessionTarget::Local(requested.to_string()));
    }
    if let Some(remote) = state.remote_sessions.read().await.get(requested).cloned() {
        let mut req = ipc::request_with_defaults("ping");
        req.session = Some(remote.session.clone());
        if timeout(
            Duration::from_millis(300),
            ipc::request(&remote.endpoint, req),
        )
        .await
        .is_ok_and(|res| res.is_ok())
        {
            return Ok(SessionTarget::Remote(remote));
        }
        state.remote_sessions.write().await.remove(requested);
    }
    if let Some((pid, sess)) = parse_peer_session_spec(requested) {
        if let Some(inst) = instance::list_active_instances()
            .into_iter()
            .find(|i| !i.is_self && !i.orphan && i.pid == pid && i.ipc.is_some())
        {
            return Ok(SessionTarget::Remote(RemoteSessionTarget {
                endpoint: inst.ipc.expect("checked is_some"),
                session: sess,
                port: inst.port.unwrap_or_default(),
                pid: inst.pid,
            }));
        }
    }
    if requested == DEFAULT_SESSION {
        let peers = live_port_peers();
        if peers.len() == 1 {
            let inst = peers.into_iter().next().expect("len == 1");
            return Ok(SessionTarget::Remote(RemoteSessionTarget {
                endpoint: inst.ipc.expect("checked is_some"),
                session: if inst.session.trim().is_empty() {
                    DEFAULT_SESSION.to_string()
                } else {
                    inst.session
                },
                port: inst.port.unwrap_or_default(),
                pid: inst.pid,
            }));
        }
    }
    bail!("session not found: {requested}");
}

async fn fetch_remote_status(target: &RemoteSessionTarget) -> Result<Value> {
    let mut req = ipc::request_with_defaults("status");
    req.session = Some(target.session.clone());
    timeout(
        Duration::from_millis(600),
        ipc::request(&target.endpoint, req),
    )
    .await
    .context("peer status timed out")?
}

async fn fetch_remote_profile(target: &RemoteSessionTarget) -> Option<SerialProfile> {
    let mut req = ipc::request_with_defaults("session_profile");
    req.session = Some(target.session.clone());
    let val = timeout(
        Duration::from_millis(400),
        ipc::request(&target.endpoint, req),
    )
    .await
    .ok()?
    .ok()?;
    serde_json::from_value(val).ok()
}

fn reused_session_value(
    status: &SessionStatus,
    profile: &SerialProfile,
    shared_note: String,
    baudrate_note: Option<String>,
) -> Result<Value> {
    let mut val = serde_json::to_value(status)?;
    if let Some(obj) = val.as_object_mut() {
        obj.insert("profile".to_string(), json!(profile.name));
        obj.insert(
            "newline".to_string(),
            json!(escape_newline(&profile.newline)),
        );
        obj.insert("reused".to_string(), json!(true));
        obj.insert("shared".to_string(), json!(true));
        obj.insert("note".to_string(), json!(shared_note));
        if let Some(bn) = baudrate_note {
            obj.insert("baudrate_note".to_string(), json!(bn));
        }
    }
    Ok(val)
}

async fn attach_remote_peer(
    state: &McpState,
    requested_session: &str,
    target: RemoteSessionTarget,
) -> Result<Value> {
    let mut status_val = fetch_remote_status(&target).await?;
    let remote_prof = fetch_remote_profile(&target).await;
    state
        .remote_sessions
        .write()
        .await
        .insert(requested_session.to_string(), target.clone());
    if let Some(obj) = status_val.as_object_mut() {
        obj.insert("session".to_string(), json!(requested_session));
        obj.insert("reused".to_string(), json!(true));
        obj.insert("shared".to_string(), json!(true));
        obj.insert("peer_pid".to_string(), json!(target.pid));
        obj.insert("peer_session".to_string(), json!(target.session));
        if let Some(prof) = remote_prof {
            obj.insert("profile".to_string(), json!(prof.name));
            obj.insert("newline".to_string(), json!(escape_newline(&prof.newline)));
        }
        obj.insert(
            "note".to_string(),
            json!(format!(
                "Sharing already-open {} held by zero-serial PID {}; terminal and MCP share live RX/TX without reopening.",
                target.port, target.pid
            )),
        );
    }
    Ok(status_val)
}

async fn allocate_port_session_id(daemon: &Daemon, port: &str) -> String {
    let base = format!("mcp-{}", port.trim().to_ascii_lowercase());
    if daemon.find_connected_session(&base).await.is_none() {
        return base;
    }
    for n in 2..=99 {
        let candidate = format!("{base}-{n}");
        if daemon.find_connected_session(&candidate).await.is_none() {
            return candidate;
        }
    }
    format!("{base}-{}", uuid::Uuid::new_v4().simple())
}

async fn call_tool(state: &McpState, params: Option<Value>) -> Result<Value> {
    let daemon = &state.daemon;
    let params = params.unwrap_or_else(|| json!({}));
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("tools/call requires name"))?;
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let session_arg = string_arg(&args, "session").filter(|s| !s.trim().is_empty());
    let session = session_arg
        .clone()
        .unwrap_or_else(|| DEFAULT_SESSION.to_string());

    match name {
        "list_ports" => Ok(json!({"ports": daemon.list_ports().await?})),
        "list_sessions" => {
            let mut entries: Vec<Value> = Vec::new();
            for st in daemon.list_sessions().await {
                let mut val = serde_json::to_value(&st)?;
                if let Some(obj) = val.as_object_mut() {
                    if st.state == "connected" {
                        obj.insert("shared".to_string(), json!(true));
                    }
                }
                entries.push(val);
            }
            for inst in live_port_peers() {
                let Some(endpoint) = inst.ipc.clone() else {
                    continue;
                };
                let peer_sess = if inst.session.trim().is_empty() {
                    DEFAULT_SESSION.to_string()
                } else {
                    inst.session.clone()
                };
                let target = RemoteSessionTarget {
                    endpoint,
                    session: peer_sess.clone(),
                    port: inst.port.clone().unwrap_or_default(),
                    pid: inst.pid,
                };
                let mut val = fetch_remote_status(&target).await.unwrap_or_else(|_| {
                    json!({
                        "session": peer_sess,
                        "state": "connected",
                        "port": inst.port,
                        "baudrate": inst.baudrate,
                    })
                });
                if let Some(obj) = val.as_object_mut() {
                    obj.insert(
                        "session".to_string(),
                        json!(format!("peer:{}:{}", inst.pid, peer_sess)),
                    );
                    obj.insert("peer_pid".to_string(), json!(inst.pid));
                    obj.insert("shared".to_string(), json!(true));
                    if let Some(prof) = &inst.profile {
                        obj.insert("profile".to_string(), json!(prof));
                    }
                }
                entries.push(val);
            }
            Ok(json!({"sessions": entries}))
        }
        "get_status" => match resolve_target(state, &session).await? {
            SessionTarget::Local(id) => Ok(serde_json::to_value(daemon.status(&id).await?)?),
            SessionTarget::Remote(target) => {
                let mut val = fetch_remote_status(&target).await?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("session".to_string(), json!(session));
                    obj.insert("shared".to_string(), json!(true));
                    obj.insert("peer_pid".to_string(), json!(target.pid));
                }
                Ok(val)
            }
        },
        "connect" => {
            let has_explicit_target =
                string_arg(&args, "profile").is_some() || string_arg(&args, "port").is_some();
            if !has_explicit_target {
                if let Some((existing_id, existing_prof, status)) = daemon
                    .find_connected_session(&session)
                    .await
                    .or(daemon.find_any_connected_session().await)
                {
                    if session_arg.is_some() && session != existing_id {
                        daemon.register_session_alias(&session, &existing_id).await;
                    }
                    return reused_session_value(
                        &status,
                        &existing_prof,
                        format!(
                            "Reused existing active session '{existing_id}' on {}; terminal and MCP share live RX/TX.",
                            existing_prof.port
                        ),
                        None,
                    );
                }
                let peers = live_port_peers();
                if peers.len() == 1 {
                    let inst = peers.into_iter().next().expect("len == 1");
                    let target = RemoteSessionTarget {
                        endpoint: inst.ipc.expect("checked is_some"),
                        session: if inst.session.trim().is_empty() {
                            DEFAULT_SESSION.to_string()
                        } else {
                            inst.session
                        },
                        port: inst.port.unwrap_or_default(),
                        pid: inst.pid,
                    };
                    return attach_remote_peer(state, &session, target).await;
                }
            }

            let profile = profile_from_args(daemon, &args).await?;
            let requested_baudrate =
                optional_u64_arg(&args, "baudrate")?.and_then(|v| u32::try_from(v).ok());

            if let Some((existing_id, existing_prof, status)) =
                daemon.find_connected_session_by_port(&profile.port).await
            {
                if session != existing_id {
                    daemon.register_session_alias(&session, &existing_id).await;
                }
                let baud_note = requested_baudrate
                    .filter(|b| *b != existing_prof.baudrate)
                    .map(|req_b| {
                        format!(
                            "Kept existing connection at {} baud (requested {} ignored to avoid disrupting live terminal).",
                            existing_prof.baudrate, req_b
                        )
                    });
                return reused_session_value(
                    &status,
                    &existing_prof,
                    format!(
                        "Reused existing active session '{existing_id}' on {}; terminal and MCP share live RX/TX.",
                        existing_prof.port
                    ),
                    baud_note,
                );
            }

            if let Some(target) = find_peer_by_port(&profile.port) {
                return attach_remote_peer(state, &session, target).await;
            }

            let target_session = if let Some((existing_id, existing_prof, _)) =
                daemon.find_connected_session(&session).await
            {
                if session_arg.is_none() {
                    allocate_port_session_id(daemon, &profile.port).await
                } else {
                    bail!(
                        "session '{}' is already connected to {}; pass a different session name or omit 'session' to open {} without interrupting '{}'",
                        existing_id,
                        existing_prof.port,
                        profile.port,
                        existing_id
                    );
                }
            } else {
                session.clone()
            };

            let port_copy = profile.port.clone();
            let profile_name = profile.name.clone();
            let nl_escaped = escape_newline(&profile.newline);
            match daemon
                .connect_preserving_live_peers(Some(target_session), profile)
                .await
            {
                Ok(status) => {
                    state.remote_sessions.write().await.remove(&session);
                    let mut val = serde_json::to_value(status)?;
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("profile".to_string(), json!(profile_name));
                        obj.insert("newline".to_string(), json!(nl_escaped));
                    }
                    Ok(val)
                }
                Err(err) => {
                    let msg = format!("{err:#}");
                    if msg.to_ascii_lowercase().contains("access denied")
                        || msg.to_ascii_lowercase().contains("busy")
                    {
                        let holders: Vec<u32> = instance::list_active_instances()
                            .into_iter()
                            .filter(|i| {
                                !i.is_self
                                    && i.port
                                        .as_deref()
                                        .is_some_and(|p| p.eq_ignore_ascii_case(&port_copy))
                            })
                            .map(|i| i.pid)
                            .collect();
                        if !holders.is_empty() {
                            bail!("{msg} [zero-serial PID(s) holding {port_copy}: {holders:?}]");
                        }
                    }
                    Err(err)
                }
            }
        }
        "disconnect" => {
            if let Some(remote) = state.remote_sessions.write().await.remove(&session) {
                return Ok(json!({
                    "disconnected": true,
                    "detached_proxy": true,
                    "shared_session_kept_open": remote.session,
                    "port": remote.port
                }));
            }
            if let Some(real_target) = daemon.detach_alias(&session).await {
                return Ok(json!({
                    "disconnected": true,
                    "detached_alias": true,
                    "shared_session_kept_open": real_target
                }));
            }
            daemon.disconnect(&session).await?;
            Ok(json!({"disconnected": true, "session": session}))
        }
        "send" => {
            let data = string_arg(&args, "data").unwrap_or_default();
            let hex_mode = bool_arg(&args, "hex_mode").unwrap_or(false);
            let explicit_newline = string_arg(&args, "newline");
            let config = daemon.config_snapshot().await;
            match resolve_target(state, &session).await? {
                SessionTarget::Local(id) => {
                    let session_newline = daemon
                        .session(&id)
                        .await
                        .ok()
                        .map(|s| s.profile().newline.clone());
                    let effective_newline = resolve_send_newline(
                        &data,
                        hex_mode,
                        explicit_newline.as_deref(),
                        session_newline.as_deref(),
                        &config.serial.newline,
                    );
                    let mut payload = decode_verbatim_or_hex(&data, hex_mode, "")?;
                    payload.extend_from_slice(effective_newline.as_bytes());
                    let sent = daemon.send(&id, payload.into()).await?;
                    Ok(json!({
                        "sent_bytes": sent,
                        "session": session,
                        "hex_mode": hex_mode,
                        "newline": escape_newline(&effective_newline)
                    }))
                }
                SessionTarget::Remote(target) => {
                    let remote_nl = fetch_remote_profile(&target).await.map(|p| p.newline);
                    let effective_newline = resolve_send_newline(
                        &data,
                        hex_mode,
                        explicit_newline.as_deref(),
                        remote_nl.as_deref(),
                        &config.serial.newline,
                    );
                    let mut payload = decode_verbatim_or_hex(&data, hex_mode, "")?;
                    payload.extend_from_slice(effective_newline.as_bytes());
                    let mut req = ipc::request_with_defaults("send");
                    req.session = Some(target.session.clone());
                    req.payload_b64 =
                        Some(base64::engine::general_purpose::STANDARD.encode(&payload));
                    let res = ipc::request(&target.endpoint, req).await?;
                    let sent = res.get("sent_bytes").and_then(Value::as_u64).unwrap_or(0);
                    Ok(json!({
                        "sent_bytes": sent,
                        "session": session,
                        "hex_mode": hex_mode,
                        "newline": escape_newline(&effective_newline),
                        "shared": true,
                        "peer_pid": target.pid
                    }))
                }
            }
        }
        "read" => {
            let config = daemon.config_snapshot().await;
            let cursor = optional_u64_arg(&args, "cursor")?.unwrap_or(0);
            let max_bytes = optional_usize_arg(&args, "max_bytes")?
                .unwrap_or(config.service.max_read_bytes)
                .min(config.service.max_read_bytes);
            let mut result = match resolve_target(state, &session).await? {
                SessionTarget::Local(id) => {
                    serde_json::to_value(daemon.read(&id, cursor, max_bytes).await?)?
                }
                SessionTarget::Remote(target) => {
                    let mut req = ipc::request_with_defaults("read");
                    req.session = Some(target.session.clone());
                    req.cursor = Some(cursor);
                    req.max_bytes = Some(max_bytes);
                    ipc::request(&target.endpoint, req).await?
                }
            };
            if string_arg(&args, "format").as_deref() == Some("text") {
                if let Some(object) = result.as_object_mut() {
                    object.remove("hex");
                }
            }
            if string_arg(&args, "format").as_deref() == Some("hex") {
                if let Some(object) = result.as_object_mut() {
                    object.remove("text");
                }
            }
            Ok(result)
        }
        "list_quick_cmds" => {
            let config = daemon.config_snapshot().await;
            Ok(json!({"commands": config.quick_commands}))
        }
        "run_quick_cmd" => {
            let command_name =
                string_arg(&args, "name").ok_or_else(|| anyhow::anyhow!("name is required"))?;
            match resolve_target(state, &session).await? {
                SessionTarget::Local(id) => {
                    let exec = daemon.execute_quick_cmd(&id, &command_name, true).await?;
                    Ok(serde_json::to_value(exec)?)
                }
                SessionTarget::Remote(target) => {
                    let mut req = ipc::request_with_defaults("run_quick_cmd");
                    req.session = Some(target.session.clone());
                    req.name = Some(command_name);
                    req.wait = true;
                    ipc::request(&target.endpoint, req).await
                }
            }
        }
        "log_path" => match resolve_target(state, &session).await? {
            SessionTarget::Local(id) => {
                let sess = daemon.session(&id).await?;
                Ok(json!({"path": sess.log_path()}))
            }
            SessionTarget::Remote(target) => {
                let mut req = ipc::request_with_defaults("log_path");
                req.session = Some(target.session);
                ipc::request(&target.endpoint, req).await
            }
        },
        "read_log_tail" => {
            let lines = optional_usize_arg(&args, "lines")?.unwrap_or(50);
            match resolve_target(state, &session).await? {
                SessionTarget::Local(id) => {
                    let sess = daemon.session(&id).await?;
                    sess.flush_log().await?;
                    let path = sess
                        .log_path()
                        .ok_or_else(|| anyhow::anyhow!("logging is disabled"))?;
                    let entries = logging::read_tail(Path::new(&path), lines).await?;
                    Ok(json!({"path": path, "entries": entries}))
                }
                SessionTarget::Remote(target) => {
                    let mut req = ipc::request_with_defaults("read_log_tail");
                    req.session = Some(target.session);
                    req.max_bytes = Some(lines);
                    ipc::request(&target.endpoint, req).await
                }
            }
        }
        "save_log" => {
            let destination = string_arg(&args, "path");
            match resolve_target(state, &session).await? {
                SessionTarget::Local(id) => {
                    let sess = daemon.session(&id).await?;
                    sess.flush_log().await?;
                    let source = sess
                        .log_path()
                        .ok_or_else(|| anyhow::anyhow!("logging is disabled"))?;
                    if let Some(dest) = destination {
                        if let Some(parent) = Path::new(&dest).parent() {
                            if !parent.as_os_str().is_empty() {
                                tokio::fs::create_dir_all(parent).await?;
                            }
                        }
                        tokio::fs::copy(&source, &dest).await?;
                        Ok(json!({"path": dest}))
                    } else {
                        Ok(json!({"path": source}))
                    }
                }
                SessionTarget::Remote(target) => {
                    let mut req = ipc::request_with_defaults("save_log");
                    req.session = Some(target.session);
                    req.data = destination;
                    ipc::request(&target.endpoint, req).await
                }
            }
        }
        _ => bail!("unknown tool: {name}"),
    }
}

fn normalize_mcp_newline(nl: &str) -> String {
    let trimmed = nl.trim();
    if trimmed.eq_ignore_ascii_case("cr") {
        return "\r".to_string();
    }
    if trimmed.eq_ignore_ascii_case("lf") {
        return "\n".to_string();
    }
    if trimmed.eq_ignore_ascii_case("crlf") {
        return "\r\n".to_string();
    }
    if trimmed.eq_ignore_ascii_case("none") {
        return String::new();
    }
    let once = unescape_text(nl);
    // Also recover double-escaped newline sequences from MCP clients (e.g. JSON "\\\\r" -> "\\r").
    match once.as_str() {
        r"\r" => "\r".to_string(),
        r"\n" => "\n".to_string(),
        r"\r\n" => "\r\n".to_string(),
        r"\t" => "\t".to_string(),
        _ => once,
    }
}

fn resolve_send_newline(
    data: &str,
    hex_mode: bool,
    explicit_newline: Option<&str>,
    session_newline: Option<&str>,
    default_newline: &str,
) -> String {
    if let Some(nl) = explicit_newline {
        return normalize_mcp_newline(nl);
    }
    if hex_mode || data.is_empty() {
        return String::new();
    }
    if data
        .bytes()
        .last()
        .is_some_and(|b| b == b'\r' || b == b'\n' || (b < 0x20 && b != b'\t'))
    {
        return String::new();
    }
    if let Some(nl) = session_newline.filter(|s| !s.is_empty()) {
        return normalize_mcp_newline(nl);
    }
    if !default_newline.is_empty() {
        return normalize_mcp_newline(default_newline);
    }
    "\r\n".to_string()
}

async fn profile_from_args(daemon: &Daemon, args: &Value) -> Result<SerialProfile> {
    let config = daemon.config_snapshot().await;
    if let Some(name) = string_arg(args, "profile") {
        return config
            .profile(&name)
            .ok_or_else(|| anyhow::anyhow!("profile not found: {name}"));
    }
    let port = string_arg(args, "port").ok_or_else(|| anyhow::anyhow!("port is required"))?;
    let mut profile = config.serial.to_profile("mcp", port);
    if let Some(baudrate) = optional_u64_arg(args, "baudrate")? {
        profile.baudrate =
            u32::try_from(baudrate).map_err(|_| anyhow::anyhow!("baudrate is out of range"))?;
        if profile.baudrate == 0 {
            bail!("baudrate must be positive");
        }
    }
    if let Some(bytesize) = optional_u64_arg(args, "bytesize")? {
        profile.bytesize =
            u8::try_from(bytesize).map_err(|_| anyhow::anyhow!("bytesize is out of range"))?;
        if !matches!(profile.bytesize, 5..=8) {
            bail!("bytesize must be between 5 and 8");
        }
    }
    if let Some(value) = args.get("stopbits") {
        let stopbits = value
            .as_f64()
            .ok_or_else(|| anyhow::anyhow!("stopbits must be a number"))?;
        if !stopbits.is_finite()
            || ((stopbits - 1.0).abs() > f64::EPSILON && (stopbits - 2.0).abs() > f64::EPSILON)
        {
            bail!("stopbits must be 1 or 2");
        }
        profile.stopbits = if (stopbits - 1.0).abs() < f64::EPSILON {
            1.0
        } else {
            2.0
        };
    }
    if let Some(value) = string_arg(args, "parity") {
        profile.parity = serde_json::from_value(Value::String(value))?;
    }
    if let Some(value) = string_arg(args, "flowcontrol") {
        profile.flowcontrol = serde_json::from_value(Value::String(value))?;
    }
    if let Some(value) = string_arg(args, "encoding") {
        profile.encoding = value;
    }
    if let Some(value) = string_arg(args, "newline") {
        profile.newline = normalize_mcp_newline(&value);
    }
    Ok(profile)
}

fn string_arg(args: &Value, name: &str) -> Option<String> {
    args.get(name)
        .and_then(Value::as_str)
        .map(ToString::to_string)
}

fn bool_arg(args: &Value, name: &str) -> Option<bool> {
    args.get(name).and_then(Value::as_bool)
}

fn optional_u64_arg(args: &Value, name: &str) -> Result<Option<u64>> {
    match args.get(name) {
        None => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| anyhow::anyhow!("{name} must be a non-negative integer")),
    }
}

fn optional_usize_arg(args: &Value, name: &str) -> Result<Option<usize>> {
    let Some(value) = optional_u64_arg(args, name)? else {
        return Ok(None);
    };
    usize::try_from(value)
        .map(Some)
        .map_err(|_| anyhow::anyhow!("{name} is out of range"))
}

fn tool_result(value: Value, is_error: bool) -> Value {
    json!({
        "content": [{"type": "text", "text": serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string())}],
        "isError": is_error
    })
}

fn tool_definitions() -> Vec<Value> {
    vec![
        tool(
            "list_ports",
            "Enumerate available serial ports",
            object_schema(&[], &[]),
        ),
        tool(
            "list_sessions",
            "List active serial sessions (check this FIRST before `connect`! If an existing session such as 'local' or your target port is already connected, reuse it directly with `send`/`read`/`run_quick_cmd` without calling `connect` or `disconnect`, so the user's terminal and MCP share live RX/TX).",
            object_schema(&[], &[]),
        ),
        tool(
            "get_status",
            "Get one session status (defaults to shared 'local' session)",
            object_schema(&[("session", "string")], &[]),
        ),
        tool(
            "connect",
            "Open a serial session by saved profile or explicit port settings. If the target port (or 'local' session when omitted) is ALREADY open in zero-serial, automatically reuses & shares that active session (`reused: true`) without reopening/disrupting the user's terminal; reports detailed OS cause if busy/missing.",
            object_schema(
                &[
                    ("session", "string"),
                    ("profile", "string"),
                    ("port", "string"),
                    ("baudrate", "integer"),
                    ("bytesize", "integer"),
                    ("parity", "string"),
                    ("stopbits", "number"),
                    ("flowcontrol", "string"),
                    ("encoding", "string"),
                    ("newline", "string"),
                ],
                &[],
            ),
        ),
        tool(
            "disconnect",
            "Close a serial session. Avoid disconnecting an existing shared user session ('local' / terminal-bound) unless explicitly asked.",
            object_schema(&[("session", "string")], &[]),
        ),
        tool(
            "send",
            "Send text verbatim (UTF-8, NO backslash unescaping on `data` so `\\t`, `\\n`, `\\\\`, Windows paths, awk/printf stay intact) or hex bytes (`hex_mode=true` for control bytes like `03`/`09`/`0d`). `newline` supports `\\r`, `\\n`, `\\r\\n`, `CR`, `LF`, `CRLF`, `\"\"`; when omitted in text mode, appends session/config newline (or \"\\r\\n\") unless `data` ends with CR/LF/control byte.",
            object_schema(
                &[
                    ("session", "string"),
                    ("data", "string"),
                    ("hex_mode", "boolean"),
                    ("newline", "string"),
                ],
                &["data"],
            ),
        ),
        tool(
            "read",
            "Read a bounded cursor range from the RX ring",
            object_schema(
                &[
                    ("session", "string"),
                    ("cursor", "integer"),
                    ("max_bytes", "integer"),
                    ("format", "string"),
                ],
                &[],
            ),
        ),
        tool(
            "list_quick_cmds",
            "List configured quick commands",
            object_schema(&[], &[]),
        ),
        tool(
            "run_quick_cmd",
            "Run a configured quick command (multi-line commands send line-by-line with newline and configured line_delay_ms)",
            object_schema(&[("session", "string"), ("name", "string")], &["name"]),
        ),
        tool(
            "log_path",
            "Return the active session log file path (.log or .zstlog)",
            object_schema(&[("session", "string")], &[]),
        ),
        tool(
            "read_log_tail",
            "Read bounded tail lines/records from the active .log or .zstlog file",
            object_schema(&[("session", "string"), ("lines", "integer")], &[]),
        ),
        tool(
            "save_log",
            "Flush and return or copy the active session log file",
            object_schema(&[("session", "string"), ("path", "string")], &[]),
        ),
    ]
}

fn tool(name: &str, description: &str, input_schema: Value) -> Value {
    json!({"name": name, "description": description, "inputSchema": input_schema})
}

fn object_schema(properties: &[(&str, &str)], required: &[&str]) -> Value {
    let mut map = Map::new();
    for (name, kind) in properties {
        map.insert((*name).to_string(), json!({"type": kind}));
    }
    json!({"type": "object", "properties": map, "required": required})
}

#[cfg(test)]
mod tests {
    use super::{call_tool, McpState};
    use crate::config::Config;
    use crate::daemon::Daemon;
    use crate::model::QuickCommand;
    use serde_json::json;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    fn test_state(daemon: Daemon) -> McpState {
        McpState::new(daemon, Arc::new(RwLock::new("test-token".to_string())))
    }

    #[tokio::test]
    async fn mcp_sees_live_quick_command_updates() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let daemon = Daemon::with_config_path(Config::default(), Some(cfg_path));
        let state = test_state(daemon.clone());

        daemon
            .upsert_quick_command(QuickCommand {
                name: "info".to_string(),
                data: "ATI".to_string(),
                group: "AT".to_string(),
                note: "Device info".to_string(),
                ..Default::default()
            })
            .await
            .unwrap();

        let res = call_tool(&state, Some(json!({"name": "list_quick_cmds"})))
            .await
            .unwrap();
        let commands = res["commands"].as_array().unwrap();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0]["name"], "info");
        assert_eq!(commands[0]["group"], "AT");
    }

    #[tokio::test]
    async fn refresh_mcp_token_updates_live_token_store() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let daemon = Daemon::with_config_path(Config::default(), Some(cfg_path.clone()));
        let token_store = daemon.live_token_store();

        let new_tok = daemon
            .refresh_mcp_token(Some("fixed-ascii-token-123".to_string()))
            .await
            .unwrap();
        assert_eq!(new_tok, "fixed-ascii-token-123");
        assert_eq!(*token_store.read().await, "fixed-ascii-token-123");

        let reloaded = Config::load_from(&cfg_path).unwrap();
        assert_eq!(
            reloaded.service.mcp_token.as_deref(),
            Some("fixed-ascii-token-123")
        );
    }

    #[test]
    fn resolves_send_newline_smartly_for_omitted_and_explicit_values() {
        use super::resolve_send_newline;

        assert_eq!(
            resolve_send_newline("getprop", false, None, Some("\r"), "\r\n"),
            "\r"
        );
        assert_eq!(
            resolve_send_newline("getprop", false, None, None, "\r\n"),
            "\r\n"
        );
        assert_eq!(
            resolve_send_newline("getprop\n", false, None, Some("\r"), "\r\n"),
            ""
        );
        assert_eq!(
            resolve_send_newline("\x03", false, None, Some("\r"), "\r\n"),
            ""
        );
        assert_eq!(
            resolve_send_newline("01 02", true, None, Some("\r"), "\r\n"),
            ""
        );
        assert_eq!(
            resolve_send_newline("getprop", false, Some(""), Some("\r"), "\r\n"),
            ""
        );
        assert_eq!(
            resolve_send_newline("getprop", false, Some("\r"), Some("\n"), "\r\n"),
            "\r"
        );
        assert_eq!(
            resolve_send_newline("getprop", false, Some(r"\r"), Some("\n"), "\r\n"),
            "\r"
        );
        assert_eq!(
            resolve_send_newline("getprop", false, Some(r"\\r"), Some("\n"), "\r\n"),
            "\r"
        );
        assert_eq!(
            resolve_send_newline("getprop", false, Some("CR"), Some("\n"), "\r\n"),
            "\r"
        );
        assert_eq!(
            resolve_send_newline("getprop", false, Some("CRLF"), Some("\n"), "\r\n"),
            "\r\n"
        );
    }

    #[test]
    fn mcp_send_text_preserves_backslashes_and_escapes_verbatim() {
        use super::decode_verbatim_or_hex;

        let p1 = decode_verbatim_or_hex(r"echo S\tT\\U", false, "").unwrap();
        assert_eq!(p1, br"echo S\tT\\U");

        let p2 = decode_verbatim_or_hex(r"echo N1\nN2", false, "").unwrap();
        assert_eq!(p2, br"echo N1\nN2");

        let p3 = decode_verbatim_or_hex(r"C:\temp\awk -F'\t'", false, "").unwrap();
        assert_eq!(p3, br"C:\temp\awk -F'\t'");
    }

    #[tokio::test]
    async fn mcp_connect_preserves_detailed_root_cause_error() {
        let daemon = Daemon::with_config_path(Config::default(), None);
        let state = test_state(daemon);
        let err = call_tool(
            &state,
            Some(json!({
                "name": "connect",
                "arguments": {"port": "COM254", "baudrate": 115200}
            })),
        )
        .await
        .unwrap_err();
        let full = format!("{err:#}");
        assert!(full.contains("COM254"), "unexpected error: {full}");
        assert!(
            full.contains("not found") || full.contains("cannot find") || full.contains("os error"),
            "missing detailed OS error reason: {full}"
        );
    }

    #[tokio::test]
    async fn mcp_reuses_active_terminal_session_and_detaches_alias_safely() {
        use crate::model::SerialProfile;
        use crate::session::Session;

        let daemon = Daemon::with_config_path(Config::default(), None);
        let sess = Session::test_dummy(
            "local",
            SerialProfile {
                name: "COM8-debug".to_string(),
                port: "COM8".to_string(),
                baudrate: 921600,
                newline: "\r".to_string(),
                ..Default::default()
            },
        );
        daemon.insert_test_session(sess).await;
        let state = test_state(daemon.clone());

        // Default `connect` with matching port reuses the live `local` session without error.
        let res1 = call_tool(
            &state,
            Some(json!({
                "name": "connect",
                "arguments": {"port": "COM8", "baudrate": 115200}
            })),
        )
        .await
        .unwrap();
        assert_eq!(res1["session"], "local");
        assert_eq!(res1["port"], "COM8");
        assert_eq!(res1["baudrate"], 921600);
        assert_eq!(res1["reused"], true);
        assert_eq!(res1["shared"], true);
        assert!(res1["baudrate_note"].as_str().is_some());

        // Calling `connect` with a custom session name binds an alias rather than failing or kicking.
        let res2 = call_tool(
            &state,
            Some(json!({
                "name": "connect",
                "arguments": {"session": "agent-1", "port": "COM8"}
            })),
        )
        .await
        .unwrap();
        assert_eq!(res2["session"], "local");
        assert_eq!(res2["reused"], true);

        let st = call_tool(
            &state,
            Some(json!({
                "name": "get_status",
                "arguments": {"session": "agent-1"}
            })),
        )
        .await
        .unwrap();
        assert_eq!(st["port"], "COM8");
        assert_eq!(st["state"], "connected");

        // Disconnecting the agent's alias keeps the shared `local` session intact.
        let disc = call_tool(
            &state,
            Some(json!({
                "name": "disconnect",
                "arguments": {"session": "agent-1"}
            })),
        )
        .await
        .unwrap();
        assert_eq!(disc["detached_alias"], true);
        assert!(daemon.session("local").await.is_ok());

        // Connecting a different port without `session` picks a distinct session ID instead of clobbering `local`.
        let err = call_tool(
            &state,
            Some(json!({
                "name": "connect",
                "arguments": {"port": "COM254"}
            })),
        )
        .await
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            !msg.contains("session already exists"),
            "should allocate distinct session ID cleanly: {msg}"
        );
        assert!(daemon.session("local").await.is_ok());
    }
}
