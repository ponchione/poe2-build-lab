use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::db::CoverageStatusCounts;

/// Options controlling `poe2lab ingest`.
#[derive(Debug, Clone, Default)]
pub struct IngestOptions {
    /// Override output SQLite DB path (defaults to `<workspace>/data/poe2.db`).
    pub db_path: Option<PathBuf>,
    /// Override overlay TOML path (defaults to `<workspace>/overlays/patch_1_0.toml`).
    pub overlay_path: Option<PathBuf>,
}

/// Structured report emitted by `poe2lab ingest --json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestReport {
    pub db_path: String,
    pub schema_version: String,
    pub ingested_at: String,
    pub timings_ms: IngestTimings,
    pub upstream: IngestUpstreamMeta,
    pub overlay: OverlaySummary,
    pub counts: IngestCounts,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestTimings {
    pub lua_dump_ms: u64,
    pub skilltree_parse_ms: u64,
    pub sqlite_build_ms: u64,
    pub total_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestUpstreamMeta {
    pub pob2_rev: String,
    pub skilltree_rev: String,
    pub luajit_rev: String,
    pub luautf8_rev: String,
    pub tree_version: String,
    pub pob2_version: String,
    pub luajit_version: String,
    pub data_json_sha256: String,
    pub mod_cache_entries: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlaySummary {
    pub path: String,
    pub sha256: String,
    pub total_entries: usize,
    pub applied: usize,
    pub superseded: usize,
    pub superseded_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestCounts {
    pub entities_total: usize,
    pub entities_by_kind: BTreeMap<String, usize>,
    pub passives: PassiveCounts,
    pub passive_edges: usize,
    pub playable_classes: usize,
    pub ascendancies: usize,
    pub gems: usize,
    pub supports: usize,
    pub skills: usize,
    pub uniques: usize,
    pub bases: usize,
    pub mods: usize,
    pub mods_by_category: BTreeMap<String, usize>,
    pub quest_rewards: usize,
    pub config_options: usize,
    pub inventory_slots: usize,
    #[serde(default)]
    pub world_areas: usize,
    pub coverage_total: usize,
    pub coverage_by_status: CoverageStatusCounts,
    pub coverage_by_kind: BTreeMap<String, CoverageStatusCounts>,
    pub fts_rows: usize,
}

/// Ground-truth passive tree counts matching `docs/SPEC.md` §2.3.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PassiveCounts {
    pub total_real: usize,
    pub class_overrides: usize,
    pub ascendancy_overrides: usize,
    pub skipped_missing_override_targets: usize,
    pub jewel_sockets: usize,
    pub notables: usize,
    pub keystones: usize,
    pub masteries: usize,
    pub generic_attributes: usize,
    pub unlock_constraints: usize,
    pub blighted: usize,
    pub anoint_recipes: usize,
    pub free_nodes: usize,
    pub variant_nodes: usize,
    pub multiple_choice_nodes: usize,
    pub multiple_choice_options: usize,
    pub dropped_root: usize,
    pub dropped_null_id: usize,
}

#[derive(Debug, Default)]
pub(super) struct IngestTally {
    pub(super) entities_by_kind: BTreeMap<String, usize>,
    pub(super) coverage_by_kind: BTreeMap<String, CoverageStatusCounts>,
    pub(super) passive_edges: usize,
    pub(super) fts_rows: usize,
}

impl IngestTally {
    pub(super) fn record_entity(&mut self, kind: &str) {
        if let Some(count) = self.entities_by_kind.get_mut(kind) {
            *count += 1;
        } else {
            self.entities_by_kind.insert(kind.to_string(), 1);
        }
    }

    pub(super) fn record_fts(&mut self) {
        self.fts_rows += 1;
    }

    pub(super) fn record_coverage(&mut self, kind: &str, status: &str) {
        let entry = if let Some(existing) = self.coverage_by_kind.get_mut(kind) {
            existing
        } else {
            self.coverage_by_kind.entry(kind.to_string()).or_default()
        };
        match status {
            "full" => entry.full += 1,
            "partial" => entry.partial += 1,
            "none" => entry.none += 1,
            _ => {}
        }
    }
}
