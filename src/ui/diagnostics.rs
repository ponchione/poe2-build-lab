use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use axum::Json;
use axum::extract::{Query, Request, State};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::{debug, error, info, warn};

use crate::character::get_active_character;
use crate::logging::{
    LogDiagnosticsSummary, LogQueryResult, LogStore, global_store, is_subscriber_initialized,
};
use crate::pob::WorkerDiagnostics;

use super::api::{AppState, LoggedApiError};
use super::companion::CompanionStatus;

pub(crate) fn default_ui_log_store() -> Arc<LogStore> {
    global_store().unwrap_or_else(|| Arc::new(LogStore::new("ui", None)))
}

impl AppState {
    pub fn with_log_store(mut self, store: Arc<LogStore>) -> Self {
        self.log_store = store;
        self
    }
}

const SLOW_HTTP_WARN_MS: u64 = 1_500;
const MAX_CLIENT_EVENTS_PER_BATCH: usize = 50;
const MAX_CLIENT_TEXT_LEN: usize = 2_000;
const MAX_CLIENT_STACK_LEN: usize = 4_000;
const DEFAULT_LOG_QUERY_LIMIT: usize = 100;
const MAX_RECENT_DIAG_ERRORS: usize = 25;

static NEXT_REQ_ID: AtomicU64 = AtomicU64::new(1);

/// Non-blocking snapshot of the PoB2 worker exposed by `GET /api/diagnostics`.
#[derive(Debug, Clone, Serialize)]
pub struct WorkerDiagnosticsView {
    pub lock_busy: bool,
    #[serde(flatten)]
    pub details: Option<WorkerDiagnostics>,
}

/// Complete live diagnostics snapshot for monitoring agents (`GET /api/diagnostics`).
#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticsResponse {
    pub ok: bool,
    pub server_version: String,
    pub pob2_rev: String,
    pub skilltree_rev: String,
    pub active_character: Option<String>,
    pub worker: WorkerDiagnosticsView,
    pub companion: CompanionStatus,
    pub logs: LogDiagnosticsSummary,
}

/// Query parameters accepted by `GET /api/logs`.
#[derive(Debug, Default, Deserialize)]
pub struct LogsQuery {
    #[serde(default)]
    pub since_seq: Option<u64>,
    #[serde(default)]
    pub level: Option<String>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// One browser telemetry event accepted by `POST /api/client-log`.
#[derive(Debug, Clone, Deserialize)]
pub struct ClientLogEventInput {
    #[serde(default)]
    pub level: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub stack: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub col: Option<u32>,
    #[serde(default)]
    pub status: Option<u16>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub page_session_id: Option<String>,
    #[serde(default)]
    pub client_ts: Option<String>,
    #[serde(default)]
    pub context: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum ClientLogPayload {
    Batch { events: Vec<ClientLogEventInput> },
    Single(Box<ClientLogEventInput>),
}

/// Axum middleware logging HTTP API requests, latencies, slow calls, and `ApiError` details.
pub async fn http_logging_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let req_id = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
    let method = req.method().as_str().to_string();
    let path = req.uri().path().to_string();
    let query = req.uri().query().map(|q| truncate_chars(q, 240));
    let started = Instant::now();

    let mut resp = next.run(req).await;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let status = resp.status().as_u16();
    if let Ok(val) = HeaderValue::from_str(&req_id.to_string()) {
        resp.headers_mut()
            .insert(HeaderName::from_static("x-request-id"), val);
    }

    let api_err = resp.extensions().get::<LoggedApiError>().cloned();
    let is_api = path.starts_with("/api/");
    let is_quiet = !is_api
        || matches!(
            path.as_str(),
            "/api/logs" | "/api/diagnostics" | "/api/health" | "/api/client-log" | "/api/events"
        );
    let slow = is_api && !is_quiet && elapsed_ms >= SLOW_HTTP_WARN_MS;
    let (level, summary) = classify_http_outcome(status, is_api, is_quiet, slow);
    let err_code = api_err.as_ref().map(|e| e.code).unwrap_or("");
    let err_msg = api_err
        .as_ref()
        .map(|e| truncate_chars(&e.message, MAX_CLIENT_TEXT_LEN))
        .unwrap_or_default();

    let fields_view = HttpLogFields {
        req_id,
        method: &method,
        path: &path,
        query: query.as_deref().unwrap_or(""),
        status,
        elapsed_ms,
        slow,
        error_code: err_code,
        error_message: &err_msg,
        summary,
    };
    emit_http_event(level, &fields_view);

