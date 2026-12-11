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
use std::sync::{mpsc as std_mpsc, Arc};
use std::time::Duration;
use tokio::net::TcpStream;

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
    SwitchPanel {
        panel: PopupPanel,
        terminal_hwnd: isize,
    },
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
    rt: tokio::runtime::Runtime,
}

impl IpcBridge {
    pub fn new(endpoint: IpcEndpoint, session: String) -> Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .context("create UI tokio runtime")?;
        Ok(Self {
            endpoint,
            session,
            rt,
        })
    }

    pub fn start_panel_listener(
        &self,
        ctx: egui::Context,
        tx: std_mpsc::Sender<UiSignal>,
        popup_hwnd: Arc<AtomicIsize>,
    ) {
        let endpoint = self.endpoint.clone();
        self.rt.spawn(async move {
            let _ = listen_ui_events(&endpoint, ctx.clone(), tx.clone(), &popup_hwnd).await;
            let _ = tx.send(UiSignal::ParentClosed);
            ctx.request_repaint();
        });
    }

    pub fn fetch_snapshot(&self) -> Result<SnapshotData> {
        let endpoint = self.endpoint.clone();
        let session = self.session.clone();
        self.rt.block_on(async move {
            let cfg_val = ipc::request(&endpoint, ipc::request_with_defaults("get_config")).await?;
            let config: Config = serde_json::from_value(cfg_val)?;

            let ports_val =
                ipc::request(&endpoint, ipc::request_with_defaults("list_ports")).await?;
            let ports: Vec<PortInfo> = serde_json::from_value(
                ports_val
                    .get("ports")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!([])),
            )?;

            let mut st_req = ipc::request_with_defaults("status");
            st_req.session = Some(session.clone());
            let status = ipc::request(&endpoint, st_req)
                .await
                .ok()
                .and_then(|v| serde_json::from_value::<SessionStatus>(v).ok());

            let runtime = ipc::request(&endpoint, ipc::request_with_defaults("runtime_info"))
                .await
                .ok()
                .and_then(|v| serde_json::from_value::<RuntimeInfo>(v).ok());

            let mut lp_req = ipc::request_with_defaults("log_path");
            lp_req.session = Some(session);
            let log_path = ipc::request(&endpoint, lp_req)
                .await
                .ok()
                .and_then(|v| v.get("path").and_then(|p| p.as_str()).map(String::from));

            let instances = ipc::request(&endpoint, ipc::request_with_defaults("list_instances"))
                .await
                .ok()
                .and_then(|v| v.get("instances").cloned())
                .and_then(|v| serde_json::from_value::<Vec<InstanceInfo>>(v).ok())
                .unwrap_or_default();

            Ok(SnapshotData {
                config,
                ports,
                status,
                runtime,
                log_path,
                instances,
            })
        })
    }

    pub fn list_ports(&self) -> Result<Vec<PortInfo>> {
        let endpoint = self.endpoint.clone();
        self.rt.block_on(async move {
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
        self.rt.block_on(async move {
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
        self.rt.block_on(async move {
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
        self.rt.block_on(async move {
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
        self.rt.block_on(async move {
            let mut req = ipc::request_with_defaults("save_config");
            req.config = Some(cfg);
            let val = ipc::request(&endpoint, req).await?;
            Ok(serde_json::from_value(val)?)
        })
    }

    pub fn refresh_mcp_token(&self) -> Result<String> {
        let endpoint = self.endpoint.clone();
        self.rt.block_on(async move {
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
        self.rt.block_on(async move {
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
        self.rt.block_on(async move {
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
        self.rt.block_on(async move {
            let mut req = ipc::request_with_defaults("cleanup_instances");
            req.name = target_pid.map(|p| p.to_string());
            req.force = force_all;
            let val = ipc::request(&endpoint, req).await?;
            Ok(serde_json::from_value(val)?)
        })
    }
}

async fn listen_ui_events(
    endpoint: &IpcEndpoint,
    ctx: egui::Context,
    tx: std_mpsc::Sender<UiSignal>,
    popup_hwnd: &AtomicIsize,
) -> Result<()> {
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

    let _keep_writer = writer;
    loop {
        let Some(frame) = read_frame(&mut reader).await? else {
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
                    if tx
                        .send(UiSignal::SwitchPanel {
                            panel,
                            terminal_hwnd: hwnd,
                        })
                        .is_err()
                    {
                        break;
                    }
                    let _ = popup_hwnd.load(Ordering::Relaxed);
                    let _ = win32::capture_terminal_hwnd();
                    ctx.request_repaint();
                }
            }
        }
    }
    Ok(())
}
