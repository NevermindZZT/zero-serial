use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use serde_json::Value;
use std::net::SocketAddr;
use std::str::FromStr;
use uuid::Uuid;

use zero_serial::config::{self, Config};
use zero_serial::daemon::Daemon;
use zero_serial::instance;
use zero_serial::ipc;
use zero_serial::mcp::McpServer;
use zero_serial::model::{
    format_host_port, IpcEndpoint, RuntimeInfo, SerialProfile, DEFAULT_SESSION,
};
use zero_serial::terminal;
use zero_serial::ui;
use zero_serial::ui::ipc_bridge::PopupPanel;
use zero_serial::wt;

#[derive(Debug, Parser)]
#[command(
    name = "zero-serial",
    version,
    about = "Raw terminal-bridge serial console for Windows Terminal with popup UI, quick commands, and MCP"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Launch the raw terminal bridge with shortcut popups (default when no subcommand is given)
    Bridge {
        #[arg(long, default_value = DEFAULT_SESSION)]
        session: String,
        #[arg(long)]
        profile: Option<String>,
        #[arg(long)]
        port: Option<String>,
        #[arg(long)]
        baudrate: Option<u32>,
        #[arg(long)]
        ipc_bind: Option<String>,
        #[arg(long)]
        mcp_bind: Option<String>,
        #[arg(long)]
        token: Option<String>,
        #[arg(long)]
        no_mcp: bool,
        #[arg(long)]
        no_log: bool,
        #[arg(long)]
        advertise_host: Option<String>,
    },
    /// Open the popup UI window attached to a running zero-serial instance
    Ui {
        #[arg(long, default_value = DEFAULT_SESSION)]
        session: String,
        #[arg(long, default_value = "connect")]
        panel: String,
        #[arg(long)]
        address: Option<String>,
        #[arg(long)]
        token: Option<String>,
        #[arg(long, default_value_t = 0)]
        terminal_hwnd: isize,
        #[arg(long)]
        prewarm: bool,
    },
    /// Run headless background service (IPC + MCP) without terminal bridge
    Serve {
        #[arg(long)]
        ipc_bind: Option<String>,
        #[arg(long)]
        mcp_bind: Option<String>,
        #[arg(long)]
        token: Option<String>,
        #[arg(long)]
        profile: Option<String>,
        #[arg(long)]
        port: Option<String>,
        #[arg(long, default_value_t = 115_200)]
        baudrate: u32,
        #[arg(long)]
        no_log: bool,
        #[arg(long)]
        no_mcp: bool,
        #[arg(long)]
        advertise_host: Option<String>,
    },
    /// Print or install the Windows Terminal profile for zero-serial
    WtProfile {
        #[arg(long)]
        install: bool,
    },
    /// Import profiles, quick commands, and MCP config from legacy Python zero-serial-term
    ImportPython {
        #[arg(long)]
        path: Option<std::path::PathBuf>,
    },
    /// Enumerate available serial ports
    ListPorts,
    /// List active sessions on a running service
    ListSessions {
        #[arg(long)]
        address: Option<String>,
        #[arg(long)]
        token: Option<String>,
    },
    /// Connect a serial port or saved profile on a running service
    Connect {
        #[arg(long, default_value = DEFAULT_SESSION)]
        session: String,
        #[arg(long)]
        profile: Option<String>,
        #[arg(long)]
        port: Option<String>,
        #[arg(long, default_value_t = 115_200)]
        baudrate: u32,
        #[arg(long)]
        address: Option<String>,
        #[arg(long)]
        token: Option<String>,
    },
    /// Disconnect an active serial session
    Disconnect {
        #[arg(long, default_value = DEFAULT_SESSION)]
        session: String,
        #[arg(long)]
        address: Option<String>,
        #[arg(long)]
        token: Option<String>,
    },
    /// Show status of an active serial session
    Status {
        #[arg(long, default_value = DEFAULT_SESSION)]
        session: String,
        #[arg(long)]
        address: Option<String>,
        #[arg(long)]
        token: Option<String>,
    },
    /// Send text or hex payload to an active session
    Send {
        #[arg(long, default_value = DEFAULT_SESSION)]
        session: String,
        #[arg(long)]
        data: String,
        #[arg(long)]
        hex: bool,
        #[arg(long, default_value = "")]
        newline: String,
        #[arg(long)]
        address: Option<String>,
        #[arg(long)]
        token: Option<String>,
    },
    /// Read bounded bytes from the RX ring buffer
    Read {
        #[arg(long, default_value = DEFAULT_SESSION)]
        session: String,
        #[arg(long, default_value_t = 0)]
        cursor: u64,
        #[arg(long)]
        max_bytes: Option<usize>,
        #[arg(long)]
        address: Option<String>,
        #[arg(long)]
        token: Option<String>,
    },
    /// Attach raw terminal passthrough to a running `serve` service (Ctrl+\ to detach)
    Terminal {
        #[arg(long, default_value = DEFAULT_SESSION)]
        session: String,
        #[arg(long)]
        address: Option<String>,
        #[arg(long)]
        token: Option<String>,
    },
    /// Inspect or clean up leftover zero-serial processes and release held serial ports
    Cleanup {
        /// Release only the specified serial port (e.g. COM10)
        #[arg(long)]
        port: Option<String>,
        /// Terminate all running zero-serial instances cleanly
        #[arg(long)]
        all: bool,
        /// Only list active instances without modifying them
        #[arg(long)]
        list: bool,
    },
}

