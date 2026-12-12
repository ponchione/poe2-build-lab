pub mod query;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::config::WorkspacePaths;

pub use query::{
    CoverageLine, CoverageOverallStatus, NodeCoverageFlags, NodeFlags, NodeInspection,
    NodeMatchRef, NodeNeighbor, NodeOverrideSummary, NodeVariantInfo, OverrideBaseInfo, QueryHit,
    QueryOptions, QueryResponse, ResolvedClassScope, UnlockConstraintInfo, UnlockRequirementNode,
    build_fts5_match_expr, normalize_entity_kind, summarize_coverage,
};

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

/// SQLite + FTS5 schema definition (§6.9).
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

CREATE INDEX idx_entities_kind ON entities(kind);
CREATE INDEX idx_entities_kind_name ON entities(kind, name COLLATE NOCASE);
CREATE INDEX idx_entities_kind_scope ON entities(kind, scope);

CREATE TABLE passive_edges (
    from_id INTEGER NOT NULL,
    to_id INTEGER NOT NULL,
    PRIMARY KEY (from_id, to_id),
    CHECK (from_id < to_id)
);

CREATE INDEX idx_passive_edges_to ON passive_edges(to_id);

CREATE TABLE coverage (
    kind TEXT NOT NULL,
    id TEXT NOT NULL,
    scope TEXT NOT NULL DEFAULT '',
    line TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('full', 'partial', 'none'))
);

CREATE INDEX idx_coverage_entity ON coverage(kind, id, scope);
CREATE INDEX idx_coverage_kind_status ON coverage(kind, status);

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

pub fn default_db_path(paths: &WorkspacePaths) -> PathBuf {
    paths.root.join("data").join("poe2.db")
}

pub fn default_overlay_path(paths: &WorkspacePaths) -> PathBuf {
    paths.root.join("overlays").join("patch_1_0.toml")
}

pub fn dump_script_path(paths: &WorkspacePaths) -> PathBuf {
    paths.root.join("lua").join("dump_gamedata.lua")
}

