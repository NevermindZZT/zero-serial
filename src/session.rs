use crate::logging::{self, Direction, LogHandle, LogOptions};
use crate::model::{FlowControlConfig, ParityConfig, ReadResult, SerialProfile, SessionStatus};
use crate::rx_store::RxStore;
use anyhow::{bail, Context, Result};
use bytes::Bytes;
use chrono::Utc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio_serial::{DataBits, FlowControl, Parity, SerialPortBuilderExt, StopBits};

struct TxRequest {
    data: Bytes,
    ack: oneshot::Sender<std::result::Result<usize, String>>,
}

pub struct Session {
    id: String,
    profile: SerialProfile,
    rx: Mutex<RxStore>,
    events: broadcast::Sender<Bytes>,
    tx: mpsc::Sender<TxRequest>,
    batch_tx_lock: tokio::sync::Mutex<()>,
    stop: watch::Sender<bool>,
    manual_stop: AtomicBool,
    closed_rx: tokio::sync::Mutex<mpsc::Receiver<()>>,
    state: RwLock<String>,
    last_error: RwLock<Option<String>>,
    rx_total: AtomicU64,
    tx_total: AtomicU64,
    log: Option<LogHandle>,
    started_at: String,
}

impl Session {
    pub async fn open(
        id: String,
        profile: SerialProfile,
        rx_capacity: usize,
        tx_queue: usize,
        log_dir: Option<&std::path::Path>,
        log_options: LogOptions,
    ) -> Result<Arc<Self>> {
        validate_profile(&profile)?;
        let mut builder = tokio_serial::new(profile.port.clone(), profile.baudrate);
        builder = builder
            .data_bits(to_data_bits(profile.bytesize)?)
            .parity(to_parity(&profile.parity))
            .stop_bits(to_stop_bits(profile.stopbits)?)
            .flow_control(to_flow_control(&profile.flowcontrol));
        let stream = builder
            .open_native_async()
            .map_err(|err| classify_serial_open_error(&profile.port, err))?;
        let (reader, writer) = tokio::io::split(stream);
        let (tx, tx_receiver) = mpsc::channel(tx_queue.max(1));
        let (stop, stop_receiver) = watch::channel(false);
        let (closed_tx, closed_rx) = mpsc::channel(1);
        let (events, _) = broadcast::channel(256);
        let log = logging::spawn(log_dir, &id, log_options)?;
        let session = Arc::new(Self {
            id,
            profile,
            rx: Mutex::new(RxStore::new(rx_capacity.max(1))),
            events,
            tx,
            batch_tx_lock: tokio::sync::Mutex::new(()),
            stop,
            manual_stop: AtomicBool::new(false),
            closed_rx: tokio::sync::Mutex::new(closed_rx),
            state: RwLock::new("connected".to_string()),
            last_error: RwLock::new(None),
            rx_total: AtomicU64::new(0),
            tx_total: AtomicU64::new(0),
            log,
            started_at: Utc::now().to_rfc3339(),
        });

        spawn_reader(
            session.clone(),
            reader,
            stop_receiver.clone(),
            closed_tx.clone(),
        );
        spawn_writer(
            session.clone(),
            writer,
            tx_receiver,
            stop_receiver,
            closed_tx,
        );
        Ok(session)
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn profile(&self) -> &SerialProfile {
        &self.profile
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Bytes> {
        self.events.subscribe()
    }

    pub fn subscribe_stop(&self) -> watch::Receiver<bool> {
        self.stop.subscribe()
    }

    pub fn current_cursor(&self) -> u64 {
        self.rx
            .lock()
            .expect("RX store mutex poisoned")
            .stats()
            .total
    }

    pub fn read(&self, cursor: u64, max_bytes: usize) -> ReadResult {
        let slice = self
            .rx
            .lock()
            .expect("RX store mutex poisoned")
            .read(cursor, max_bytes);
        ReadResult {
            cursor: slice.cursor,
            available_cursor: slice.available_cursor,
            available_from: slice.available_from,
            bytes: slice.data.len(),
            text: String::from_utf8_lossy(&slice.data).into_owned(),
            hex: hex::encode(&slice.data),
            gap: slice.gap,
            truncated: slice.truncated,
        }
    }

    pub async fn send(&self, data: Bytes) -> Result<usize> {
        if self.state() != "connected" {
            bail!("session {} is not connected", self.id);
        }
        let (ack_sender, ack_receiver) = oneshot::channel();
        self.tx
            .send(TxRequest {
                data,
                ack: ack_sender,
            })
            .await
            .context("serial TX queue is closed")?;
        match ack_receiver.await {
            Ok(Ok(sent)) => Ok(sent),
            Ok(Err(error)) => bail!("serial TX failed: {error}"),
            Err(_) => bail!("serial TX task stopped before acknowledgement"),
        }
    }

    pub async fn send_frames(
        &self,
        frames: Vec<Vec<u8>>,
        line_delay: std::time::Duration,
    ) -> Result<usize> {
        if frames.is_empty() {
            return Ok(0);
        }
        let _guard = self.batch_tx_lock.lock().await;
        let mut stop_rx = self.subscribe_stop();
        let mut total = 0usize;
        let last_idx = frames.len() - 1;
        for (idx, frame) in frames.into_iter().enumerate() {
            if *stop_rx.borrow() || self.state() != "connected" {
                bail!("session {} is not connected", self.id);
            }
            if !frame.is_empty() {
                total += self.send(Bytes::from(frame)).await?;
            }
            if idx < last_idx && !line_delay.is_zero() {
                tokio::select! {
                    _ = tokio::time::sleep(line_delay) => {}
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            bail!("session {} disconnected during delayed send", self.id);
                        }
                    }
                }
            }
        }
        Ok(total)
    }