fn main() {
    install_crash_handler();
    if let Err(err) = run_cli() {
        let _ = crossterm::terminal::disable_raw_mode();
        let report = format_error_report(&err);
        let crash_path = write_crash_log(&report);
        let mut stderr = std::io::stderr().lock();
        let _ = std::io::Write::write_all(
            &mut stderr,
            format!("\r\n[zero-serial ERROR] {err:#}\r\n").as_bytes(),
        );
        if let Some(path) = crash_path {
            let _ = std::io::Write::write_all(
                &mut stderr,
                format!("Crash log: {}\r\n", path.display()).as_bytes(),
            );
        }
        let _ = std::io::Write::flush(&mut stderr);
        std::process::exit(1);
    }
}

fn install_crash_handler() {
    std::panic::set_hook(Box::new(|info| {
        let _ = crossterm::terminal::disable_raw_mode();
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_string()
        };
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".to_string());
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("unnamed");
        let args: Vec<String> = std::env::args().collect();
        let bt = std::backtrace::Backtrace::force_capture();
        let report = format!(
            "time: {}\npid: {}\nthread: {thread_name}\nargs: {args:?}\nlocation: {location}\npanic: {payload}\nbacktrace:\n{bt}\n",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f"),
            std::process::id(),
        );
        let crash_path = write_crash_log(&report);

        let mut stderr = std::io::stderr().lock();
        let _ = std::io::Write::write_all(
            &mut stderr,
            format!(
                "\r\n[zero-serial PANIC] thread '{thread_name}' panicked at {location}:\r\n{payload}\r\n"
            )
            .as_bytes(),
        );
        if let Some(path) = crash_path {
            let _ = std::io::Write::write_all(
                &mut stderr,
                format!("Crash log saved to: {}\r\n", path.display()).as_bytes(),
            );
        }
        let _ = std::io::Write::flush(&mut stderr);
    }));
}

fn format_error_report(err: &anyhow::Error) -> String {
    let args: Vec<String> = std::env::args().collect();
    format!(
        "time: {}\npid: {}\nargs: {args:?}\nerror: {err:#}\nbacktrace:\n{}\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f"),
        std::process::id(),
        err.backtrace(),
    )
}

fn write_crash_log(contents: &str) -> Option<std::path::PathBuf> {
    let cfg_dir = zero_serial::config::config_dir();
    let logs_dir = cfg_dir.join("logs");
    let _ = std::fs::create_dir_all(&logs_dir);
    let ts = chrono::Local::now().format("%Y%m%d_%H%M%S");
    let crash_file = logs_dir.join(format!("crash_{ts}_pid{}.log", std::process::id()));
    let _ = std::fs::write(&crash_file, contents);
    let _ = std::fs::write(cfg_dir.join("last_crash.log"), contents);
    if crash_file.exists() {
        Some(crash_file)
    } else {
        None
    }
}

