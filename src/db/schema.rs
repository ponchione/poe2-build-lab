use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

/// File-identity stamp for a read-only SQLite database, used to key process-wide caches without
/// running `PRAGMA query_only` or `stat()` on every cache lookup.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DbCacheKey {
    pub path: String,
    pub file_len: u64,
    pub mtime_nanos: u128,
}

type DbCacheEntry<T> = Option<(DbCacheKey, Arc<T>)>;

/// Process-wide cache slot keyed by [`DbCacheKey`] for read-only [`super::IndexDb`] tables.
pub struct ReadonlyDbCache<T>(OnceLock<Mutex<DbCacheEntry<T>>>);

impl<T> ReadonlyDbCache<T> {
    pub const fn new() -> Self {
        Self(OnceLock::new())
    }

    pub fn get_or_load(
        &self,
        db: &super::IndexDb,
        load: impl FnOnce(&super::IndexDb) -> anyhow::Result<T>,
    ) -> anyhow::Result<Arc<T>> {
        let Some(key) = db.readonly_cache_key() else {
            return Ok(Arc::new(load(db)?));
        };
        let lock = self.0.get_or_init(|| Mutex::new(None));
        if let Ok(guard) = lock.lock()
            && let Some((cached_key, val)) = guard.as_ref()
            && cached_key == key
        {
            return Ok(Arc::clone(val));
        }
        let val = Arc::new(load(db)?);
        if let Ok(mut guard) = lock.lock() {
            *guard = Some((key.clone(), Arc::clone(&val)));
        }
        Ok(val)
    }
}

impl<T> Default for ReadonlyDbCache<T> {
    fn default() -> Self {
        Self::new()
    }
}

pub(super) fn validate_schema_version(
    conn: &rusqlite::Connection,
    path: &Path,
) -> anyhow::Result<()> {
    use anyhow::{Context, bail};
    use rusqlite::OptionalExtension;
    let version: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .optional()
        .with_context(|| {
            format!(
                "index database {} is missing a valid `meta` table; rebuild with `poe2lab ingest`",
                path.display()
            )
        })?;
    match version.as_deref() {
        Some(v) if v == SCHEMA_VERSION => Ok(()),
        Some(other) => bail!(
            "index database {} has unsupported meta.schema_version '{}' (expected '{}'); rebuild with `poe2lab ingest`",
            path.display(),
            other,
            SCHEMA_VERSION
        ),
        None => bail!(
            "index database {} is missing meta.schema_version (expected '{}'); rebuild with `poe2lab ingest`",
            path.display(),
            SCHEMA_VERSION
        ),
    }
}

pub(super) fn compute_readonly_cache_key(path: &Path) -> Option<DbCacheKey> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some(DbCacheKey {
        path: path.to_string_lossy().into_owned(),
        file_len: meta.len(),
        mtime_nanos,
    })
}

/// Current SQLite mechanics-index schema version stored in `meta.schema_version`.
pub const SCHEMA_VERSION: &str = "2";

pub const ENTITY_FLAG_KEYSTONE: i64 = 1 << 0;
pub const ENTITY_FLAG_NOTABLE: i64 = 1 << 1;
pub const ENTITY_FLAG_MASTERY: i64 = 1 << 2;
pub const ENTITY_FLAG_STATLESS_MASTERY: i64 = 1 << 3;
pub const ENTITY_FLAG_HAS_RECIPE: i64 = 1 << 4;
pub const ENTITY_FLAG_JEWEL_SOCKET: i64 = 1 << 5;
pub const ENTITY_FLAG_ASCENDANCY: i64 = 1 << 6;
pub const ENTITY_FLAG_BLANK_PLACEHOLDER: i64 = 1 << 7;
pub const ENTITY_FLAG_META_GEM: i64 = 1 << 8;
pub const ENTITY_FLAG_LINEAGE: i64 = 1 << 9;
pub const ENTITY_FLAG_HIDDEN: i64 = 1 << 10;
pub const ENTITY_FLAG_PROSPEROS_COIN_BASE: i64 = 1 << 11;
pub const ENTITY_FLAG_ASCENDANCY_START: i64 = 1 << 12;

/// All recognized `entities.kind` values in `data/poe2.db`.
pub const VALID_ENTITY_KINDS: &[&str] = &[
    "gem",
    "support",
    "skill",
    "unique",
    "base",
    "mod",
    "passive",
    "ascendancy",
    "quest_reward",
    "inventory_slot",
    "config_option",
    "world_area",
];

/// SQLite + FTS5 core table definitions created prior to bulk ingest inserts.
pub(super) const SCHEMA_TABLES_SQL: &str = r#"
CREATE TABLE meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE entities (
    kind TEXT NOT NULL,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    scope TEXT NOT NULL DEFAULT '',
    json TEXT NOT NULL,
    rank_tier INTEGER NOT NULL DEFAULT 2,
    flags INTEGER NOT NULL DEFAULT 0,
    pob_id TEXT NOT NULL DEFAULT '',
    full_name TEXT NOT NULL DEFAULT '',
    ascendancy_id TEXT NOT NULL DEFAULT '',
    cov_full INTEGER NOT NULL DEFAULT 0,
    cov_partial INTEGER NOT NULL DEFAULT 0,
    cov_none INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (kind, id, scope)
);

CREATE TABLE passive_edges (
    from_id INTEGER NOT NULL,
    to_id INTEGER NOT NULL,
    PRIMARY KEY (from_id, to_id),
    CHECK (from_id < to_id)
);

CREATE TABLE coverage (
    kind TEXT NOT NULL,
    id TEXT NOT NULL,
    scope TEXT NOT NULL DEFAULT '',
    line TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('full', 'partial', 'none'))
);

CREATE VIRTUAL TABLE search_fts USING fts5(
    kind UNINDEXED,
    id UNINDEXED,
    scope UNINDEXED,
    name,
    tags,
    body,
    tokenize = 'unicode61 remove_diacritics 2'
);
"#;

/// Secondary indexes created after bulk ingest inserts for fast build times and query speed.
pub(super) const SCHEMA_INDEXES_SQL: &str = r#"
CREATE INDEX IF NOT EXISTS idx_entities_kind_name ON entities(kind, name COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_entities_kind_scope ON entities(kind, scope);
CREATE INDEX IF NOT EXISTS idx_entities_id_nocase ON entities(id COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_entities_kind_pob_id ON entities(kind, pob_id) WHERE pob_id != '';
CREATE INDEX IF NOT EXISTS idx_entities_passive_recipe ON entities(kind, scope, id) WHERE kind = 'passive' AND scope = '' AND (flags & 16) != 0;
CREATE INDEX IF NOT EXISTS idx_entities_kind_scope_flags ON entities(kind, scope, flags);
CREATE INDEX IF NOT EXISTS idx_passive_edges_to ON passive_edges(to_id);
CREATE INDEX IF NOT EXISTS idx_coverage_entity ON coverage(kind, id, scope, status);
CREATE INDEX IF NOT EXISTS idx_coverage_kind_status ON coverage(kind, status);
"#;
