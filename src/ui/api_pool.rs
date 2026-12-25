use std::fmt::Display;
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use anyhow::Result;
use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::db::IndexDb;
use crate::tree::TreeViolation;

use crate::ui::server::http_cache::fnv1a_64;

const MAX_IDLE_DB_CONNS: usize = 8;

#[derive(Debug, Clone)]
pub(crate) struct LoggedApiError {
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug)]
pub enum ApiError {
    BadRequest(String),
    NotFound(String),
    Conflict(String),
    TreeIllegal {
        message: String,
        violations: Vec<TreeViolation>,
    },
    Internal(anyhow::Error),
}

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> Self {
        Self::Internal(err)
    }
}

impl ApiError {
    pub(crate) fn bad_request(err: impl Display) -> Self {
        Self::BadRequest(format!("{err:#}"))
    }

    pub(crate) fn message(&self) -> String {
        match self {
            Self::BadRequest(msg)
            | Self::NotFound(msg)
            | Self::Conflict(msg)
            | Self::TreeIllegal { message: msg, .. } => msg.clone(),
            Self::Internal(err) => format!("{err:#}"),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let message = self.message();
        let (status, code) = match &self {
            Self::BadRequest(_) => (StatusCode::BAD_REQUEST, "BAD_REQUEST"),
            Self::NotFound(_) => (StatusCode::NOT_FOUND, "NOT_FOUND"),
            Self::Conflict(_) => (StatusCode::CONFLICT, "CONFLICT"),
            Self::TreeIllegal { .. } => (StatusCode::UNPROCESSABLE_ENTITY, "TREE_ILLEGAL"),
            Self::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL_ERROR"),
        };
        let mut body = json!({ "error": message, "code": code });
        if let Self::TreeIllegal { violations, .. } = self {
            body["legal"] = json!(false);
            body["violations"] = json!(violations);
        }
        let mut resp = (status, Json(body)).into_response();
        resp.extensions_mut()
            .insert(LoggedApiError { code, message });
        resp
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FileSig {
    pub(crate) len: u64,
    pub(crate) mtime_secs: u64,
    pub(crate) mtime_nanos: u32,
    #[cfg(unix)]
    ino: u64,
}

impl FileSig {
    pub(crate) fn from_metadata(meta: &fs::Metadata) -> Self {
        let (mtime_secs, mtime_nanos) = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
        Self {
            len: meta.len(),
            mtime_secs,
            mtime_nanos,
            #[cfg(unix)]
            ino: std::os::unix::fs::MetadataExt::ino(meta),
        }
    }
}

pub(crate) fn file_sig(path: &Path) -> Option<FileSig> {
    let meta = fs::metadata(path).ok()?;
    meta.is_file().then(|| FileSig::from_metadata(&meta))
}

pub(super) fn sibling_overrides_sig(char_dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(char_dir) else {
        return 0;
    };
    let mut items: Vec<(String, FileSig)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if matches!(name_str, "character.toml" | "spec.toml" | "live.toml") {
            continue;
        }
        let lower = name_str.to_ascii_lowercase();
        if !lower.ends_with(".toml") && !lower.ends_with(".json") {
            continue;
        }
        if let Some(sig) = file_sig(&entry.path()) {
            items.push((name_str.to_string(), sig));
        }
    }
    if items.is_empty() {
        return 0;
    }
    items.sort_by(|a, b| a.0.cmp(&b.0));
    let mut buf = Vec::with_capacity(items.len() * 48);
    for (name, sig) in items {
        buf.extend_from_slice(name.as_bytes());
        buf.extend_from_slice(&sig.len.to_le_bytes());
        buf.extend_from_slice(&sig.mtime_secs.to_le_bytes());
        buf.extend_from_slice(&sig.mtime_nanos.to_le_bytes());
        #[cfg(unix)]
        buf.extend_from_slice(&sig.ino.to_le_bytes());
    }
    fnv1a_64(&buf)
}

/// Lightweight checkout pool of read-only [`IndexDb`] handles eliminating SQLite mutex contention.
pub(crate) struct IndexDbPool {
    path: PathBuf,
    idle: Mutex<Vec<IndexDb>>,
}

impl IndexDbPool {
    pub(super) fn with_initial(path: PathBuf, initial: IndexDb) -> Self {
        let mut idle = Vec::with_capacity(MAX_IDLE_DB_CONNS);
        idle.push(initial);
        Self {
            path,
            idle: Mutex::new(idle),
        }
    }

    pub(crate) fn checkout(self: &Arc<Self>) -> Result<PooledIndexDb> {
        let reused = self.idle.lock().ok().and_then(|mut guard| guard.pop());
        let db = match reused {
            Some(existing) => existing,
            None => IndexDb::open_readonly(&self.path)?,
        };
        Ok(PooledIndexDb {
            pool: Arc::clone(self),
            db: Some(db),
        })
    }
}

pub(crate) struct PooledIndexDb {
    pool: Arc<IndexDbPool>,
    db: Option<IndexDb>,
}

impl Deref for PooledIndexDb {
    type Target = IndexDb;

    fn deref(&self) -> &Self::Target {
        self.db.as_ref().expect("pooled IndexDb present until Drop")
    }
}

impl Drop for PooledIndexDb {
    fn drop(&mut self) {
        if let Some(db) = self.db.take()
            && let Ok(mut guard) = self.pool.idle.lock()
            && guard.len() < MAX_IDLE_DB_CONNS
        {
            guard.push(db);
        }
    }
}

pub(super) fn strip_braces_prefix(mut s: &str) -> &str {
    while s.starts_with('{') {
        let Some(end) = s.find('}') else {
            break;
        };
        s = s[end + 1..].trim_start();
    }
    s
}