    if !is_subscriber_initialized() && level != "DEBUG" {
        let mut fields = BTreeMap::from([
            ("req_id".to_string(), json!(req_id)),
            ("method".to_string(), json!(method)),
            ("path".to_string(), json!(path)),
            ("status".to_string(), json!(status)),
            ("elapsed_ms".to_string(), json!(elapsed_ms)),
        ]);
        insert_opt_str(&mut fields, "query", query.as_deref());
        if slow {
            fields.insert("slow".to_string(), json!(true));
        }
        insert_opt_str(&mut fields, "error_code", Some(err_code));
        insert_opt_str(&mut fields, "error_message", Some(&err_msg));
        state
            .log_store
            .record(level, "poe2lab::http", summary.to_string(), fields);
    }
    resp
}

/// `GET /api/diagnostics` — Non-blocking server, worker, companion, and error diagnostics snapshot.
pub async fn get_diagnostics(State(state): State<Arc<AppState>>) -> Json<DiagnosticsResponse> {
    let worker = match state.supervisor.try_lock() {
        Ok(guard) => WorkerDiagnosticsView {
            lock_busy: false,
            details: Some(guard.diagnostics_snapshot()),
        },
        Err(_) => WorkerDiagnosticsView {
            lock_busy: true,
            details: None,
        },
    };
    let resources = state.resources();
    let companion = state.companion.status_snapshot();
    let logs = state.log_store.diagnostics_summary(MAX_RECENT_DIAG_ERRORS);
    let paths = state.paths.clone();
    let active_character = tokio::task::spawn_blocking(move || get_active_character(&paths).ok())
        .await
        .ok()
        .flatten()
        .flatten();

    Json(DiagnosticsResponse {
        ok: true,
        server_version: env!("CARGO_PKG_VERSION").to_string(),
        pob2_rev: resources.upstream.pob2_rev.clone(),
        skilltree_rev: resources.upstream.skilltree_rev.clone(),
        active_character,
        worker,
        companion,
        logs,
    })
}

/// `GET /api/logs` — Query recent structured log entries from the in-memory ring buffer.
pub async fn get_logs(
    State(state): State<Arc<AppState>>,
    Query(q): Query<LogsQuery>,
) -> Json<LogQueryResult> {
    Json(state.log_store.query(
        q.since_seq,
        q.level.as_deref(),
        q.target.as_deref(),
        q.limit.unwrap_or(DEFAULT_LOG_QUERY_LIMIT),
    ))
}

/// `POST /api/client-log` — Ingest batched or single browser error/telemetry events.
pub async fn post_client_log(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<ClientLogPayload>,
) -> (StatusCode, Json<Value>) {
    let events = match payload {
        ClientLogPayload::Batch { events } => events,
        ClientLogPayload::Single(ev) => vec![*ev],
    };
    let total = events.len();
    let mut accepted = 0usize;

    for ev in events.into_iter().take(MAX_CLIENT_EVENTS_PER_BATCH) {
        ingest_client_event(&state, ev);
        accepted += 1;
    }

    (
        StatusCode::ACCEPTED,
        Json(json!({
            "accepted": accepted,
            "dropped": total.saturating_sub(accepted),
        })),
    )
}

fn classify_http_outcome(
    status: u16,
    is_api: bool,
    is_quiet: bool,
    slow: bool,
) -> (&'static str, &'static str) {
    if status >= 500 {
        ("ERROR", "HTTP server error")
    } else if status >= 400 && is_api {
        ("WARN", "HTTP API client error")
    } else if slow {
        ("WARN", "slow HTTP API request")
    } else if is_api && !is_quiet {
        ("INFO", "HTTP API request")
    } else {
        ("DEBUG", "HTTP request")
    }
}

struct HttpLogFields<'a> {
    req_id: u64,
    method: &'a str,
    path: &'a str,
    query: &'a str,
    status: u16,
    elapsed_ms: u64,
    slow: bool,
    error_code: &'a str,
    error_message: &'a str,
    summary: &'a str,
}

fn emit_http_event(level: &str, f: &HttpLogFields<'_>) {
    match level {
        "ERROR" => error!(
            target: "poe2lab::http",
            req_id = f.req_id,
            method = f.method,
            path = f.path,
            query = f.query,
            status = f.status,
            elapsed_ms = f.elapsed_ms,
            error_code = f.error_code,
            error_message = f.error_message,
            "{}",
            f.summary
        ),
        "WARN" => warn!(
            target: "poe2lab::http",
            req_id = f.req_id,
            method = f.method,
            path = f.path,
            query = f.query,
            status = f.status,
            elapsed_ms = f.elapsed_ms,
            slow = f.slow,
            error_code = f.error_code,
            error_message = f.error_message,
            "{}",
            f.summary
        ),
        "INFO" => info!(
            target: "poe2lab::http",
            req_id = f.req_id,
            method = f.method,
            path = f.path,
            status = f.status,
            elapsed_ms = f.elapsed_ms,
            "{}",
            f.summary
        ),
        _ => debug!(
            target: "poe2lab::http",
            req_id = f.req_id,
            method = f.method,
            path = f.path,
            status = f.status,
            elapsed_ms = f.elapsed_ms,
            "{}",
            f.summary
        ),
    }
}