    pub fn stop(&self) {
        self.manual_stop.store(true, Ordering::Release);
        let _ = self.stop.send(true);
        self.set_state("disconnected");
    }

    pub fn was_manual_stop(&self) -> bool {
        self.manual_stop.load(Ordering::Acquire)
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error.read().ok().and_then(|guard| guard.clone())
    }

    pub fn record_error_if_empty(&self, reason: &str) {
        if let Ok(mut guard) = self.last_error.write() {
            if guard.is_none() {
                *guard = Some(reason.to_string());
            }
        }
    }

    pub async fn stop_and_wait(&self, timeout_dur: std::time::Duration) {
        self.stop();
        let _ = tokio::time::timeout(timeout_dur, async {
            let mut rx = self.closed_rx.lock().await;
            let _ = rx.recv().await;
        })
        .await;
        let _ = self.flush_log().await;
    }

    pub fn state(&self) -> String {
        self.state
            .read()
            .expect("session state lock poisoned")
            .clone()
    }

    pub fn status(&self) -> SessionStatus {
        let stats = self.rx.lock().expect("RX store mutex poisoned").stats();
        SessionStatus {
            session: self.id.clone(),
            state: self.state(),
            port: Some(self.profile.port.clone()),
            baudrate: Some(self.profile.baudrate),
            rx_total: self.rx_total.load(Ordering::Relaxed),
            tx_total: self.tx_total.load(Ordering::Relaxed),
            rx_available_from: stats.available_from,
            rx_dropped: stats.available_from,
            log_dropped: self.log.as_ref().map(LogHandle::dropped).unwrap_or(0),
            started_at: self.started_at.clone(),
        }
    }

    pub fn log_path(&self) -> Option<String> {
        self.log
            .as_ref()
            .map(|log| log.path().display().to_string())
    }

    pub async fn flush_log(&self) -> Result<()> {
        if let Some(log) = &self.log {
            log.flush().await?;
        }
        Ok(())
    }

    fn publish_rx(&self, data: Bytes) {
        {
            let mut rx = self.rx.lock().expect("RX store mutex poisoned");
            rx.append(data.clone());
        }
        self.rx_total
            .fetch_add(data.len() as u64, Ordering::Relaxed);
        let _ = self.events.send(data.clone());
        if let Some(log) = &self.log {
            log.record(Direction::Rx, data);
        }
    }

