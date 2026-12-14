/// Current SQLite mechanics-index schema version stored in `meta.schema_version`.
pub const SCHEMA_VERSION: &str = "1";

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
];

/// SQLite + FTS5 core table definitions created prior to bulk ingest inserts.
pub const SCHEMA_TABLES_SQL: &str = r#"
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
pub const SCHEMA_INDEXES_SQL: &str = r#"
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
