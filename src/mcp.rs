use crate::daemon::Daemon;
use crate::ipc::decode_text_or_hex;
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
                    "error": {"code": -32600, "message": error.to_string()}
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
            Err(error) => Ok(tool_result(json!({"error": error.to_string()}), true)),
        },
        "notifications/initialized" => Ok(json!({})),
        _ => Err(anyhow::anyhow!("method not found: {}", request.method)),
    };

    let response = match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(error) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": -32601, "message": error.to_string()}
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
            Ok(serde_json::to_value(
                daemon.connect(Some(session), profile).await?,
            )?)
        }
        "disconnect" => {
            daemon.disconnect(&session).await?;
            Ok(json!({"disconnected": true, "session": session}))
        }
        "send" => {
            let data = string_arg(&args, "data").unwrap_or_default();
            let hex_mode = bool_arg(&args, "hex_mode").unwrap_or(false);
            let newline = string_arg(&args, "newline").unwrap_or_default();
            let payload = decode_text_or_hex(&data, hex_mode, &newline)?;
            let sent = daemon.send(&session, payload.into()).await?;
            Ok(json!({"sent_bytes": sent, "session": session, "hex_mode": hex_mode}))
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
            let payload = decode_text_or_hex(&command.data, command.hex_mode, &command.newline)?;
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

async fn profile_from_args(daemon: &Daemon, args: &Value) -> Result<SerialProfile> {
    if let Some(name) = string_arg(args, "profile") {
        let config = daemon.config_snapshot().await;
        return config
            .profile(&name)
            .ok_or_else(|| anyhow::anyhow!("profile not found: {name}"));
    }
    let port = string_arg(args, "port").ok_or_else(|| anyhow::anyhow!("port is required"))?;
    let mut profile = SerialProfile::default();
    profile.name = "mcp".to_string();
    profile.port = port;
    let baudrate = optional_u64_arg(args, "baudrate")?.unwrap_or(115_200);
    profile.baudrate =
        u32::try_from(baudrate).map_err(|_| anyhow::anyhow!("baudrate is out of range"))?;
    if profile.baudrate == 0 {
        bail!("baudrate must be positive");
    }
    let bytesize = optional_u64_arg(args, "bytesize")?.unwrap_or(8);
    profile.bytesize =
        u8::try_from(bytesize).map_err(|_| anyhow::anyhow!("bytesize is out of range"))?;
    if !matches!(profile.bytesize, 5..=8) {
        bail!("bytesize must be between 5 and 8");
    }
    let stopbits = args
        .get("stopbits")
        .map(|value| {
            value
                .as_f64()
                .ok_or_else(|| anyhow::anyhow!("stopbits must be a number"))
        })
        .transpose()?
        .unwrap_or(1.0);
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
        profile.newline = value;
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
            "Open a serial session",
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
            "Send text or hexadecimal bytes",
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
            "Return the binary capture path",
            object_schema(&[("session", "string")], &[]),
        ),
        tool(
            "read_log_tail",
            "Read a bounded tail of binary capture records",
            object_schema(&[("session", "string"), ("lines", "integer")], &[]),
        ),
        tool(
            "save_log",
            "Return or copy the binary capture file",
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
}