fn ingest_client_event(state: &AppState, ev: ClientLogEventInput) {
    let level = normalize_client_level(ev.level.as_deref());
    let kind = clean_opt(ev.kind.as_deref(), 80).unwrap_or_else(|| "client_event".to_string());
    let message = clean_opt(Some(&ev.message), MAX_CLIENT_TEXT_LEN)
        .unwrap_or_else(|| format!("browser {kind}"));
    let stack = clean_opt(ev.stack.as_deref(), MAX_CLIENT_STACK_LEN);
    let url = clean_opt(ev.url.as_deref(), 512);
    let code = clean_opt(ev.code.as_deref(), 80);
    let page_session_id = clean_opt(ev.page_session_id.as_deref(), 80);
    let client_ts = clean_opt(ev.client_ts.as_deref(), 48);
    let context = ev
        .context
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok())
        .map(|s| truncate_chars(&s, MAX_CLIENT_TEXT_LEN));

    match level {
        "ERROR" => error!(
            target: "poe2lab::browser",
            kind = %kind, url = url.as_deref().unwrap_or(""),
            line = ev.line.unwrap_or(0), col = ev.col.unwrap_or(0),
            status = ev.status.unwrap_or(0), code = code.as_deref().unwrap_or(""),
            stack = stack.as_deref().unwrap_or(""),
            page_session_id = page_session_id.as_deref().unwrap_or(""),
            client_ts = client_ts.as_deref().unwrap_or(""),
            context = context.as_deref().unwrap_or(""),
            "{message}"
        ),
        "WARN" => warn!(
            target: "poe2lab::browser",
            kind = %kind, url = url.as_deref().unwrap_or(""),
            status = ev.status.unwrap_or(0), code = code.as_deref().unwrap_or(""),
            page_session_id = page_session_id.as_deref().unwrap_or(""),
            client_ts = client_ts.as_deref().unwrap_or(""),
            context = context.as_deref().unwrap_or(""),
            "{message}"
        ),
        "DEBUG" => debug!(target: "poe2lab::browser", kind = %kind, "{message}"),
        _ => info!(
            target: "poe2lab::browser",
            kind = %kind, url = url.as_deref().unwrap_or(""),
            status = ev.status.unwrap_or(0), code = code.as_deref().unwrap_or(""),
            "{message}"
        ),
    }

    if !is_subscriber_initialized() {
        let mut fields = BTreeMap::from([("kind".to_string(), json!(kind))]);
        insert_opt_str(&mut fields, "url", url.as_deref());
        if let Some(l) = ev.line {
            fields.insert("line".to_string(), json!(l));
        }
        if let Some(c) = ev.col {
            fields.insert("col".to_string(), json!(c));
        }
        if let Some(st) = ev.status {
            fields.insert("status".to_string(), json!(st));
        }
        insert_opt_str(&mut fields, "code", code.as_deref());
        insert_opt_str(&mut fields, "stack", stack.as_deref());
        insert_opt_str(&mut fields, "page_session_id", page_session_id.as_deref());
        insert_opt_str(&mut fields, "client_ts", client_ts.as_deref());
        insert_opt_str(&mut fields, "context", context.as_deref());
        state
            .log_store
            .record(level, "poe2lab::browser", message, fields);
    }
}

fn insert_opt_str(map: &mut BTreeMap<String, Value>, key: &str, val: Option<&str>) {
    if let Some(s) = val.filter(|s| !s.is_empty()) {
        map.insert(key.to_string(), json!(s));
    }
}

fn clean_opt(raw: Option<&str>, max_chars: usize) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, max_chars))
}

fn normalize_client_level(raw: Option<&str>) -> &'static str {
    match raw.unwrap_or("error").trim().to_ascii_lowercase().as_str() {
        "error" | "fatal" => "ERROR",
        "warn" | "warning" => "WARN",
        "debug" | "trace" => "DEBUG",
        _ => "INFO",
    }
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in input.chars().enumerate() {
        if idx >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}
