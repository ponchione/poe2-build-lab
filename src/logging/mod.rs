mod store;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

pub use store::{
    DEFAULT_MAX_LOG_FILE_BYTES, DEFAULT_RING_CAPACITY, LogDiagnosticsSummary, LogEntry,
    LogQueryResult, LogStore, level_rank, utc_now_iso8601_millis,
};

pub const LOG_FILE_ENV: &str = "POE2LAB_LOG_FILE";
pub const LOG_FILTER_ENV: &str = "POE2LAB_LOG";
const DEFAULT_FILE_FILTER: &str = "poe2lab=info,warn";
const DEFAULT_DAEMON_STDERR_FILTER: &str = "poe2lab=warn,error";
const DEFAULT_CLI_STDERR_FILTER: &str = "error";

static GLOBAL_STORE: OnceLock<Arc<LogStore>> = OnceLock::new();
static SUBSCRIBER_INITIALIZED: AtomicBool = AtomicBool::new(false);
static PANIC_HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);

/// Custom `tracing_subscriber::Layer` forwarding structured events into a [`LogStore`].
pub struct JsonlRingLayer {
    store: Arc<LogStore>,
}

impl JsonlRingLayer {
    pub fn new(store: Arc<LogStore>) -> Self {
        Self { store }
    }
}

impl<S: Subscriber> Layer<S> for JsonlRingLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let mut visitor = JsonFieldVisitor::default();
        event.record(&mut visitor);
        let message = visitor.message.unwrap_or_else(|| meta.name().to_string());
        self.store.record(
            level_to_str(meta.level()),
            meta.target(),
            message,
            visitor.fields,
        );
    }
}

#[derive(Default)]
struct JsonFieldVisitor {
    message: Option<String>,
    fields: BTreeMap<String, serde_json::Value>,
}

impl Visit for JsonFieldVisitor {
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.fields.insert(field.name().to_string(), value.into());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.fields.insert(field.name().to_string(), value.into());
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        if let Some(num) = serde_json::Number::from_f64(value) {
            self.fields
                .insert(field.name().to_string(), serde_json::Value::Number(num));
        }
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.fields.insert(field.name().to_string(), value.into());
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        } else {
            self.fields.insert(
                field.name().to_string(),
                serde_json::Value::String(value.to_string()),
            );
        }
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.fields.insert(
            field.name().to_string(),
            serde_json::Value::String(value.to_string()),
        );
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let rendered = format!("{value:?}");
        if field.name() == "message" {
            self.message = Some(rendered);
        } else {
            self.fields.insert(
                field.name().to_string(),
                serde_json::Value::String(rendered),
            );
        }
    }
}

/// Resolve the active JSONL log file path from CLI flag, `POE2LAB_LOG_FILE`, or git common dir.
pub fn resolve_default_log_path(
    workspace_root: Option<&Path>,
    explicit: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return normalize_opt_log_path(path.to_string_lossy().as_ref());
    }
    if let Ok(env_val) = std::env::var(LOG_FILE_ENV) {
        return normalize_opt_log_path(&env_val);
    }
    let anchor = workspace_root
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let git_dir = discover_git_common_dir(&anchor).unwrap_or_else(|| anchor.join(".git"));
    Some(git_dir.join("poe2-verify").join("logs").join("app.jsonl"))
}

/// Initialize global `tracing` with a dual sink: structured JSONL + ring buffer and stderr output.
pub fn init_logging(
    command: &str,
    workspace_root: Option<&Path>,
    explicit_log_file: Option<&Path>,
) -> Arc<LogStore> {
    let log_file = resolve_default_log_path(workspace_root, explicit_log_file);
    let store = Arc::new(LogStore::new(command, log_file));
    let file_filter = build_file_filter();
    let stderr_filter = build_stderr_filter(command);

    let registry = tracing_subscriber::registry()
        .with(JsonlRingLayer::new(Arc::clone(&store)).with_filter(file_filter))
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_filter(stderr_filter),
        );

    if registry.try_init().is_ok() {
        SUBSCRIBER_INITIALIZED.store(true, Ordering::Release);
        let _ = GLOBAL_STORE.set(Arc::clone(&store));
        install_panic_hook();
    }

    GLOBAL_STORE.get().cloned().unwrap_or(store)
}