fn run_cli() -> Result<()> {
    let cli = Cli::parse();
    let suppress_stdout_logs = matches!(
        cli.command,
        None | Some(Command::Bridge { .. })
            | Some(Command::Terminal { .. })
            | Some(Command::Ui { .. })
    );
    if !suppress_stdout_logs {
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "zero_serial=info".into()),
            )
            .with_target(false)
            .init();
    }

    match cli.command {
        Some(Command::Ui {
            session,
            panel,
            address,
            token,
            terminal_hwnd,
            prewarm,
        }) => {
            let endpoint = resolve_endpoint(address.as_deref(), token)?;
            return ui::run_popup_host(
                endpoint,
                session,
                PopupPanel::from_name(&panel),
                terminal_hwnd,
                prewarm,
            );
        }
        _ => {}
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("create tokio runtime")?;
    let res = rt.block_on(async_main(cli.command));
    rt.shutdown_timeout(std::time::Duration::from_millis(400));
    res
}

async fn async_main(command: Option<Command>) -> Result<()> {
    match command {
        None => run_bridge(BridgeOptions::default()).await,
        Some(Command::Bridge {
            session,
            profile,
            port,
            baudrate,
            ipc_bind,
            mcp_bind,
            token,
            no_mcp,
            no_log,
            advertise_host,
        }) => {
            run_bridge(BridgeOptions {
                session,
                profile,
                port,
                baudrate,
                ipc_bind,
                mcp_bind,
                token,
                no_mcp,
                no_log,
                advertise_host,
            })
            .await
        }
        Some(Command::Ui { .. }) => unreachable!(),
        Some(Command::Serve {
            ipc_bind,
            mcp_bind,
            token,
            profile,
            port,
            baudrate,
            no_log,
            no_mcp,
            advertise_host,
        }) => {
            serve(
                ipc_bind,
                mcp_bind,
                token,
                profile,
                port,
                baudrate,
                no_log,
                no_mcp,
                advertise_host,
            )
            .await
        }
        Some(Command::WtProfile { install }) => {
            let config = Config::load()?;
            if install {
                let (path, count) = wt::install_wt_profiles(&config.profiles, None)?;
                println!(
                    "Installed 'Zero Serial' + {count} serial preset(s) into {}",
                    path.display()
                );
            } else {
                let profiles = wt::build_wt_profiles(&config.profiles, None);
                let snippet = serde_json::to_string_pretty(&profiles)?;
                if let Some(path) = wt::find_wt_settings_path() {
                    println!("Detected Windows Terminal settings: {}", path.display());
                } else {
                    println!("Windows Terminal settings.json was not auto-detected.");
                }
                println!(
                    "Profile list ({} entries; use --install to sync automatically):\n{snippet}",
                    profiles.len()
                );
            }
            Ok(())
        }
        Some(Command::ImportPython { path }) => {
            let src = path
                .or_else(config::default_python_config_path)
                .ok_or_else(|| anyhow::anyhow!("legacy zero-serial-term config path not found"))?;
            let mut cfg = Config::load()?;
            let summary = cfg.import_python_config_from(&src)?;
            cfg.save()?;
            println!(
                "Imported from {}: {} profile(s), {} quick command(s), mcp={}",
                src.display(),
                summary.profiles_imported,
                summary.quick_cmds_imported,
                summary.mcp_imported
            );
            Ok(())
        }
        Some(Command::ListPorts) => {
            let daemon = Daemon::new(Config::load()?);
            print_json(&serde_json::json!({"ports": daemon.list_ports().await?}))
        }
        Some(Command::ListSessions { address, token }) => {
            let endpoint = resolve_endpoint(address.as_deref(), token)?;
            let mut request = ipc::request_with_defaults("list_sessions");
            request.session = None;
            print_json(&ipc::request(&endpoint, request).await?)
        }
        Some(Command::Connect {
            session,
            profile,
            port,
            baudrate,
            address,
            token,
        }) => {
            let endpoint = resolve_endpoint(address.as_deref(), token)?;
            let mut request = ipc::request_with_defaults("connect");
            request.session = Some(session);
            if let Some(name) = profile {
                request.name = Some(name);
            } else {
                let port =
                    port.ok_or_else(|| anyhow::anyhow!("--port or --profile is required"))?;
                let mut serial = SerialProfile::default();
                serial.name = "cli".to_string();
                serial.port = port;
                serial.baudrate = baudrate;
                request.profile = Some(serial);
            }
            print_json(&ipc::request(&endpoint, request).await?)
        }
        Some(Command::Disconnect {
            session,
            address,
            token,
        }) => {
            let endpoint = resolve_endpoint(address.as_deref(), token)?;
            let mut request = ipc::request_with_defaults("disconnect");
            request.session = Some(session);
            print_json(&ipc::request(&endpoint, request).await?)
        }
        Some(Command::Status {
            session,
            address,
            token,
        }) => {
            let endpoint = resolve_endpoint(address.as_deref(), token)?;
            let mut request = ipc::request_with_defaults("status");
            request.session = Some(session);
            print_json(&ipc::request(&endpoint, request).await?)
        }
        Some(Command::Send {
            session,
            data,
            hex,
            newline,
            address,
            token,
        }) => {
            let endpoint = resolve_endpoint(address.as_deref(), token)?;
            let mut request = ipc::request_with_defaults("send");
            request.session = Some(session);
            request.data = Some(data);
            request.hex_mode = hex;
            request.newline = Some(newline);
            print_json(&ipc::request(&endpoint, request).await?)
        }
        Some(Command::Read {
            session,
            cursor,
            max_bytes,
            address,
            token,
        }) => {
            let endpoint = resolve_endpoint(address.as_deref(), token)?;
            let mut request = ipc::request_with_defaults("read");
            request.session = Some(session);
            request.cursor = Some(cursor);
            request.max_bytes = max_bytes;
            print_json(&ipc::request(&endpoint, request).await?)
        }
        Some(Command::Terminal {
            session,
            address,
            token,
        }) => {
            let endpoint = resolve_endpoint(address.as_deref(), token)?;
            terminal::run(&endpoint, session).await
        }
        Some(Command::Cleanup { port, all, list }) => {
            if list {
                let instances = instance::list_active_instances();
                return print_json(&serde_json::json!({ "instances": instances }));
            }
            if let Some(port_name) = port {
                let report = instance::release_port_holders(&port_name, true).await;
                return print_json(&serde_json::to_value(report)?);
            }
            let report = if all {
                instance::kill_all_other_instances()
            } else {
                instance::cleanup_orphans_on_startup()
            };
            print_json(&serde_json::to_value(report)?)
        }
    }
}

