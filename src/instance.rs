use crate::config;
use crate::ipc;
use crate::model::{IpcEndpoint, RuntimeInfo};
use crate::win32;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use tokio::time::{timeout, Duration};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceRecord {
    pub pid: u32,
    #[serde(default)]
    pub parent_pid: u32,
    pub mode: String,
    pub session: String,
    pub ipc: IpcEndpoint,
    #[serde(default)]
    pub port: Option<String>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub baudrate: Option<u32>,
    pub started_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceInfo {
    pub pid: u32,
    pub parent_pid: u32,
    pub parent_alive: bool,
    pub is_self: bool,
    pub mode: String,
    pub session: String,
    pub port: Option<String>,
    pub profile: Option<String>,
    pub baudrate: Option<u32>,
    pub orphan: bool,
    pub registered: bool,
    pub ipc: Option<IpcEndpoint>,
    pub started_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CleanupReport {
    pub stale_files_removed: usize,
    pub terminated_pids: Vec<u32>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReleaseReport {
    pub port: String,
    pub disconnected_pids: Vec<u32>,
    pub terminated_pids: Vec<u32>,
    pub errors: Vec<String>,
}

impl ReleaseReport {
    pub fn total_released(&self) -> usize {
        self.disconnected_pids.len() + self.terminated_pids.len()
    }
}

pub struct InstanceGuard {
    pid: u32,
}

impl InstanceGuard {
    pub fn register(mode: &str, session: &str, ipc: IpcEndpoint) -> Result<Self> {
        let dir = instances_dir();
        fs::create_dir_all(&dir)
            .with_context(|| format!("create instances dir {}", dir.display()))?;
        let pid = std::process::id();
        let record = InstanceRecord {
            pid,
            parent_pid: win32::current_parent_pid(),
            mode: mode.to_string(),
            session: session.to_string(),
            ipc,
            port: None,
            profile: None,
            baudrate: None,
            started_at: Utc::now().to_rfc3339(),
        };
        write_record(&instance_file_path(&dir, pid), &record)?;
        Ok(Self { pid })
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(instance_file_path(&instances_dir(), self.pid));
    }
}

pub fn instances_dir() -> PathBuf {
    config::config_dir().join("instances")
}

fn instance_file_path(dir: &Path, pid: u32) -> PathBuf {
    dir.join(format!("{pid}.json"))
}

fn write_record(path: &Path, record: &InstanceRecord) -> Result<()> {
    let json = serde_json::to_string_pretty(record)?;
    fs::write(path, json).with_context(|| format!("write instance record {}", path.display()))?;
    Ok(())
}

pub fn update_current_port(port: Option<String>, profile: Option<String>, baudrate: Option<u32>) {
    let dir = instances_dir();
    let path = instance_file_path(&dir, std::process::id());
    let Ok(raw) = fs::read_to_string(&path) else {
        return;
    };
    let Ok(mut record) = serde_json::from_str::<InstanceRecord>(&raw) else {
        return;
    };
    record.port = port;
    record.profile = profile;
    record.baudrate = baudrate;
    let _ = write_record(&path, &record);
}

fn read_and_prune_records(dir: &Path) -> (Vec<InstanceRecord>, usize) {
    let mut records = Vec::new();
    let mut removed = 0usize;
    let Ok(entries) = fs::read_dir(dir) else {
        return (records, removed);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            let _ = fs::remove_file(&path);
            removed += 1;
            continue;
        };
        let Ok(rec) = serde_json::from_str::<InstanceRecord>(&raw) else {
            let _ = fs::remove_file(&path);
            removed += 1;
            continue;
        };
        let alive = rec.pid == std::process::id() || win32::is_zero_serial_pid(rec.pid);
        if alive {
            records.push(rec);
        } else {
            let _ = fs::remove_file(&path);
            removed += 1;
        }
    }
    (records, removed)
}

pub fn list_active_instances() -> Vec<InstanceInfo> {
    let me = std::process::id();
    let dir = instances_dir();
    let (records, _) = read_and_prune_records(&dir);
    let mut by_pid: HashMap<u32, InstanceRecord> =
        records.into_iter().map(|r| (r.pid, r)).collect();

    let os_procs = win32::discover_zero_serial_processes();
    let runtime_fallback = fs::read_to_string(config::runtime_path())
        .ok()
        .and_then(|s| serde_json::from_str::<RuntimeInfo>(&s).ok());
    let mut out = Vec::new();

    for proc_info in os_procs {
        if let Some(rec) = by_pid.remove(&proc_info.pid) {
            let parent_pid = if rec.parent_pid != 0 {
                rec.parent_pid
            } else {
                proc_info.parent_pid
            };
            let parent_alive = parent_pid == 0 || win32::is_pid_alive(parent_pid);
            let age_ok = DateTime::parse_from_rfc3339(&rec.started_at)
                .map(|dt| (Utc::now() - dt.with_timezone(&Utc)) >= chrono::Duration::seconds(3))
                .unwrap_or(true);
            let ipc_dead = rec.pid != me && age_ok && !probe_ipc_sync(&rec.ipc);
            let orphan = rec.pid != me && ((rec.mode != "serve" && !parent_alive) || ipc_dead);
            out.push(InstanceInfo {
                pid: rec.pid,
                parent_pid,
                parent_alive,
                is_self: rec.pid == me,
                mode: rec.mode,
                session: rec.session,
                port: rec.port,
                profile: rec.profile,
                baudrate: rec.baudrate,
                orphan,
                registered: true,
                ipc: Some(rec.ipc),
                started_at: rec.started_at,
            });
        } else {
            let parent_alive =
                proc_info.parent_pid == 0 || win32::is_pid_alive(proc_info.parent_pid);
            let rt_match = runtime_fallback
                .as_ref()
                .filter(|rt| rt.pid == proc_info.pid);
            let ipc_dead =
                proc_info.pid != me && rt_match.is_some_and(|rt| !probe_ipc_sync(&rt.ipc));
            out.push(InstanceInfo {
                pid: proc_info.pid,
                parent_pid: proc_info.parent_pid,
                parent_alive,
                is_self: proc_info.pid == me,
                mode: if rt_match.is_some() {
                    "legacy".to_string()
                } else {
                    "unregistered".to_string()
                },
                session: String::new(),
                port: None,
                profile: None,
                baudrate: None,
                orphan: proc_info.pid != me && (!parent_alive || ipc_dead),
                registered: false,
                ipc: rt_match.map(|rt| rt.ipc.clone()),
                started_at: rt_match.map(|rt| rt.started_at.clone()).unwrap_or_default(),
            });
        }
    }

    for (_, rec) in by_pid {
        let parent_alive = rec.parent_pid == 0 || win32::is_pid_alive(rec.parent_pid);
        let orphan = rec.pid != me && rec.mode != "serve" && !parent_alive;
        out.push(InstanceInfo {
            pid: rec.pid,
            parent_pid: rec.parent_pid,
            parent_alive,
            is_self: rec.pid == me,
            mode: rec.mode,
            session: rec.session,
            port: rec.port,
            profile: rec.profile,
            baudrate: rec.baudrate,
            orphan,
            registered: true,
            ipc: Some(rec.ipc),
            started_at: rec.started_at,
        });
    }

    out.sort_by_key(|item| (!item.is_self, item.pid));
    out
}

fn probe_ipc_sync(endpoint: &IpcEndpoint) -> bool {
    let Ok(addr) = endpoint.address().parse() else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(350))
    else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(450)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_millis(350)));
    let mut hello = ipc::request_with_defaults("hello");
    hello.token = Some(endpoint.token.clone());
    let Ok(payload) = serde_json::to_vec(&hello) else {
        return false;
    };
    let len_bytes = (payload.len() as u32).to_be_bytes();
    if stream.write_all(&len_bytes).is_err() || stream.write_all(&payload).is_err() {
        return false;
    }
    let mut hdr = [0u8; 4];
    if stream.read_exact(&mut hdr).is_err() {
        return false;
    }
    let frame_len = u32::from_be_bytes(hdr) as usize;
    if frame_len == 0 || frame_len > 1024 * 1024 {
        return false;
    }
    let mut buf = vec![0u8; frame_len];
    stream.read_exact(&mut buf).is_ok()
}