pub fn is_subscriber_initialized() -> bool {
    SUBSCRIBER_INITIALIZED.load(Ordering::Acquire)
}

pub fn global_store() -> Option<Arc<LogStore>> {
    GLOBAL_STORE.get().cloned()
}

pub fn active_log_file() -> Option<String> {
    GLOBAL_STORE.get().and_then(|s| s.log_file_string())
}

fn install_panic_hook() {
    if PANIC_HOOK_INSTALLED.swap(true, Ordering::AcqRel) {
        return;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string panic payload".to_string());
        tracing::error!(
            target: "poe2lab::panic",
            location = %location,
            payload = %payload,
            "unhandled panic"
        );
        previous(info);
    }));
}

fn build_file_filter() -> EnvFilter {
    for key in [LOG_FILTER_ENV, "RUST_LOG"] {
        if let Ok(raw) = std::env::var(key)
            && !raw.trim().is_empty()
            && let Ok(filter) = EnvFilter::try_new(raw.trim())
        {
            return filter;
        }
    }
    EnvFilter::new(DEFAULT_FILE_FILTER)
}

fn build_stderr_filter(command: &str) -> EnvFilter {
    if let Ok(raw) = std::env::var("RUST_LOG")
        && !raw.trim().is_empty()
        && let Ok(filter) = EnvFilter::try_new(raw.trim())
    {
        return filter;
    }
    let spec = if matches!(command, "ui" | "watch" | "mcp") {
        DEFAULT_DAEMON_STDERR_FILTER
    } else {
        DEFAULT_CLI_STDERR_FILTER
    };
    EnvFilter::new(spec)
}

fn normalize_opt_log_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("off")
    {
        return None;
    }
    Some(PathBuf::from(trimmed))
}

fn discover_git_common_dir(anchor: &Path) -> Option<PathBuf> {
    let out = Command::new("git")
        .args([
            "-C",
            &anchor.display().to_string(),
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let path_str = String::from_utf8(out.stdout).ok()?;
    let trimmed = path_str.trim();
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

fn level_to_str(level: &Level) -> &'static str {
    match *level {
        Level::ERROR => "ERROR",
        Level::WARN => "WARN",
        Level::INFO => "INFO",
        Level::DEBUG => "DEBUG",
        Level::TRACE => "TRACE",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn jsonl_layer_rotates_and_filters_ring_entries() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let log_path = dir.path().join("app.jsonl");
        let store = Arc::new(LogStore::with_limits(
            "ui",
            Some(log_path.clone()),
            1024,
            16,
        ));
        let subscriber =
            tracing_subscriber::registry().with(JsonlRingLayer::new(Arc::clone(&store)));

        tracing::subscriber::with_default(subscriber, || {
            for idx in 0..8 {
                tracing::info!(
                    target: "poe2lab::http",
                    req_id = idx,
                    status = 200u16,
                    "handled request"
                );
            }
            tracing::warn!(target: "poe2lab::pob", elapsed_ms = 2400u64, "slow rpc");
            tracing::error!(target: "poe2lab::browser", code = "UI_BOOM", "uncaught error");
        });

        let mut rotated = log_path.as_os_str().to_os_string();
        rotated.push(".1");
        assert!(log_path.is_file(), "active jsonl file must exist");
        assert!(
            PathBuf::from(rotated).is_file(),
            "size cap must trigger .1 rotation"
        );

        let raw = fs::read_to_string(&log_path).expect("read active jsonl");
        let parsed: Vec<LogEntry> = raw
            .lines()
            .map(|l| serde_json::from_str(l).expect("valid jsonl line"))
            .collect();
        assert!(!parsed.is_empty());
        assert_eq!(parsed.last().expect("last").level, "ERROR");

        let warns = store.query(None, Some("warn"), None, 50);
        assert_eq!(warns.entries.len(), 2);
        assert_eq!(warns.warn_count, 1);
        assert_eq!(warns.error_count, 1);
        assert_eq!(warns.client_error_count, 1);

        let browser_only = store.query(
            Some(warns.entries[0].seq),
            Some("info"),
            Some("browser"),
            50,
        );
        assert_eq!(browser_only.entries.len(), 1);
        assert_eq!(browser_only.entries[0].message, "uncaught error");
    }
}
