use crate::daemon::Daemon;
use crate::ipc::{decode_verbatim_or_hex, escape_newline, unescape_text};
use crate::logging;
use crate::model::SerialProfile;
use anyhow::{bail, Context, Result};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::{oneshot, RwLock};

const DEFAULT_MCP_PROTOCOL_VERSION: &str = "2025-06-18";
const SUPPORTED_MCP_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2024-11-05", "2025-11-25"];

#[derive(Clone)]
struct McpState {
    daemon: Daemon,
    token: Arc<RwLock<String>>,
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
        let state = McpState {
            daemon,
            token: live_token,
        };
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
        "tools/call" => match call_tool(&state.daemon, request.params).await {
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

async fn call_tool(daemon: &Daemon, params: Option<Value>) -> Result<Value> {
    let params = params.unwrap_or_else(|| json!({}));
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("tools/call requires name"))?;
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let session = string_arg(&args, "session").unwrap_or_else(|| "local".to_string());

    match name {
        "list_ports" => Ok(json!({"ports": daemon.list_ports().await?})),
        "list_sessions" => Ok(json!({"sessions": daemon.list_sessions().await})),
        "get_status" => Ok(serde_json::to_value(daemon.status(&session).await?)?),
        "connect" => {
            let profile = profile_from_args(daemon, &args).await?;
            let port_copy = profile.port.clone();
            let profile_name = profile.name.clone();
            let nl_escaped = escape_newline(&profile.newline);
            match daemon.connect(Some(session), profile).await {
                Ok(status) => {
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
                        let holders: Vec<u32> = crate::instance::list_active_instances()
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
            daemon.disconnect(&session).await?;
            Ok(json!({"disconnected": true, "session": session}))
        }
        "send" => {
            let data = string_arg(&args, "data").unwrap_or_default();
            let hex_mode = bool_arg(&args, "hex_mode").unwrap_or(false);
            let explicit_newline = string_arg(&args, "newline");
            let session_newline = daemon
                .session(&session)
                .await
                .ok()
                .map(|s| s.profile().newline.clone());
            let config = daemon.config_snapshot().await;
            let effective_newline = resolve_send_newline(
                &data,
                hex_mode,
                explicit_newline.as_deref(),
                session_newline.as_deref(),
                &config.serial.newline,
            );
            let mut payload = decode_verbatim_or_hex(&data, hex_mode, "")?;
            payload.extend_from_slice(effective_newline.as_bytes());
            let sent = daemon.send(&session, payload.into()).await?;
            Ok(json!({
                "sent_bytes": sent,
                "session": session,
                "hex_mode": hex_mode,
                "newline": escape_newline(&effective_newline)
            }))
        }
        "read" => {
            let config = daemon.config_snapshot().await;
            let cursor = optional_u64_arg(&args, "cursor")?.unwrap_or(0);
            let max_bytes = optional_usize_arg(&args, "max_bytes")?
                .unwrap_or(config.service.max_read_bytes)
                .min(config.service.max_read_bytes);
            let mut result = serde_json::to_value(daemon.read(&session, cursor, max_bytes).await?)?;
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
            let config = daemon.config_snapshot().await;
            let command = config
                .quick_command(&command_name)
                .ok_or_else(|| anyhow::anyhow!("quick command not found: {command_name}"))?;
            let payload =
                decode_verbatim_or_hex(&command.data, command.hex_mode, &command.newline)?;
            let sent = daemon.send(&session, payload.into()).await?;
            Ok(json!({"sent_bytes": sent, "name": command_name}))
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
            let lines = optional_usize_arg(&args, "lines")?.unwrap_or(50);
            let entries = logging::read_tail(Path::new(&path), lines).await?;
            Ok(json!({"path": path, "entries": entries}))
        }
        "save_log" => {
            let session = daemon.session(&session).await?;
            session.flush_log().await?;
            let source = session
                .log_path()
                .ok_or_else(|| anyhow::anyhow!("logging is disabled"))?;
            if let Some(destination) = string_arg(&args, "path") {
                if let Some(parent) = Path::new(&destination).parent() {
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
            "List active serial sessions",
            object_schema(&[], &[]),
        ),
        tool(
            "get_status",
            "Get one session status",
            object_schema(&[("session", "string")], &[]),
        ),
        tool(
            "connect",
            "Open a serial session by saved profile or explicit port settings; reports detailed OS cause if busy/missing",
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
            "Close a serial session",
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
            "Run a configured quick command",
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
    use super::call_tool;
    use crate::config::Config;
    use crate::daemon::Daemon;
    use crate::model::QuickCommand;
    use serde_json::json;

    #[tokio::test]
    async fn mcp_sees_live_quick_command_updates() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let daemon = Daemon::with_config_path(Config::default(), Some(cfg_path));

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

        let res = call_tool(&daemon, Some(json!({"name": "list_quick_cmds"})))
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
        let err = call_tool(
            &daemon,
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
}