    #[cfg(test)]
    pub(crate) fn test_dummy(id: impl Into<String>, profile: SerialProfile) -> Arc<Self> {
        let (tx, _rx) = mpsc::channel(8);
        let (stop, _stop_rx) = watch::channel(false);
        let (_closed_tx, closed_rx) = mpsc::channel(1);
        let (events, _) = broadcast::channel(16);
        Arc::new(Self {
            id: id.into(),
            profile,
            rx: Mutex::new(RxStore::new(1024)),
            events,
            tx,
            batch_tx_lock: tokio::sync::Mutex::new(()),
            stop,
            manual_stop: AtomicBool::new(false),
            closed_rx: tokio::sync::Mutex::new(closed_rx),
            state: RwLock::new("connected".to_string()),
            last_error: RwLock::new(None),
            rx_total: AtomicU64::new(0),
            tx_total: AtomicU64::new(0),
            log: None,
            started_at: Utc::now().to_rfc3339(),
        })
    }

    #[cfg(test)]
    pub(crate) fn simulate_unexpected_drop(&self, reason: &str) {
        self.set_state("error");
        self.record_error_if_empty(reason);
        let _ = self.stop.send(true);
    }

    fn set_state(&self, state: &str) {
        if let Ok(mut current) = self.state.write() {
            *current = state.to_string();
        }
    }
}

fn spawn_reader(
    session: Arc<Session>,
    mut reader: tokio::io::ReadHalf<tokio_serial::SerialStream>,
    mut stop_receiver: watch::Receiver<bool>,
    closed_tx: mpsc::Sender<()>,
) {
    tokio::spawn(async move {
        let _closed = closed_tx;
        let mut buffer = vec![0u8; 32 * 1024];
        loop {
            let read = tokio::select! {
                changed = stop_receiver.changed() => {
                    if changed.is_err() || *stop_receiver.borrow() { break; }
                    continue;
                }
                result = reader.read(&mut buffer) => result,
            };
            match read {
                Ok(0) => {
                    if !session.was_manual_stop() {
                        session.set_state("disconnected");
                        session.record_error_if_empty("serial port closed unexpectedly (EOF)");
                    }
                    break;
                }
                Ok(length) => {
                    session.publish_rx(Bytes::copy_from_slice(&buffer[..length]));
                }
                Err(error) => {
                    if !session.was_manual_stop() {
                        tracing::error!(session = %session.id, %error, "serial RX failed");
                        session.set_state("error");
                        session.record_error_if_empty(&format!("serial RX error: {error}"));
                    }
                    break;
                }
            }
        }
        let _ = session.stop.send(true);
    });
}

fn spawn_writer(
    session: Arc<Session>,
    mut writer: tokio::io::WriteHalf<tokio_serial::SerialStream>,
    mut receiver: mpsc::Receiver<TxRequest>,
    mut stop_receiver: watch::Receiver<bool>,
    closed_tx: mpsc::Sender<()>,
) {
    tokio::spawn(async move {
        let _closed = closed_tx;
        loop {
            let message = tokio::select! {
                changed = stop_receiver.changed() => {
                    if changed.is_err() || *stop_receiver.borrow() { break; }
                    continue;
                }
                message = receiver.recv() => message,
            };
            let Some(request) = message else { break };
            let length = request.data.len();
            if let Err(error) = writer.write_all(&request.data).await {
                let message = error.to_string();
                let _ = request.ack.send(Err(message.clone()));
                if !session.was_manual_stop() {
                    tracing::error!(session = %session.id, error = %message, "serial TX failed");
                    session.set_state("error");
                    session.record_error_if_empty(&format!("serial TX error: {message}"));
                }
                let _ = session.stop.send(true);
                break;
            }
            session.tx_total.fetch_add(length as u64, Ordering::Relaxed);
            if let Some(log) = &session.log {
                log.record(Direction::Tx, request.data);
            }
            let _ = request.ack.send(Ok(length));
        }
    });
}

