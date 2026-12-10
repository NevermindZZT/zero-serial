use crate::model::LogFormat;
use anyhow::{bail, Context, Result};
use base64::Engine;
use bytes::Bytes;
use chrono::{DateTime, Local, Utc};
use serde::Serialize;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::fs::{File, OpenOptions};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{self, Duration, Instant};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Rx = 1,
    Tx = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogOptions {
    pub format: LogFormat,
    pub timestamp: bool,
}

impl Default for LogOptions {
    fn default() -> Self {
        Self {
            format: LogFormat::Binary,
            timestamp: true,
        }
    }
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
    binary_path: Option<PathBuf>,
    text_path: Option<PathBuf>,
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

    pub fn binary_path(&self) -> Option<&Path> {
        self.binary_path.as_deref()
    }

    pub fn text_path(&self) -> Option<&Path> {
        self.text_path.as_deref()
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

pub fn spawn(
    log_dir: Option<&Path>,
    session_id: &str,
    options: LogOptions,
) -> Result<Option<LogHandle>> {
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
    let stem = format!(
        "session_{}_{}_{}",
        slug,
        Local::now().format("%Y%m%d_%H%M%S"),
        &Uuid::new_v4().simple().to_string()[..12]
    );

    let binary_path = options
        .format
        .includes_binary()
        .then(|| log_dir.join(format!("{stem}.zstlog")));
    let text_path = options
        .format
        .includes_text()
        .then(|| log_dir.join(format!("{stem}.log")));

    if let Some(path) = &binary_path {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .with_context(|| format!("create binary log file {}", path.display()))?;
    }
    if let Some(path) = &text_path {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .with_context(|| format!("create text log file {}", path.display()))?;
    }

    let primary_path = text_path
        .clone()
        .or_else(|| binary_path.clone())
        .context("at least one log format path is required")?;

    let (sender, receiver) = mpsc::channel(4096);
    let dropped = Arc::new(AtomicU64::new(0));
    let dropped_for_task = dropped.clone();
    let task_binary_path = binary_path.clone();
    let task_text_path = text_path.clone();
    tokio::spawn(async move {
        if let Err(error) = writer_task(
            task_binary_path,
            task_text_path,
            options.timestamp,
            receiver,
        )
        .await
        {
            tracing::error!(%error, "serial log writer stopped");
            dropped_for_task.fetch_add(1, Ordering::Relaxed);
        }
    });

    Ok(Some(LogHandle {
        sender,
        dropped,
        path: primary_path,
        binary_path,
        text_path,
    }))
}

async fn open_append_async(path: &Path) -> Result<File> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .await
        .with_context(|| format!("open log {}", path.display()))
}

async fn writer_task(
    binary_path: Option<PathBuf>,
    text_path: Option<PathBuf>,
    timestamp: bool,
    mut receiver: mpsc::Receiver<LogMessage>,
) -> Result<()> {
    let mut binary_file = match &binary_path {
        Some(path) => Some(open_append_async(path).await?),
        None => None,
    };
    let mut text_file = match &text_path {
        Some(path) => Some(open_append_async(path).await?),
        None => None,
    };
    let mut extractor = TerminalTextExtractor::new(timestamp);
    let mut text_out = String::with_capacity(4096);
    let mut last_rx_activity: Option<Instant> = None;

    let mut pending = 0usize;
    let mut ticker = time::interval(Duration::from_millis(500));

    loop {
        tokio::select! {
            message = receiver.recv() => {
                let Some(message) = message else { break };
                match message {
                    LogMessage::Data(message) => {
                        if let Some(file) = binary_file.as_mut() {
                            let ts = Utc::now().timestamp_micros();
                            file.write_all(&ts.to_le_bytes()).await?;
                            file.write_all(&[message.direction as u8]).await?;
                            file.write_all(&(message.data.len() as u32).to_le_bytes()).await?;
                            file.write_all(&message.data).await?;
                            pending += 1;
                        }
                        if let Some(file) = text_file.as_mut() {
                            if matches!(message.direction, Direction::Rx) {
                                let now_local = Local::now();
                                text_out.clear();
                                extractor.feed_bytes(&message.data, &mut text_out, now_local);
                                last_rx_activity = Some(Instant::now());
                                if !text_out.is_empty() {
                                    file.write_all(text_out.as_bytes()).await?;
                                    pending += 1;
                                }
                            }
                        }
                        if pending >= 200 {
                            flush_files(binary_file.as_mut(), text_file.as_mut()).await?;
                            pending = 0;
                        }
                    }
                    LogMessage::Flush(sender) => {
                        let result = flush_all(
                            binary_file.as_mut(),
                            text_file.as_mut(),
                            &mut extractor,
                            &mut text_out,
                        )
                        .await
                        .map_err(|error| error.to_string());
                        if result.is_ok() {
                            pending = 0;
                        }
                        let _ = sender.send(result);
                    }
                }
            }
            _ = ticker.tick() => {
                if let Some(file) = text_file.as_mut() {
                    let idle = last_rx_activity
                        .map(|t| t.elapsed() >= Duration::from_millis(900))
                        .unwrap_or(false);
                    if idle && extractor.has_pending_line() {
                        text_out.clear();
                        extractor.flush_partial(&mut text_out, Local::now());
                        if !text_out.is_empty() {
                            file.write_all(text_out.as_bytes()).await?;
                            pending += 1;
                        }
                    }
                }
                if pending > 0 {
                    flush_files(binary_file.as_mut(), text_file.as_mut()).await?;
                    pending = 0;
                }
            }
        }
    }

    let _ = flush_all(
        binary_file.as_mut(),
        text_file.as_mut(),
        &mut extractor,
        &mut text_out,
    )
    .await;
    Ok(())
}

async fn flush_files(binary_file: Option<&mut File>, text_file: Option<&mut File>) -> Result<()> {
    if let Some(file) = binary_file {
        file.flush().await?;
    }
    if let Some(file) = text_file {
        file.flush().await?;
    }
    Ok(())
}

async fn flush_all(
    binary_file: Option<&mut File>,
    text_file: Option<&mut File>,
    extractor: &mut TerminalTextExtractor,
    text_out: &mut String,
) -> Result<()> {
    if let Some(file) = binary_file {
        file.flush().await?;
    }
    if let Some(file) = text_file {
        text_out.clear();
        extractor.flush_partial(text_out, Local::now());
        if !text_out.is_empty() {
            file.write_all(text_out.as_bytes()).await?;
        }
        file.flush().await?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VtState {
    Ground,
    Escape,
    EscapeOneMore,
    Csi(usize),
    Osc(usize),
    OscEsc(usize),
    StringTerm(usize),
    StringEsc(usize),
}

const MAX_LINE_BUF_BYTES: usize = 64 * 1024;

/// Stateful streaming extractor that converts raw serial RX bytes into clean
/// terminal-displayed UTF-8 text (stripping ANSI/VT sequences and C0/C1 controls)
/// with optional local-time per-line prefixes.
pub struct TerminalTextExtractor {
    timestamp: bool,
    utf8_pending: [u8; 4],
    utf8_len: usize,
    vt_state: VtState,
    pending_cr: bool,
    just_emitted_lf: bool,
    line_buf: String,
    line_started_at: Option<DateTime<Local>>,
    line_prefix_written: bool,
}

impl TerminalTextExtractor {
    pub fn new(timestamp: bool) -> Self {
        Self {
            timestamp,
            utf8_pending: [0; 4],
            utf8_len: 0,
            vt_state: VtState::Ground,
            pending_cr: false,
            just_emitted_lf: false,
            line_buf: String::new(),
            line_started_at: None,
            line_prefix_written: false,
        }
    }

    pub fn has_pending_line(&self) -> bool {
        !self.line_buf.is_empty()
    }

    pub fn feed_bytes(&mut self, bytes: &[u8], out: &mut String, now: DateTime<Local>) {
        let mut rest = bytes;

        while self.utf8_len > 0 && !rest.is_empty() {
            self.utf8_pending[self.utf8_len] = rest[0];
            self.utf8_len += 1;
            rest = &rest[1..];

            loop {
                let pending_copy = self.utf8_pending;
                match std::str::from_utf8(&pending_copy[..self.utf8_len]) {
                    Ok(s) => {
                        for ch in s.chars() {
                            self.feed_char(ch, out, now);
                        }
                        self.utf8_len = 0;
                        break;
                    }
                    Err(err) => {
                        if let Some(bad_len) = err.error_len() {
                            self.feed_char('\u{FFFD}', out, now);
                            self.utf8_pending.copy_within(bad_len..self.utf8_len, 0);
                            self.utf8_len -= bad_len;
                            if self.utf8_len == 0 {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                }
            }
        }

        while !rest.is_empty() {
            match std::str::from_utf8(rest) {
                Ok(s) => {
                    for ch in s.chars() {
                        self.feed_char(ch, out, now);
                    }
                    break;
                }
                Err(err) => {
                    let valid = err.valid_up_to();
                    if valid > 0 {
                        if let Ok(prefix) = std::str::from_utf8(&rest[..valid]) {
                            for ch in prefix.chars() {
                                self.feed_char(ch, out, now);
                            }
                        }
                    }
                    if let Some(bad_len) = err.error_len() {
                        self.feed_char('\u{FFFD}', out, now);
                        rest = &rest[valid + bad_len..];
                    } else {
                        let rem = &rest[valid..];
                        let take = rem.len().min(4);
                        self.utf8_pending[..take].copy_from_slice(&rem[..take]);
                        self.utf8_len = take;
                        break;
                    }
                }
            }
        }
    }

    pub fn flush_partial(&mut self, out: &mut String, now: DateTime<Local>) {
        if self.line_buf.is_empty() {
            return;
        }
        if !self.line_prefix_written && self.timestamp {
            let ts = self.line_started_at.unwrap_or(now);
            write_local_timestamp(ts, out);
            self.line_prefix_written = true;
        }
        out.push_str(&self.line_buf);
        self.line_buf.clear();
    }

    fn feed_char(&mut self, ch: char, out: &mut String, now: DateTime<Local>) {
        match self.vt_state {
            VtState::Escape => {
                self.vt_state = match ch {
                    '[' => VtState::Csi(0),
                    ']' => VtState::Osc(0),
                    'P' | '_' | '^' | 'X' => VtState::StringTerm(0),
                    '(' | ')' | '*' | '+' | '#' | ' ' => VtState::EscapeOneMore,
                    '\x1b' => VtState::Escape,
                    _ => VtState::Ground,
                };
                return;
            }
            VtState::EscapeOneMore => {
                self.vt_state = VtState::Ground;
                return;
            }
            VtState::Csi(len) => {
                if ch == '\x1b' {
                    self.vt_state = VtState::Escape;
                } else if ('@'..='~').contains(&ch) || len >= 1024 {
                    self.vt_state = VtState::Ground;
                } else {
                    self.vt_state = VtState::Csi(len + 1);
                }
                return;
            }
            VtState::Osc(len) => {
                if ch == '\x07' || len >= 4096 {
                    self.vt_state = VtState::Ground;
                } else if ch == '\x1b' {
                    self.vt_state = VtState::OscEsc(len);
                } else {
                    self.vt_state = VtState::Osc(len + 1);
                }
                return;
            }
            VtState::OscEsc(len) => {
                if ch == '\\' || ch == '\x07' || len >= 4096 {
                    self.vt_state = VtState::Ground;
                } else {
                    self.vt_state = VtState::Osc(len + 1);
                }
                return;
            }
            VtState::StringTerm(len) => {
                if ch == '\x07' || len >= 4096 {
                    self.vt_state = VtState::Ground;
                } else if ch == '\x1b' {
                    self.vt_state = VtState::StringEsc(len);
                } else {
                    self.vt_state = VtState::StringTerm(len + 1);
                }
                return;
            }
            VtState::StringEsc(len) => {
                if ch == '\\' || ch == '\x07' || len >= 4096 {
                    self.vt_state = VtState::Ground;
                } else {
                    self.vt_state = VtState::StringTerm(len + 1);
                }
                return;
            }
            VtState::Ground => {}
        }

        match ch {
            '\x1b' => {
                self.vt_state = VtState::Escape;
            }
            '\n' => {
                self.pending_cr = false;
                self.just_emitted_lf = true;
                self.commit_line(out, now);
            }
            '\r' => {
                if self.just_emitted_lf {
                    self.just_emitted_lf = false;
                } else {
                    self.pending_cr = true;
                }
            }
            '\x08' => {
                self.just_emitted_lf = false;
                if self.pending_cr {
                    self.pending_cr = false;
                    self.commit_line(out, now);
                }
                self.line_buf.pop();
            }
            '\t' => {
                self.just_emitted_lf = false;
                if self.pending_cr {
                    self.pending_cr = false;
                    self.commit_line(out, now);
                }
                self.push_visible_char('\t', out, now);
            }
            c if c.is_control() => {}
            c => {
                self.just_emitted_lf = false;
                if self.pending_cr {
                    self.pending_cr = false;
                    self.commit_line(out, now);
                }
                self.push_visible_char(c, out, now);
            }
        }
    }

    fn push_visible_char(&mut self, ch: char, out: &mut String, now: DateTime<Local>) {
        if self.line_started_at.is_none() {
            self.line_started_at = Some(now);
        }
        self.line_buf.push(ch);
        if self.line_buf.len() >= MAX_LINE_BUF_BYTES {
            self.flush_partial(out, now);
        }
    }

    fn commit_line(&mut self, out: &mut String, now: DateTime<Local>) {
        if !self.line_prefix_written && self.timestamp {
            let ts = self.line_started_at.unwrap_or(now);
            write_local_timestamp(ts, out);
        }
        out.push_str(&self.line_buf);
        out.push('\n');
        self.line_buf.clear();
        self.line_prefix_written = false;
        self.line_started_at = None;
    }
}

fn write_local_timestamp(ts: DateTime<Local>, out: &mut String) {
    use std::fmt::Write;
    let _ = write!(out, "[{}] ", ts.format("%Y-%m-%d %H:%M:%S%.3f"));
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
    let is_text_log = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("log") || ext.eq_ignore_ascii_case("txt"));
    if is_text_log {
        return read_text_tail(path, limit).await;
    }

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

async fn read_text_tail(path: &Path, limit: usize) -> Result<Vec<LogEntry>> {
    let metadata = tokio::fs::metadata(path).await?;
    let start = metadata.len().saturating_sub(2 * 1024 * 1024);
    let mut file = File::open(path).await?;
    file.seek(std::io::SeekFrom::Start(start)).await?;
    let mut input = Vec::new();
    file.read_to_end(&mut input).await?;

    let text = String::from_utf8_lossy(&input);
    let wanted = limit.clamp(1, 1000);
    let mut lines: VecDeque<LogEntry> = VecDeque::new();
    for (idx, line) in text.lines().enumerate() {
        // If we started reading mid-file, skip the possibly partial first line.
        if start > 0 && idx == 0 {
            continue;
        }
        let data = line.as_bytes();
        lines.push_back(LogEntry {
            timestamp_micros: 0,
            direction: "rx".to_string(),
            bytes: data.len(),
            text: line.to_string(),
            hex: hex::encode(data),
            data_b64: base64::engine::general_purpose::STANDARD.encode(data),
        });
        while lines.len() > wanted {
            lines.pop_front();
        }
    }
    Ok(lines.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::{read_tail, spawn, Direction, LogOptions, TerminalTextExtractor};
    use crate::model::LogFormat;
    use bytes::Bytes;
    use chrono::{Local, TimeZone};

    #[test]
    fn strips_ansi_controls_and_adds_local_timestamps() {
        let mut ext = TerminalTextExtractor::new(true);
        let ts1 = Local.with_ymd_and_hms(2026, 12, 10, 11, 20, 5).unwrap();
        let ts2 = Local.with_ymd_and_hms(2026, 12, 10, 11, 20, 6).unwrap();

        let mut out = String::new();
        // Split ESC sequence and UTF-8 Chinese characters across chunks + backspace edit
        ext.feed_bytes(b"\x1b[32m[INFO]\x1b[0m \xe4\xb8", &mut out, ts1);
        ext.feed_bytes(
            b"\xad\xe6\x96\x87\x1b]0;root@box\x07 ab\x08 \x08c\r\nsecond\n\rthird\rline4",
            &mut out,
            ts2,
        );
        ext.flush_partial(&mut out, ts2);

        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0], "[2026-12-10 11:20:05.000] [INFO] 中文 ac");
        assert_eq!(lines[1], "[2026-12-10 11:20:06.000] second");
        assert_eq!(lines[2], "[2026-12-10 11:20:06.000] third");
        assert_eq!(lines[3], "[2026-12-10 11:20:06.000] line4");
    }

    #[test]
    fn extractor_without_timestamp_writes_clean_text() {
        let mut ext = TerminalTextExtractor::new(false);
        let ts = Local.with_ymd_and_hms(2026, 12, 10, 11, 20, 5).unwrap();
        let mut out = String::new();
        ext.feed_bytes(
            b"\x1b[1;31mERR\x1b[0m: foo\x00\x07\r\nbar\r\n",
            &mut out,
            ts,
        );
        assert_eq!(out, "ERR: foo\nbar\n");
    }

    #[tokio::test]
    async fn writes_and_reads_text_log_tail() {
        let dir = tempfile::tempdir().unwrap();
        let handle = spawn(
            Some(dir.path()),
            "uart0",
            LogOptions {
                format: LogFormat::Text,
                timestamp: true,
            },
        )
        .unwrap()
        .unwrap();

        assert_eq!(
            handle.path().extension().and_then(|e| e.to_str()),
            Some("log")
        );
        handle.record(Direction::Tx, Bytes::from_static(b"hidden tx\r\n"));
        handle.record(
            Direction::Rx,
            Bytes::from_static(b"\x1b[32mhello\x1b[0m world\r\nnext line\r\n"),
        );
        handle.flush().await.unwrap();

        let entries = read_tail(handle.path(), 10).await.unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries[0].text.ends_with("] hello world"));
        assert!(entries[1].text.ends_with("] next line"));
        assert!(!entries.iter().any(|e| e.text.contains("hidden tx")));
    }
}
