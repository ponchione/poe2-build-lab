pub mod export_index;
mod export_index_load;
pub mod query;
mod query_extract;
mod query_types;
mod schema;
pub mod skill_types;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::config::WorkspacePaths;

pub use export_index::{ExportIndex, GemDbRecord, InventorySlotMapping, PassiveDbRecord};
pub use query::{
    CoverageLine, CoverageOverallStatus, NodeCoverageFlags, NodeFlags, NodeInspection,
    NodeMatchRef, NodeNeighbor, NodeOverrideSummary, NodeVariantInfo, OverrideBaseInfo, QueryHit,
    QueryOptions, QueryResponse, ResolvedClassScope, UnlockConstraintInfo, UnlockRequirementNode,
    build_fts5_match_expr, normalize_entity_kind, summarize_coverage,
};
pub use schema::*;
pub use skill_types::{does_type_expression_match, matches_support_type_rules};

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
        conn.execute_batch(
            "PRAGMA query_only = ON;\n\
             PRAGMA temp_store = MEMORY;\n\
             PRAGMA cache_size = -32000;\n\
             PRAGMA mmap_size = 67108864;\n",
        )
        .context("failed to configure SQLite read-only pragmas")?;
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

    /// Creates a brand-new database at `path` initialized with [`SCHEMA_TABLES_SQL`] and fast
    /// bulk-insert pragmas (for writing into a temporary file before atomic rename).
    pub fn create_fresh_for_ingest(path: &Path) -> Result<Self> {
        if path.exists() {
            std::fs::remove_file(path)
                .with_context(|| format!("failed to remove stale temp db {}", path.display()))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed to create temp index db {}", path.display()))?;
        conn.execute_batch(
            "PRAGMA page_size = 8192;\n\
             PRAGMA journal_mode = OFF;\n\
             PRAGMA synchronous = OFF;\n\
             PRAGMA locking_mode = EXCLUSIVE;\n\
             PRAGMA temp_store = MEMORY;\n\
             PRAGMA cache_size = -64000;\n",
        )
        .context("failed to configure SQLite ingest pragmas")?;
        conn.execute_batch(SCHEMA_TABLES_SQL)
            .context("failed to initialize poe2.db SQLite + FTS5 tables")?;
        Ok(Self { conn })
    }

    /// Creates all secondary indexes after bulk inserts have completed.
    pub fn create_secondary_indexes(&self) -> Result<()> {
        self.conn
            .execute_batch(SCHEMA_INDEXES_SQL)
            .context("failed to create poe2.db secondary indexes")
    }

    /// Finalizes a freshly built database before closing and renaming into place, ensuring
    /// secondary indexes exist, FTS5 is optimized, locking/journal modes are reset, and
    /// query statistics are up to date.
    pub fn finalize_for_rename(self) -> Result<()> {
        let needs_cov_backfill: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM coverage) \
             AND NOT EXISTS(SELECT 1 FROM entities WHERE cov_full > 0 OR cov_partial > 0 OR cov_none > 0)",
            [],
            |r| Ok(r.get::<_, i64>(0)? != 0),
        )?;
        if needs_cov_backfill {
            self.conn.execute_batch(
                "UPDATE entities SET \
                    cov_full = COALESCE((SELECT COUNT(*) FROM coverage c WHERE c.kind = entities.kind AND c.id = entities.id AND c.scope = entities.scope AND c.status = 'full'), 0), \
                    cov_partial = COALESCE((SELECT COUNT(*) FROM coverage c WHERE c.kind = entities.kind AND c.id = entities.id AND c.scope = entities.scope AND c.status = 'partial'), 0), \
                    cov_none = COALESCE((SELECT COUNT(*) FROM coverage c WHERE c.kind = entities.kind AND c.id = entities.id AND c.scope = entities.scope AND c.status = 'none'), 0);",
            )?;
        }
        self.create_secondary_indexes()?;
        self.conn
            .execute_batch(
                "INSERT INTO search_fts(search_fts) VALUES('optimize');\n\
                 ANALYZE;\n\
                 PRAGMA locking_mode = NORMAL;\n\
                 PRAGMA journal_mode = DELETE;\n\
                 PRAGMA optimize;\n",
            )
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
            .prepare_cached("SELECT key, value FROM meta ORDER BY key")?;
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
        let mut stmt = self.conn.prepare_cached(
            "SELECT kind, id, name, scope, json FROM entities WHERE kind = ?1 AND id = ?2 AND scope = ?3",
        )?;
        let row = stmt
            .query_row(params![kind, id, scope], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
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
        let mut stmt = self.conn.prepare_cached(
            "SELECT to_id AS neighbor FROM passive_edges WHERE from_id = ?1 \
             UNION ALL \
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
        let mut stmt = self.conn.prepare_cached(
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

    pub fn count_fts_rows(&self) -> Result<usize> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT COUNT(*) FROM search_fts")?;
        let count: i64 = stmt.query_row([], |r| r.get(0))?;
        Ok(count as usize)
    }

    pub fn count_entities_by_kind(&self) -> Result<BTreeMap<String, usize>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT kind, COUNT(*) FROM entities GROUP BY kind ORDER BY kind")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        let mut out = BTreeMap::new();
        for row in rows {
            let (kind, n) = row?;
            out.insert(kind, n as usize);
        }
        Ok(out)
    }

    pub fn count_coverage_by_kind(&self) -> Result<BTreeMap<String, CoverageStatusCounts>> {
        let mut stmt = self.conn.prepare_cached(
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
        let conn = db.connection();
        conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            params!["schema_version", SCHEMA_VERSION],
        )
        .expect("insert meta");
        conn.execute(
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
        conn.execute(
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
        assert!(
            conn.execute(
                "INSERT INTO passive_edges (from_id, to_id) VALUES (35653, 35653)",
                []
            )
            .is_err()
        );
        assert!(
            conn.execute(
                "INSERT INTO passive_edges (from_id, to_id) VALUES (200, 100)",
                []
            )
            .is_err()
        );
        conn.execute(
            "INSERT INTO passive_edges (from_id, to_id) VALUES (100, 200)",
            [],
        )
        .expect("edge1");
        conn.execute(
            "INSERT INTO passive_edges (from_id, to_id) VALUES (50, 100)",
            [],
        )
        .expect("edge2");
        assert!(conn.execute("INSERT INTO coverage (kind, id, scope, line, status) VALUES ('passive', '1', '', 'x', 'invalid')", []).is_err());
        db.finalize_for_rename().expect("finalize");

        let ro = IndexDb::open_readonly(&db_path).expect("open readonly");
        assert_eq!(ro.passive_neighbors(100).expect("neighbors"), vec![50, 200]);
        assert_eq!(ro.passive_neighbors(200).expect("neighbors"), vec![100]);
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
        let missing_path = dir.path().join("missing_version.db");
        IndexDb::create_fresh_for_ingest(&missing_path)
            .expect("create db")
            .finalize_for_rename()
            .expect("finalize");
        let err = IndexDb::open_readonly(&missing_path)
            .err()
            .expect("missing")
            .to_string();
        assert!(err.contains("schema_version"), "got: {err}");

        let wrong_path = dir.path().join("wrong_version.db");
        let db_wrong = IndexDb::create_fresh_for_ingest(&wrong_path).expect("create db");
        db_wrong
            .connection()
            .execute(
                "INSERT INTO meta (key, value) VALUES ('schema_version', '999')",
                [],
            )
            .expect("insert wrong");
        db_wrong.finalize_for_rename().expect("finalize");
        let err = IndexDb::open_readonly(&wrong_path)
            .err()
            .expect("wrong")
            .to_string();
        assert!(
            err.contains("999") && err.contains(SCHEMA_VERSION),
            "got: {err}"
        );
    }
}