fn classify_serial_open_error(port: &str, err: tokio_serial::Error) -> anyhow::Error {
    if let Some(diag) = crate::win32::diagnose_port_open_failure(port) {
        return match diag {
            crate::win32::PortOpenDiagnosis::BusyOrAccessDenied(code) => anyhow::anyhow!(
                "open serial port {port} failed: serial port is busy / access denied (held by another process, os error {code}) ({err})"
            ),
            crate::win32::PortOpenDiagnosis::NotFound(code) => anyhow::anyhow!(
                "open serial port {port} failed: serial port not found or disconnected (stale or non-existent device, os error {code}) ({err})"
            ),
            crate::win32::PortOpenDiagnosis::Other(code) => anyhow::anyhow!(
                "open serial port {port} failed (os error {code}): {err}"
            ),
        };
    }

    let desc_lower = err.description.to_ascii_lowercase();
    let is_busy = desc_lower.contains("denied")
        || desc_lower.contains("in use")
        || err.description.contains("拒绝访问")
        || err.description.contains("正在使用")
        || matches!(
            err.kind(),
            tokio_serial::ErrorKind::Io(std::io::ErrorKind::PermissionDenied)
        );
    if is_busy {
        return anyhow::anyhow!(
            "open serial port {port} failed: serial port is busy / access denied (held by another process) ({err})"
        );
    }

    let is_not_found = desc_lower.contains("cannot find")
        || desc_lower.contains("not found")
        || err.description.contains("找不到")
        || matches!(
            err.kind(),
            tokio_serial::ErrorKind::NoDevice
                | tokio_serial::ErrorKind::Io(std::io::ErrorKind::NotFound)
        );
    if is_not_found {
        return anyhow::anyhow!(
            "open serial port {port} failed: serial port not found or disconnected (stale or non-existent device) ({err})"
        );
    }

    match err.kind() {
        tokio_serial::ErrorKind::InvalidInput
        | tokio_serial::ErrorKind::Io(std::io::ErrorKind::InvalidInput) => anyhow::anyhow!(
            "open serial port {port} failed: invalid serial port name or line configuration ({err})"
        ),
        _ => anyhow::anyhow!("open serial port {port} failed: {err}"),
    }
}

fn validate_profile(profile: &SerialProfile) -> Result<()> {
    if profile.port.trim().is_empty() {
        bail!("serial port is empty");
    }
    if profile.baudrate == 0 {
        bail!("baudrate must be positive");
    }
    let encoding = profile.encoding.to_ascii_lowercase();
    if encoding != "utf-8" && encoding != "utf8" {
        bail!("only UTF-8 text metadata is supported; use hex/raw bytes for other encodings");
    }
    if !matches!(profile.bytesize, 5..=8) {
        bail!("bytesize must be between 5 and 8");
    }
    let stopbits = profile.stopbits;
    let valid_stopbits =
        (stopbits - 1.0).abs() < f32::EPSILON || (stopbits - 2.0).abs() < f32::EPSILON;
    if !valid_stopbits {
        bail!("stopbits must be 1 or 2");
    }
    Ok(())
}

fn to_data_bits(value: u8) -> Result<DataBits> {
    Ok(match value {
        5 => DataBits::Five,
        6 => DataBits::Six,
        7 => DataBits::Seven,
        8 => DataBits::Eight,
        _ => bail!("unsupported data bits: {value}"),
    })
}

fn to_parity(value: &ParityConfig) -> Parity {
    match value {
        ParityConfig::None => Parity::None,
        ParityConfig::Even => Parity::Even,
        ParityConfig::Odd => Parity::Odd,
    }
}

fn to_stop_bits(value: f32) -> Result<StopBits> {
    if (value - 1.0).abs() < f32::EPSILON {
        Ok(StopBits::One)
    } else if (value - 2.0).abs() < f32::EPSILON {
        Ok(StopBits::Two)
    } else {
        bail!("unsupported stop bits: {value}; tokio-serial supports only 1 or 2");
    }
}

fn to_flow_control(value: &FlowControlConfig) -> FlowControl {
    match value {
        FlowControlConfig::None => FlowControl::None,
        FlowControlConfig::Software => FlowControl::Software,
        FlowControlConfig::Hardware => FlowControl::Hardware,
    }
}