pub fn skilltree_data_path(paths: &WorkspacePaths) -> PathBuf {
    paths.skilltree_dir().join("data.json")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EntityRow {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub scope: String,
    pub json: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoverageRow {
    pub kind: String,
    pub id: String,
    pub scope: String,
    pub line: String,
    pub status: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoverageStatusCounts {
    pub full: usize,
    pub partial: usize,
    pub none: usize,
}

impl CoverageStatusCounts {
    pub fn total(&self) -> usize {
        self.full + self.partial + self.none
    }
}

/// Handle over a `data/poe2.db` SQLite + FTS5 mechanics index.
pub struct IndexDb {
    conn: Connection,
}

impl IndexDb {
    /// Opens an existing mechanics index database in read-only mode and verifies
    /// `meta.schema_version` matches [`SCHEMA_VERSION`] (L1).
    pub fn open_readonly(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("failed to open index database {}", path.display()))?;
        let db = Self { conn };
        db.validate_schema_version(path)?;
        Ok(db)
    }

    fn validate_schema_version(&self, path: &Path) -> Result<()> {
        let version: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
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

    /// Opens an existing (or new) mechanics index database in read-write mode.
    pub fn open_readwrite(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open index database {}", path.display()))?;
        Ok(Self { conn })
    }

    /// Creates a brand-new database at `path` initialized with [`SCHEMA_SQL`] and fast
    /// bulk-insert pragmas (for writing into a temporary file before atomic rename).
    pub fn create_fresh_for_ingest(path: &Path) -> Result<Self> {
        if path.exists() {
            std::fs::remove_file(path)
                .with_context(|| format!("failed to remove stale temp db {}", path.display()))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed to create temp index db {}", path.display()))?;
        conn.execute_batch(
            "PRAGMA journal_mode = OFF;\n\
             PRAGMA synchronous = OFF;\n\
             PRAGMA temp_store = MEMORY;\n\
             PRAGMA cache_size = -64000;\n",
        )
        .context("failed to configure SQLite ingest pragmas")?;
        conn.execute_batch(SCHEMA_SQL)
            .context("failed to initialize poe2.db SQLite + FTS5 schema")?;
        Ok(Self { conn })
    }

    /// Finalizes a freshly built database before closing and renaming into place, ensuring
    /// DELETE journal mode (no stray `-wal`/`-shm` sidecar files) and updated query stats.
    pub fn finalize_for_rename(self) -> Result<()> {
        self.conn
            .execute_batch("PRAGMA journal_mode = DELETE;\nPRAGMA optimize;\n")
            .context("failed to finalize SQLite database prior to atomic rename")?;
        self.conn
            .close()
            .map_err(|(_, err)| anyhow::anyhow!("failed to close SQLite database: {err}"))?;
        Ok(())
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    pub fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    pub fn read_meta(&self) -> Result<BTreeMap<String, String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT key, value FROM meta ORDER BY key")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut out = BTreeMap::new();
        for row in rows {
            let (k, v) = row?;
            out.insert(k, v);
        }
        Ok(out)
    }

    pub fn get_entity(&self, kind: &str, id: &str, scope: &str) -> Result<Option<EntityRow>> {
        let row = self
            .conn
            .query_row(
                "SELECT kind, id, name, scope, json FROM entities WHERE kind = ?1 AND id = ?2 AND scope = ?3",
                params![kind, id, scope],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                },
            )
            .optional()?;
        match row {
            Some((kind, id, name, scope, json_str)) => {
                let json: serde_json::Value = serde_json::from_str(&json_str)
                    .with_context(|| format!("invalid JSON payload for {kind}:{id}:{scope}"))?;
                Ok(Some(EntityRow {
                    kind,
                    id,
                    name,
                    scope,
                    json,
                }))
            }
            None => Ok(None),
        }
    }

    /// Returns all sorted neighbor node IDs for `node_id` from the undirected `passive_edges` table.
    pub fn passive_neighbors(&self, node_id: u32) -> Result<Vec<u32>> {
        let mut stmt = self.conn.prepare(
            "SELECT to_id AS neighbor FROM passive_edges WHERE from_id = ?1 \
             UNION \
             SELECT from_id AS neighbor FROM passive_edges WHERE to_id = ?1 \
             ORDER BY neighbor",
        )?;
        let rows = stmt.query_map(params![node_id], |row| row.get::<_, u32>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Returns coverage lines recorded for an entity `(kind, id, scope)`.
    pub fn entity_coverage(&self, kind: &str, id: &str, scope: &str) -> Result<Vec<CoverageRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT kind, id, scope, line, status FROM coverage \
             WHERE kind = ?1 AND id = ?2 AND scope = ?3 \
             ORDER BY rowid",
        )?;
        let rows = stmt.query_map(params![kind, id, scope], |r| {
            Ok(CoverageRow {
                kind: r.get(0)?,
                id: r.get(1)?,
                scope: r.get(2)?,
                line: r.get(3)?,
                status: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn count_passive_edges(&self) -> Result<usize> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM passive_edges", [], |r| r.get(0))?;
        Ok(count as usize)
    }

    pub fn count_fts_rows(&self) -> Result<usize> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM search_fts", [], |r| r.get(0))?;
        Ok(count as usize)
    }

    pub fn count_entities_by_kind(&self) -> Result<BTreeMap<String, usize>> {
        let mut stmt = self
            .conn
            .prepare("SELECT kind, COUNT(*) FROM entities GROUP BY kind ORDER BY kind")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        let mut out = BTreeMap::new();
        for row in rows {
            let (kind, n) = row?;
            out.insert(kind, n as usize);
        }
        Ok(out)
    }

    pub fn count_coverage_by_kind(&self) -> Result<BTreeMap<String, CoverageStatusCounts>> {
        let mut stmt = self.conn.prepare(
            "SELECT kind, status, COUNT(*) FROM coverage GROUP BY kind, status ORDER BY kind",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)? as usize,
            ))
        })?;
        let mut out: BTreeMap<String, CoverageStatusCounts> = BTreeMap::new();
        for row in rows {
            let (kind, status, n) = row?;
            let entry = out.entry(kind).or_default();
            match status.as_str() {
                "full" => entry.full += n,
                "partial" => entry.partial += n,
                "none" => entry.none += n,
                _ => {}
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn schema_creates_fts5_and_constraints_work() {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("test.db");
        let db = IndexDb::create_fresh_for_ingest(&db_path).expect("create schema");

        db.connection()
            .execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)",
                params!["schema_version", SCHEMA_VERSION],
            )
            .expect("insert meta");

        db.connection()
            .execute(
                "INSERT INTO entities (kind, id, name, scope, json) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    "gem",
                    "Metadata/Items/Gem/SkillGemFireball",
                    "Fireball",
                    "",
                    r#"{"name":"Fireball"}"#
                ],
            )
            .expect("insert entity");

        db.connection()
            .execute(
                "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    "gem",
                    "Metadata/Items/Gem/SkillGemFireball",
                    "",
                    "Fireball",
                    "fire spell projectile",
                    "Unleashes a ball of fire that explodes on impact"
                ],
            )
            .expect("insert fts");

        // Self-loop or inverted edge violates CHECK (from_id < to_id).
        assert!(
            db.connection()
                .execute(
                    "INSERT INTO passive_edges (from_id, to_id) VALUES (35653, 35653)",
                    []
                )
                .is_err()
        );
        assert!(
            db.connection()
                .execute(
                    "INSERT INTO passive_edges (from_id, to_id) VALUES (200, 100)",
                    []
                )
                .is_err()
        );

        db.connection()
            .execute(
                "INSERT INTO passive_edges (from_id, to_id) VALUES (100, 200)",
                [],
            )
            .expect("insert valid edge");
        db.connection()
            .execute(
                "INSERT INTO passive_edges (from_id, to_id) VALUES (50, 100)",
                [],
            )
            .expect("insert valid edge 2");

        // Invalid coverage status violates CHECK.
        assert!(
            db.connection()
                .execute(
                    "INSERT INTO coverage (kind, id, scope, line, status) VALUES ('passive', '1', '', 'x', 'invalid')",
                    []
                )
                .is_err()
        );

        db.finalize_for_rename().expect("finalize");

        let ro = IndexDb::open_readonly(&db_path).expect("open readonly");
        assert_eq!(ro.passive_neighbors(100).expect("neighbors"), vec![50, 200]);
        assert_eq!(ro.passive_neighbors(200).expect("neighbors"), vec![100]);

        // Verify FTS5 MATCH works with UNINDEXED filter columns.
        let hit: String = ro
            .connection()
            .query_row(
                "SELECT id FROM search_fts WHERE search_fts MATCH 'fireball' AND kind = 'gem'",
                [],
                |r| r.get(0),
            )
            .expect("fts query");
        assert_eq!(hit, "Metadata/Items/Gem/SkillGemFireball");
    }

    #[test]
    fn open_readonly_validates_meta_schema_version() {
        let dir = tempdir().expect("tempdir");

        // 1. Missing schema_version row must be rejected.
        let missing_path = dir.path().join("missing_version.db");
        let db_missing = IndexDb::create_fresh_for_ingest(&missing_path).expect("create db");
        db_missing.finalize_for_rename().expect("finalize");
        let err = IndexDb::open_readonly(&missing_path)
            .err()
            .expect("missing schema_version must error")
            .to_string();
        assert!(
            err.contains("schema_version"),
            "expected schema_version error, got: {err}"
        );

        // 2. Wrong schema_version must be rejected.
        let wrong_path = dir.path().join("wrong_version.db");
        let db_wrong = IndexDb::create_fresh_for_ingest(&wrong_path).expect("create db");
        db_wrong
            .connection()
            .execute(
                "INSERT INTO meta (key, value) VALUES ('schema_version', '999')",
                [],
            )
            .expect("insert wrong schema_version");
        db_wrong.finalize_for_rename().expect("finalize");
        let err = IndexDb::open_readonly(&wrong_path)
            .err()
            .expect("wrong schema_version must error")
            .to_string();
        assert!(
            err.contains("999") && err.contains(SCHEMA_VERSION),
            "expected mismatch details, got: {err}"
        );
    }
}