struct BridgeOptions {
    session: String,
    profile: Option<String>,
    port: Option<String>,
    baudrate: Option<u32>,
    ipc_bind: Option<String>,
    mcp_bind: Option<String>,
    token: Option<String>,
    no_mcp: bool,
    no_log: bool,
    advertise_host: Option<String>,
}

impl Default for BridgeOptions {
    fn default() -> Self {
        Self {
            session: DEFAULT_SESSION.to_string(),
            profile: None,
            port: None,
            baudrate: None,
            ipc_bind: None,
            mcp_bind: None,
            token: None,
            no_mcp: false,
            no_log: false,
            advertise_host: None,
        }
    }
}

async fn run_bridge(opts: BridgeOptions) -> Result<()> {
    let mut config = Config::load()?;
    config.ensure_dirs()?;
    if config.service.auto_cleanup_orphans {
        let report = instance::cleanup_orphans_on_startup();
        if !report.terminated_pids.is_empty() {
            tracing::info!(pids = ?report.terminated_pids, "cleaned orphan zero-serial processes");
        }
    }

    let initial_connect = build_initial_profile(
        &config,
        opts.profile.as_deref(),
        opts.port.as_deref(),
        opts.baudrate,
    )?;

    if let Some(value) = opts.ipc_bind {
        config.service.ipc_bind = value;
    }
    if let Some(value) = opts.mcp_bind {
        config.service.mcp_bind = value;
    }
    if opts.no_mcp {
        config.service.mcp_enabled = false;
    }
    if opts.no_log {
        config.service.logging_enabled = false;
    }

    let token = opts
        .token
        .or_else(|| config.service.mcp_token.clone())
        .unwrap_or_else(|| Uuid::new_v4().simple().to_string());

    let daemon = Daemon::new(config.clone());
    let ipc_address = SocketAddr::from_str(&config.service.ipc_bind)
        .with_context(|| format!("invalid IPC address {}", config.service.ipc_bind))?;
    // Fall back to an ephemeral loopback port if a second terminal tab starts on the same PC.
    let ipc_server = match ipc::IpcServer::bind(daemon.clone(), ipc_address, token.clone()).await {
        Ok(server) => server,
        Err(_) => {
            let fallback = SocketAddr::from(([127, 0, 0, 1], 0));
            ipc::IpcServer::bind(daemon.clone(), fallback, token.clone()).await?
        }
    };

    let mcp_server = if config.service.mcp_enabled {
        let mcp_address = SocketAddr::from_str(&config.service.mcp_bind)
            .with_context(|| format!("invalid MCP address {}", config.service.mcp_bind))?;
        McpServer::bind(daemon.clone(), mcp_address, token.clone())
            .await
            .ok()
    } else {
        None
    };

    let ipc_host = advertise_host_for(opts.advertise_host.as_deref(), &ipc_server.endpoint().host);
    let mut runtime_ipc = ipc_server.endpoint().clone();
    runtime_ipc.host = ipc_host;
    let owns_session_file = mcp_server.is_some() || !config::runtime_path().exists();
    let mcp_endpoint = if let Some(server) = &mcp_server {
        let mcp_host = advertise_host_for(
            opts.advertise_host.as_deref(),
            &server.address.ip().to_string(),
        );
        format!(
            "http://{}/mcp",
            format_host_port(&mcp_host, server.address.port())
        )
    } else {
        format!("http://{}/mcp", config.service.mcp_bind)
    };
    let runtime = RuntimeInfo {
        pid: std::process::id(),
        ipc: runtime_ipc.clone(),
        mcp_endpoint,
        mcp_enabled: mcp_server.is_some(),
        started_at: chrono::Utc::now().to_rfc3339(),
        config_dir: config::config_dir(),
    };
    daemon.set_runtime_info(runtime.clone()).await;
    if owns_session_file {
        write_runtime(&runtime)?;
    }
    let _instance_guard =
        instance::InstanceGuard::register("bridge", &opts.session, runtime_ipc.clone()).ok();

    let bridge_res = terminal::run_bridge(daemon, runtime_ipc, opts.session, initial_connect).await;

    if let Some(server) = mcp_server {
        server.shutdown().await;
    }
    ipc_server.shutdown().await;
    if owns_session_file {
        let _ = std::fs::remove_file(config::runtime_path());
    }
    bridge_res
}

