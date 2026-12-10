use anyhow::{bail, Context, Result};
use base64::Engine;
use bytes::Bytes;
use chrono::Utc;
use serde::Serialize;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::fs::{File, OpenOptions};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{self, Duration};
use uuid::Uuid;

#[derive(Debug, Clone, Copy)]
pub enum Direction {
    Rx = 1,
    Tx = 2,
}

struct LogRecord {
    direction: Direction,
    data: Bytes,
}

enum LogMessage {
    Data(LogRecord),
    Flush(oneshot::Sender<std::result::Result<(), String>>),
}

#[derive(Clone)]
pub struct LogHandle {
    sender: mpsc::Sender<LogMessage>,
    dropped: Arc<AtomicU64>,
    path: PathBuf,
}

impl LogHandle {
    pub fn record(&self, direction: Direction, data: Bytes) {
        let record = LogRecord { direction, data };
        if self.sender.try_send(LogMessage::Data(record)).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub async fn flush(&self) -> Result<()> {
        let (sender, receiver) = oneshot::channel();
        self.sender
            .send(LogMessage::Flush(sender))
            .await
            .context("log writer queue is closed")?;
        match receiver.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => bail!("log flush failed: {error}"),
            Err(_) => bail!("log writer stopped before flush acknowledgement"),
        }
    }
}

pub fn spawn(log_dir: Option<&Path>, session_id: &str) -> Result<Option<LogHandle>> {
    let Some(log_dir) = log_dir else {
        return Ok(None);
    };
    std::fs::create_dir_all(log_dir)
        .with_context(|| format!("create log directory {}", log_dir.display()))?;
    let slug: String = session_id
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    let slug = if slug.is_empty() {
        "session".to_string()
    } else {
        slug
    };
    let filename = format!(
        "session_{}_{}_{}.zstlog",
        slug,
        Utc::now().format("%Y%m%d_%H%M%S"),
        Uuid::new_v4().simple()
    );
    let path = log_dir.join(filename);
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("create log file {}", path.display()))?;
    let (sender, receiver) = mpsc::channel(4096);
    let dropped = Arc::new(AtomicU64::new(0));
    let dropped_for_task = dropped.clone();
    let task_path = path.clone();
    tokio::spawn(async move {
        if let Err(error) = writer_task(task_path, receiver).await {
            tracing::error!(%error, "serial log writer stopped");
            dropped_for_task.fetch_add(1, Ordering::Relaxed);
        }
    });
    Ok(Some(LogHandle {
        sender,
        dropped,
        path,
    }))
}

async fn writer_task(path: PathBuf, mut receiver: mpsc::Receiver<LogMessage>) -> Result<()> {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .await
        .with_context(|| format!("open log {}", path.display()))?;
    let mut pending = 0usize;
    let mut ticker = time::interval(Duration::from_millis(500));

    loop {
        tokio::select! {
            message = receiver.recv() => {
                let Some(message) = message else { break };
                match message {
                    LogMessage::Data(message) => {
                        let timestamp = Utc::now().timestamp_micros();
                        file.write_all(&timestamp.to_le_bytes()).await?;
                        file.write_all(&[message.direction as u8]).await?;
                        file.write_all(&(message.data.len() as u32).to_le_bytes()).await?;
                        file.write_all(&message.data).await?;
                        pending += 1;
                        if pending >= 200 {
                            file.flush().await?;
                            pending = 0;
                        }
                    }
                    LogMessage::Flush(sender) => {
                        let result = file.flush().await.map_err(|error| error.to_string());
                        if result.is_ok() {
                            pending = 0;
                        }
                        let _ = sender.send(result);
                    }
                }
            }
            _ = ticker.tick() => {
                if pending > 0 {
                    file.flush().await?;
                    pending = 0;
                }
            }
        }
    }
    file.flush().await?;
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    pub timestamp_micros: i64,
    pub direction: String,
    pub bytes: usize,
    pub text: String,
    pub hex: String,
    pub data_b64: String,
}

pub async fn read_tail(path: &Path, limit: usize) -> Result<Vec<LogEntry>> {
    let metadata = tokio::fs::metadata(path).await?;
    let start = metadata.len().saturating_sub(8 * 1024 * 1024);
    let mut file = File::open(path).await?;
    file.seek(std::io::SeekFrom::Start(start)).await?;
    let mut input = Vec::new();
    file.read_to_end(&mut input).await?;
    let mut entries = VecDeque::new();
    let wanted = limit.clamp(1, 1000);
    let mut offset = 0usize;
    while offset + 13 <= input.len() {
        let timestamp = i64::from_le_bytes(input[offset..offset + 8].try_into()?);
        let direction = input[offset + 8];
        let length = u32::from_le_bytes(input[offset + 9..offset + 13].try_into()?) as usize;
        let data_start = offset + 13;
        let data_end = data_start.saturating_add(length);
        if !matches!(direction, 1 | 2) || data_end > input.len() {
            offset += 1;
            continue;
        }
        let data = &input[data_start..data_end];
        entries.push_back(LogEntry {
            timestamp_micros: timestamp,
            direction: if direction == 1 {
                "rx".to_string()
            } else {
                "tx".to_string()
            },
            bytes: data.len(),
            text: String::from_utf8_lossy(data).into_owned(),
            hex: hex::encode(data),
            data_b64: base64::engine::general_purpose::STANDARD.encode(data),
        });
        while entries.len() > wanted {
            entries.pop_front();
        }
        offset = data_end;
    }
    Ok(entries.into_iter().collect())
}
