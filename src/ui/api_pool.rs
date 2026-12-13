use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use anyhow::Result;
use axum::http::{HeaderMap, header};

use crate::db::IndexDb;

const MAX_IDLE_DB_CONNS: usize = 8;

pub(super) fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x00000100000001b3);
    }
    hash
}

fn fnv1a_feed_u64(hash: &mut u64, value: u64) {
    for b in value.to_le_bytes() {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(0x00000100000001b3);
    }
}

pub(super) fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|raw| {
            raw.split(',').any(|part| {
                let mut segs = part.split(';');
                let enc = segs.next().unwrap_or("").trim();
                enc.eq_ignore_ascii_case("gzip")
                    && !segs.any(|p| p.trim().eq_ignore_ascii_case("q=0"))
            })
        })
}

pub(super) fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    let Some(raw) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let target = etag.strip_prefix("W/").unwrap_or(etag);
    raw.split(',').any(|item| {
        let trimmed = item.trim();
        trimmed == "*" || trimmed.strip_prefix("W/").unwrap_or(trimmed) == target
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct FileSig {
    len: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
    #[cfg(unix)]
    ino: u64,
}

pub(super) fn file_sig(path: &Path) -> Option<FileSig> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let (mtime_secs, mtime_nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
    #[cfg(unix)]
    let ino = std::os::unix::fs::MetadataExt::ino(&meta);
    Some(FileSig {
        len: meta.len(),
        mtime_secs,
        mtime_nanos,
        #[cfg(unix)]
        ino,
    })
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
    let mut hash: u64 = 0xcbf29ce484222325;
    for (name, sig) in items {
        for &b in name.as_bytes() {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x00000100000001b3);
        }
        fnv1a_feed_u64(&mut hash, sig.len);
        fnv1a_feed_u64(&mut hash, sig.mtime_secs);
        fnv1a_feed_u64(&mut hash, u64::from(sig.mtime_nanos));
        #[cfg(unix)]
        fnv1a_feed_u64(&mut hash, sig.ino);
    }
    hash
}

pub(super) fn has_sibling_milestone_override(spec_path: &Path, milestone: &str) -> bool {
    let Some(parent) = spec_path.parent() else {
        return false;
    };
    let stem = spec_path.file_stem().and_then(|s| s.to_str());
    if let Some(s) = stem.filter(|s| !s.is_empty())
        && (parent.join(format!("{s}.{milestone}.toml")).is_file()
            || parent.join(format!("{s}.{milestone}.json")).is_file())
    {
        return true;
    }
    stem != Some("spec")
        && (parent.join(format!("spec.{milestone}.toml")).is_file()
            || parent.join(format!("spec.{milestone}.json")).is_file())
}

/// Lightweight checkout pool of read-only [`IndexDb`] handles eliminating SQLite mutex contention.
pub(super) struct IndexDbPool {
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

    pub(super) fn checkout(self: &Arc<Self>) -> Result<PooledIndexDb> {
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

pub(super) struct PooledIndexDb {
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