fn build_initial_profile(
    config: &Config,
    profile_name: Option<&str>,
    port: Option<&str>,
    baudrate: Option<u32>,
) -> Result<Option<SerialProfile>> {
    if let Some(name) = profile_name {
        let profile = config
            .profile(name)
            .ok_or_else(|| anyhow::anyhow!("profile not found: {name}"))?;
        return Ok(Some(profile));
    }
    if let Some(port) = port {
        let mut profile = config.serial.to_profile("cli", port.to_string());
        if let Some(rate) = baudrate {
            profile.baudrate = rate;
        }
        return Ok(Some(profile));
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
async fn serve(
    ipc_bind: Option<String>,
    mcp_bind: Option<String>,
    token: Option<String>,
    profile: Option<String>,
    port: Option<String>,
    baudrate: u32,
    no_log: bool,
    no_mcp: bool,
    advertise_host: Option<String>,
) -> Result<()> {
    let mut config = Config::load()?;
    config.ensure_dirs()?;
    if config.service.auto_cleanup_orphans {
        let report = instance::cleanup_orphans_on_startup();
        if !report.terminated_pids.is_empty() {
            tracing::info!(pids = ?report.terminated_pids, "cleaned orphan zero-serial processes");
        }
    }
    if let Some(value) = ipc_bind {
        config.service.ipc_bind = value;
    }
    if let Some(value) = mcp_bind {
        config.service.mcp_bind = value;
    }
    if no_log {
        config.service.logging_enabled = false;
    }
    if no_mcp {
        config.service.mcp_enabled = false;
    }
    let token = token
        .or_else(|| config.service.mcp_token.clone())
        .unwrap_or_else(|| Uuid::new_v4().simple().to_string());
    let daemon = Daemon::new(config.clone());

    if let Some(name) = profile {
        let profile = config
            .profile(&name)
            .ok_or_else(|| anyhow::anyhow!("profile not found: {name}"))?;
        daemon
            .connect(Some(DEFAULT_SESSION.to_string()), profile)
            .await?;
    } else if let Some(port) = port {
        let mut profile = config.serial.to_profile(DEFAULT_SESSION, port);
        profile.baudrate = baudrate;
        daemon
            .connect(Some(DEFAULT_SESSION.to_string()), profile)
            .await?;
    } else if config.serial.auto_connect {
        if let Some(name) = &config.serial.default_profile {
            if let Some(profile) = config.profile(name) {
                if let Err(err) = daemon
                    .connect(Some(DEFAULT_SESSION.to_string()), profile)
                    .await
                {
                    tracing::warn!(%err, "auto-connect default profile failed");
                }
            }
        }
    }

    let ipc_address = SocketAddr::from_str(&config.service.ipc_bind)
        .with_context(|| format!("invalid IPC address {}", config.service.ipc_bind))?;
    let ipc_server = ipc::IpcServer::bind(daemon.clone(), ipc_address, token.clone()).await?;
    let mcp_server = if config.service.mcp_enabled {
        let mcp_address = SocketAddr::from_str(&config.service.mcp_bind)
            .with_context(|| format!("invalid MCP address {}", config.service.mcp_bind))?;
        Some(McpServer::bind(daemon.clone(), mcp_address, token.clone()).await?)
    } else {
        None
    };

    let ipc_host = advertise_host_for(advertise_host.as_deref(), &ipc_server.endpoint().host);
    let mut runtime_ipc = ipc_server.endpoint().clone();
    runtime_ipc.host = ipc_host;
    let mcp_endpoint = if let Some(server) = &mcp_server {
        let mcp_host =
            advertise_host_for(advertise_host.as_deref(), &server.address.ip().to_string());
        format!(
            "http://{}/mcp",
            format_host_port(&mcp_host, server.address.port())
        )
    } else {
        format!("http://{}/mcp", config.service.mcp_bind)
    };
    let runtime = RuntimeInfo {
        pid: std::process::id(),
        ipc: runtime_ipc.clone(),
        mcp_endpoint,
        mcp_enabled: mcp_server.is_some(),
        started_at: chrono::Utc::now().to_rfc3339(),
        config_dir: config::config_dir(),
    };
    daemon.set_runtime_info(runtime.clone()).await;
    write_runtime(&runtime)?;
    let _instance_guard =
        instance::InstanceGuard::register("serve", DEFAULT_SESSION, runtime_ipc).ok();
    if let Some(sess) = daemon.list_sessions().await.into_iter().next() {
        instance::update_current_port(sess.port, None, sess.baudrate);
    }
    println!("zero-serial v{} service started", env!("CARGO_PKG_VERSION"));
    println!("IPC: {}", runtime.ipc.address());
    if runtime.mcp_enabled {
        println!("MCP: {}", runtime.mcp_endpoint);
    } else {
        println!("MCP: disabled");
    }
    println!("MCP token: {}", token);
    tokio::signal::ctrl_c().await?;
    if let Some(server) = mcp_server {
        server.shutdown().await;
    }
    ipc_server.shutdown().await;
    let _ = std::fs::remove_file(config::runtime_path());
    Ok(())
}

fn resolve_endpoint(address: Option<&str>, token: Option<String>) -> Result<IpcEndpoint> {
    let runtime_path = config::runtime_path();
    let runtime: Option<RuntimeInfo> = std::fs::read_to_string(&runtime_path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());

    let resolved_addr = match address {
        Some(addr) => {
            SocketAddr::from_str(addr).with_context(|| format!("invalid IPC address {addr}"))?
        }
        None => match &runtime {
            Some(rt) => SocketAddr::from_str(&rt.ipc.address())
                .with_context(|| format!("invalid runtime IPC address {}", rt.ipc.address()))?,
            None => SocketAddr::from_str("127.0.0.1:18900")?,
        },
    };

    let token = match token {
        Some(token) => token,
        None => {
            let rt = runtime.ok_or_else(|| {
                anyhow::anyhow!(
                    "read runtime info {}; pass --token if needed",
                    runtime_path.display()
                )
            })?;
            if rt.ipc.port != resolved_addr.port() {
                bail!(
                    "runtime IPC port {} does not match requested {}",
                    rt.ipc.port,
                    resolved_addr.port()
                );
            }
            rt.ipc.token
        }
    };
    Ok(IpcEndpoint {
        host: resolved_addr.ip().to_string(),
        port: resolved_addr.port(),
        token,
    })
}

fn advertise_host_for(explicit: Option<&str>, bound_host: &str) -> String {
    if let Some(host) = explicit {
        return host.to_string();
    }
    if bound_host == "0.0.0.0" {
        "127.0.0.1".to_string()
    } else if bound_host == "::" {
        "::1".to_string()
    } else {
        bound_host.to_string()
    }
}

fn write_runtime(runtime: &RuntimeInfo) -> Result<()> {
    let path = config::runtime_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(runtime)?)?;
    Ok(())
}

fn print_json(value: &Value) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}
