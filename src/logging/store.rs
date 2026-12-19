use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const DEFAULT_MAX_LOG_FILE_BYTES: u64 = 10 * 1024 * 1024;
pub const DEFAULT_RING_CAPACITY: usize = 500;
const LOG_WRITER_QUEUE_CAPACITY: usize = 2048;

/// One structured application log record stored in the ring buffer and JSONL log file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogEntry {
    pub seq: u64,
    pub ts: String,
    pub level: String,
    pub target: String,
    pub session_id: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, serde_json::Value>,
}

/// Paginated/filtered response returned by `LogStore::query` and `GET /api/logs`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogQueryResult {
    pub session_id: String,
    pub log_file: Option<String>,
    pub latest_seq: u64,
    pub total_events: u64,
    pub warn_count: u64,
    pub error_count: u64,
    pub client_error_count: u64,
    pub entries: Vec<LogEntry>,
}

/// High-level logging counters and recent `WARN`/`ERROR` records exposed in diagnostics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogDiagnosticsSummary {
    pub session_id: String,
    pub command: String,
    pub pid: u32,
    pub started_at: String,
    pub uptime_secs: u64,
    pub log_file: Option<String>,
    pub total_events: u64,
    pub warn_count: u64,
    pub error_count: u64,
    pub client_error_count: u64,
    pub latest_seq: u64,
    pub recent_errors: Vec<LogEntry>,
}

enum LogWriteMsg {
    Entry(LogEntry),
    Flush(mpsc::Sender<()>),
    Shutdown,
}

struct AsyncLogWriter {
    tx: Option<SyncSender<LogWriteMsg>>,
    handle: Option<JoinHandle<()>>,
}

impl AsyncLogWriter {
    fn spawn(path: PathBuf, max_bytes: u64) -> Self {
        let (tx, rx) = mpsc::sync_channel::<LogWriteMsg>(LOG_WRITER_QUEUE_CAPACITY);
        let handle = thread::Builder::new()
            .name("poe2lab-log-writer".to_string())
            .spawn(move || {
                let (mut writer, mut bytes_written) =
                    open_log_file(&path).map_or((None, 0), |(file, size)| (Some(file), size));
                while let Ok(msg) = rx.recv() {
                    match msg {
                        LogWriteMsg::Entry(entry) => {
                            write_jsonl_line(
                                &path,
                                max_bytes,
                                &mut writer,
                                &mut bytes_written,
                                &entry,
                            );
                        }
                        LogWriteMsg::Flush(ack) => {
                            if let Some(w) = writer.as_mut() {
                                let _ = w.flush();
                            }
                            let _ = ack.send(());
                        }
                        LogWriteMsg::Shutdown => {
                            if let Some(w) = writer.as_mut() {
                                let _ = w.flush();
                            }
                            break;
                        }
                    }
                }
            })
            .ok();
        Self {
            tx: handle.as_ref().map(|_| tx),
            handle,
        }
    }

    fn enqueue(&self, entry: LogEntry, flush_sync: bool) {
        let Some(tx) = self.tx.as_ref() else {
            return;
        };
        if flush_sync {
            let _ = tx.send(LogWriteMsg::Entry(entry));
            let (ack_tx, ack_rx) = mpsc::channel();
            if tx.send(LogWriteMsg::Flush(ack_tx)).is_ok() {
                let _ = ack_rx.recv();
            }
        } else {
            let _ = tx.try_send(LogWriteMsg::Entry(entry));
        }
    }
}

impl Drop for AsyncLogWriter {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(LogWriteMsg::Shutdown);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct LogStoreInner {
    next_seq: u64,
    total_events: u64,
    warn_count: u64,
    error_count: u64,
    client_error_count: u64,
    ring: VecDeque<LogEntry>,
}

/// Thread-safe in-memory ring buffer paired with an append-only size-rotating JSONL sink.
pub struct LogStore {
    session_id: String,
    command: String,
    pid: u32,
    started_at: String,
    started_instant: Instant,
    log_file: Option<PathBuf>,
    ring_capacity: usize,
    inner: Mutex<LogStoreInner>,
    writer: Option<AsyncLogWriter>,
}

impl LogStore {
    pub fn new(command: impl Into<String>, log_file: Option<PathBuf>) -> Self {
        Self::with_limits(
            command,
            log_file,
            DEFAULT_MAX_LOG_FILE_BYTES,
            DEFAULT_RING_CAPACITY,
        )
    }

