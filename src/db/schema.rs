/// Current SQLite mechanics-index schema version stored in `meta.schema_version`.
pub const SCHEMA_VERSION: &str = "1";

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
CREATE INDEX IF NOT EXISTS idx_passive_edges_to ON passive_edges(to_id);
CREATE INDEX IF NOT EXISTS idx_coverage_entity ON coverage(kind, id, scope, status);
CREATE INDEX IF NOT EXISTS idx_coverage_kind_status ON coverage(kind, status);
"#;

/// Complete SQLite + FTS5 schema definition (§6.9).
///
/// Notes:
/// - `passive_edges` stores the cleaned undirected (symmetric) passive graph from
///   `vendor/poe2-skilltree-export/data.json` normalized with `from_id < to_id`, matching
///   PoB2's `spec.nodes[*].linked` (5,695 edges at the locked 1.0 pin).
/// - `coverage` includes `scope` (defaulting to `""`) so class-overridden passives
///   (e.g. `scope = "Shadow"`, `"Witch3b"`), variant options (`scope = "variant:<id>"`),
///   and mod categories (`scope = "Item"`, `"Flask"`, `"Charm"`, ...) never collide.
/// - `search_fts` indexes `(name, tags, body)` with `kind`, `id`, and `scope` stored as
///   `UNINDEXED` filter/join columns so BM25 ranks purely on entity text.
pub const SCHEMA_SQL: &str = r#"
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
    PRIMARY KEY (kind, id, scope)
);

CREATE INDEX IF NOT EXISTS idx_entities_kind_name ON entities(kind, name COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_entities_kind_scope ON entities(kind, scope);

CREATE TABLE passive_edges (
    from_id INTEGER NOT NULL,
    to_id INTEGER NOT NULL,
    PRIMARY KEY (from_id, to_id),
    CHECK (from_id < to_id)
);

CREATE INDEX IF NOT EXISTS idx_passive_edges_to ON passive_edges(to_id);

CREATE TABLE coverage (
    kind TEXT NOT NULL,
    id TEXT NOT NULL,
    scope TEXT NOT NULL DEFAULT '',
    line TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('full', 'partial', 'none'))
);

CREATE INDEX IF NOT EXISTS idx_coverage_entity ON coverage(kind, id, scope, status);
CREATE INDEX IF NOT EXISTS idx_coverage_kind_status ON coverage(kind, status);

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