pub fn cleanup_orphans_on_startup() -> CleanupReport {
    let dir = instances_dir();
    let (_, stale_files_removed) = read_and_prune_records(&dir);
    let mut report = CleanupReport {
        stale_files_removed,
        ..Default::default()
    };

    for inst in list_active_instances() {
        if inst.is_self || !inst.orphan {
            continue;
        }
        match win32::terminate_zero_serial_pid(inst.pid) {
            Ok(()) => {
                let _ = fs::remove_file(instance_file_path(&dir, inst.pid));
                report.terminated_pids.push(inst.pid);
            }
            Err(err) => {
                report.errors.push(format!("PID {}: {err}", inst.pid));
            }
        }
    }

    report
}

pub async fn release_port_holders(port: &str, terminate_if_needed: bool) -> ReleaseReport {
    release_port_holders_with_policy(port, terminate_if_needed, true).await
}

pub async fn release_port_holders_with_policy(
    port: &str,
    terminate_if_needed: bool,
    release_live_peers: bool,
) -> ReleaseReport {
    let target = port.trim();
    let mut report = ReleaseReport {
        port: target.to_string(),
        ..Default::default()
    };
    if target.is_empty() {
        return report;
    }

    let dir = instances_dir();
    let instances = list_active_instances();
    for inst in instances {
        if inst.is_self {
            continue;
        }
        let matches_port = inst
            .port
            .as_deref()
            .is_some_and(|p| p.eq_ignore_ascii_case(target));
        if matches_port && !inst.orphan && !release_live_peers {
            continue;
        }
        if !matches_port && !(inst.orphan && terminate_if_needed) {
            continue;
        }

        let mut released_via_ipc = false;
        if matches_port {
            if let Some(endpoint) = &inst.ipc {
                let mut req = ipc::request_with_defaults("disconnect");
                req.session = Some(inst.session.clone());
                if timeout(Duration::from_millis(800), ipc::request(endpoint, req))
                    .await
                    .is_ok_and(|res| res.is_ok())
                {
                    released_via_ipc = true;
                    report.disconnected_pids.push(inst.pid);
                }
            }
        }

        if !released_via_ipc && (terminate_if_needed || inst.orphan) {
            match win32::terminate_zero_serial_pid(inst.pid) {
                Ok(()) => {
                    let _ = fs::remove_file(instance_file_path(&dir, inst.pid));
                    report.terminated_pids.push(inst.pid);
                }
                Err(err) => {
                    report.errors.push(format!("PID {}: {err}", inst.pid));
                }
            }
        }
    }

    if report.total_released() > 0 {
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    report
}

pub fn kill_instance_pid(pid: u32) -> Result<()> {
    if pid == std::process::id() {
        bail!("cannot kill current active instance");
    }
    win32::terminate_zero_serial_pid(pid)?;
    let _ = fs::remove_file(instance_file_path(&instances_dir(), pid));
    Ok(())
}

pub fn kill_all_other_instances() -> CleanupReport {
    let dir = instances_dir();
    let (_, stale_files_removed) = read_and_prune_records(&dir);
    let mut report = CleanupReport {
        stale_files_removed,
        ..Default::default()
    };

    for inst in list_active_instances() {
        if inst.is_self {
            continue;
        }
        match win32::terminate_zero_serial_pid(inst.pid) {
            Ok(()) => {
                let _ = fs::remove_file(instance_file_path(&dir, inst.pid));
                report.terminated_pids.push(inst.pid);
            }
            Err(err) => {
                report.errors.push(format!("PID {}: {err}", inst.pid));
            }
        }
    }

    report
}

#[cfg(test)]
mod tests {
    use super::{instance_file_path, read_and_prune_records, write_record, InstanceRecord};
    use crate::model::IpcEndpoint;

    #[test]
    fn prunes_stale_instance_records_and_keeps_self() {
        let dir = tempfile::tempdir().unwrap();
        let me = std::process::id();
        let self_rec = InstanceRecord {
            pid: me,
            parent_pid: 0,
            mode: "bridge".to_string(),
            session: "local".to_string(),
            ipc: IpcEndpoint {
                host: "127.0.0.1".to_string(),
                port: 18900,
                token: "tok".to_string(),
            },
            port: Some("COM5".to_string()),
            profile: Some("linux-uart".to_string()),
            baudrate: Some(921600),
            started_at: "2026-12-10T00:00:00Z".to_string(),
        };
        let stale_rec = InstanceRecord {
            pid: 999_999_991,
            ..self_rec.clone()
        };

        let self_path = instance_file_path(dir.path(), me);
        let stale_path = instance_file_path(dir.path(), 999_999_991);
        write_record(&self_path, &self_rec).unwrap();
        write_record(&stale_path, &stale_rec).unwrap();

        let (kept, removed) = read_and_prune_records(dir.path());
        assert_eq!(removed, 1);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].pid, me);
        assert!(self_path.exists());
        assert!(!stale_path.exists());
    }
}