    pub fn with_limits(
        command: impl Into<String>,
        log_file: Option<PathBuf>,
        max_file_bytes: u64,
        ring_capacity: usize,
    ) -> Self {
        let pid = std::process::id();
        let now_ms = unix_millis();
        let session_id = format!("s-{now_ms}-{:04x}", pid & 0xffff);
        let started_at = format_utc_millis(now_ms);
        let max_bytes = max_file_bytes.max(1024);
        let writer = log_file
            .clone()
            .map(|path| AsyncLogWriter::spawn(path, max_bytes));

        Self {
            session_id,
            command: command.into(),
            pid,
            started_at,
            started_instant: Instant::now(),
            log_file,
            ring_capacity: ring_capacity.max(16),
            inner: Mutex::new(LogStoreInner {
                next_seq: 0,
                total_events: 0,
                warn_count: 0,
                error_count: 0,
                client_error_count: 0,
                ring: VecDeque::with_capacity(ring_capacity.clamp(16, 2048)),
            }),
            writer,
        }
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn log_file_path(&self) -> Option<&Path> {
        self.log_file.as_deref()
    }

    pub fn log_file_string(&self) -> Option<String> {
        self.log_file.as_ref().map(|p| p.display().to_string())
    }

    pub fn record(
        &self,
        level: &str,
        target: &str,
        message: String,
        fields: BTreeMap<String, serde_json::Value>,
    ) -> LogEntry {
        let level_upper = normalize_level(level);
        let ts = utc_now_iso8601_millis();
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.next_seq += 1;
        guard.total_events += 1;
        if level_upper == "WARN" {
            guard.warn_count += 1;
        } else if level_upper == "ERROR" {
            guard.error_count += 1;
        }
        if target == "poe2lab::browser" && matches!(level_upper, "WARN" | "ERROR") {
            guard.client_error_count += 1;
        }

        let entry = LogEntry {
            seq: guard.next_seq,
            ts,
            level: level_upper.to_string(),
            target: target.to_string(),
            session_id: self.session_id.clone(),
            message,
            fields,
        };

        if guard.ring.len() >= self.ring_capacity {
            guard.ring.pop_front();
        }
        guard.ring.push_back(entry.clone());
        drop(guard);

        if let Some(writer) = self.writer.as_ref() {
            writer.enqueue(entry.clone(), level_upper == "ERROR");
        }

        entry
    }

    pub fn query(
        &self,
        since_seq: Option<u64>,
        min_level: Option<&str>,
        target_filter: Option<&str>,
        limit: usize,
    ) -> LogQueryResult {
        let min_rank = min_level.map(level_rank).unwrap_or(0);
        let target_needle = target_filter
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let capped_limit = limit.clamp(1, 500);
        let floor_seq = since_seq.unwrap_or(0);

        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut matched: Vec<LogEntry> = guard
            .ring
            .iter()
            .filter(|e| e.seq > floor_seq)
            .filter(|e| level_rank(&e.level) >= min_rank)
            .filter(|e| {
                target_needle
                    .as_deref()
                    .is_none_or(|needle| e.target.to_ascii_lowercase().contains(needle))
            })
            .cloned()
            .collect();

        if matched.len() > capped_limit {
            let drain_count = matched.len() - capped_limit;
            matched.drain(0..drain_count);
        }

        LogQueryResult {
            session_id: self.session_id.clone(),
            log_file: self.log_file_string(),
            latest_seq: guard.next_seq,
            total_events: guard.total_events,
            warn_count: guard.warn_count,
            error_count: guard.error_count,
            client_error_count: guard.client_error_count,
            entries: matched,
        }
    }

    pub fn diagnostics_summary(&self, max_recent_errors: usize) -> LogDiagnosticsSummary {
        let cap = max_recent_errors.clamp(1, 100);
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut recent_errors: Vec<LogEntry> = guard
            .ring
            .iter()
            .filter(|e| level_rank(&e.level) >= level_rank("WARN"))
            .cloned()
            .collect();
        if recent_errors.len() > cap {
            let drain_count = recent_errors.len() - cap;
            recent_errors.drain(0..drain_count);
        }

        LogDiagnosticsSummary {
            session_id: self.session_id.clone(),
            command: self.command.clone(),
            pid: self.pid,
            started_at: self.started_at.clone(),
            uptime_secs: self.started_instant.elapsed().as_secs(),
            log_file: self.log_file_string(),
            total_events: guard.total_events,
            warn_count: guard.warn_count,
            error_count: guard.error_count,
            client_error_count: guard.client_error_count,
            latest_seq: guard.next_seq,
            recent_errors,
        }
    }
}

pub fn utc_now_iso8601_millis() -> String {
    format_utc_millis(unix_millis())
}

pub fn level_rank(level: &str) -> u8 {
    match normalize_level(level) {
        "ERROR" => 4,
        "WARN" => 3,
        "INFO" => 2,
        "DEBUG" => 1,
        _ => 0,
    }
}

fn normalize_level(level: &str) -> &'static str {
    match level.trim().to_ascii_uppercase().as_str() {
        "ERROR" | "FATAL" => "ERROR",
        "WARN" | "WARNING" => "WARN",
        "INFO" => "INFO",
        "DEBUG" => "DEBUG",
        _ => "TRACE",
    }
}

fn open_log_file(path: &Path) -> Option<(File, u64)> {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()?;
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    Some((file, size))
}

fn write_jsonl_line(
    path: &Path,
    max_bytes: u64,
    writer_slot: &mut Option<File>,
    bytes_written: &mut u64,
    entry: &LogEntry,
) {
    let Ok(mut line) = serde_json::to_string(entry) else {
        return;
    };
    line.push('\n');
    let line_len = line.len() as u64;

    if writer_slot.is_none()
        && let Some((file, size)) = open_log_file(path)
    {
        *writer_slot = Some(file);
        *bytes_written = size;
    }

    if *bytes_written > 0 && bytes_written.saturating_add(line_len) > max_bytes {
        writer_slot.take();
        let mut rotated = path.as_os_str().to_os_string();
        rotated.push(".1");
        let _ = fs::rename(path, PathBuf::from(rotated));
        if let Some((file, size)) = open_log_file(path) {
            *writer_slot = Some(file);
            *bytes_written = size;
        }
    }

    if let Some(writer) = writer_slot.as_mut() {
        if writer.write_all(line.as_bytes()).is_ok() {
            *bytes_written = bytes_written.saturating_add(line_len);
        } else {
            writer_slot.take();
        }
    }
}

fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn format_utc_millis(total_ms: u128) -> String {
    let secs = (total_ms / 1000) as i64;
    let millis = (total_ms % 1000) as u32;
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let hour = sod / 3600;
    let min = (sod % 3600) / 60;
    let sec = sod % 60;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}.{millis:03}Z")
}
