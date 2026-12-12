use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::config::WorkspacePaths;
use crate::db::{
    CoverageStatusCounts, IndexDb, SCHEMA_VERSION, VALID_ENTITY_KINDS, default_db_path,
    default_overlay_path, dump_script_path, skilltree_data_path,
};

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

// ---------------------------------------------------------------------------
// Curated overlay schema (`overlays/patch_1_0.toml`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayFile {
    pub schema_version: u32,
    pub target_patch: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub entities: Vec<OverlayEntity>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayEntity {
    pub kind: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub scope: String,
    pub source_url: String,
    pub verified_on: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub body: Option<String>,
    pub payload: toml::Value,
    #[serde(default)]
    pub coverage: Vec<OverlayCoverageLine>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayCoverageLine {
    pub line: String,
    pub status: String,
}

impl OverlayFile {
    pub fn load_and_validate(path: &Path) -> Result<(Self, String)> {
        let bytes = fs::read(path)
            .with_context(|| format!("failed to read overlay file {}", path.display()))?;
        let sha256 = sha256_hex(&bytes);
        let text = String::from_utf8(bytes)
            .with_context(|| format!("overlay file {} is not valid UTF-8", path.display()))?;
        let parsed: Self = toml::from_str(&text)
            .with_context(|| format!("failed to parse overlay TOML {}", path.display()))?;
        parsed.validate()?;
        Ok((parsed, sha256))
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != 1 {
            bail!(
                "unsupported overlay schema_version {} (expected 1)",
                self.schema_version
            );
        }
        if self.target_patch.trim().is_empty() {
            bail!("overlay target_patch must not be empty");
        }
        let mut seen_keys: BTreeSet<(&str, &str, &str)> = BTreeSet::new();
        let mut seen_single_scope_keys: BTreeSet<(&str, &str)> = BTreeSet::new();
        for (idx, ent) in self.entities.iter().enumerate() {
            if !VALID_ENTITY_KINDS.contains(&ent.kind.as_str()) {
                bail!(
                    "overlay entity #{idx} has invalid kind '{}' (expected one of {:?})",
                    ent.kind,
                    VALID_ENTITY_KINDS
                );
            }
            if ent.id.trim().is_empty() {
                bail!("overlay entity #{idx} has empty id");
            }
            if ent.name.trim().is_empty() {
                bail!("overlay entity #{idx} ({}:{}) has empty name", ent.kind, ent.id);
            }
            if !seen_keys.insert((ent.kind.as_str(), ent.id.as_str(), ent.scope.as_str())) {
                bail!(
                    "overlay entity #{idx} has duplicate key ({}:{}:scope={:?})",
                    ent.kind,
                    ent.id,
                    ent.scope
                );
            }
            if is_single_scope_overlay_kind(&ent.kind)
                && !seen_single_scope_keys.insert((ent.kind.as_str(), ent.id.as_str()))
            {
                bail!(
                    "overlay entity #{idx} duplicates single-scope entity ({}:{})",
                    ent.kind,
                    ent.id
                );
            }
            if !is_valid_http_url(&ent.source_url) {
                bail!(
                    "overlay entity #{idx} ({}:{}) must specify an http(s) source_url, got '{}'",
                    ent.kind,
                    ent.id,
                    ent.source_url
                );
            }
            if !is_iso_date(&ent.verified_on) {
                bail!(
                    "overlay entity #{idx} ({}:{}) must specify a valid calendar date verified_on as YYYY-MM-DD, got '{}'",
                    ent.kind,
                    ent.id,
                    ent.verified_on
                );
            }
            if !ent.payload.is_table() {
                bail!(
                    "overlay entity #{idx} ({}:{}) payload must be a TOML table",
                    ent.kind,
                    ent.id
                );
            }
            for cov in &ent.coverage {
                if !matches!(cov.status.as_str(), "full" | "partial" | "none") {
                    bail!(
                        "overlay entity #{idx} ({}:{}) has invalid coverage status '{}'",
                        ent.kind,
                        ent.id,
                        cov.status
                    );
                }
            }
        }
        Ok(())
    }
}

fn is_single_scope_overlay_kind(kind: &str) -> bool {
    matches!(
        kind,
        "gem" | "support" | "skill" | "unique" | "base" | "inventory_slot"
    )
}

fn is_valid_http_url(s: &str) -> bool {
    let rest = if let Some(r) = s.strip_prefix("https://") {
        r
    } else if let Some(r) = s.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty() && !host.chars().any(char::is_whitespace)
}

fn is_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    if !(b.len() == 10
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit))
    {
        return false;
    }
    let Ok(year) = s[0..4].parse::<u32>() else {
        return false;
    };
    let Ok(month) = s[5..7].parse::<u32>() else {
        return false;
    };
    let Ok(day) = s[8..10].parse::<u32>() else {
        return false;
    };
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || day == 0 {
        return false;
    }
    let is_leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap {
                29
            } else {
                28
            }
        }
        _ => return false,
    };
    day <= max_day
}

// ---------------------------------------------------------------------------
// Lua gamedata dump JSON structures (`lua/dump_gamedata.lua`)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct LuaGamedataDump {
    meta: LuaDumpMeta,
    gems: Vec<LuaGemEntry>,
    skills: Vec<LuaSkillEntry>,
    uniques: Vec<LuaUniqueEntry>,
    bases: Vec<LuaBaseEntry>,
    mods: Vec<LuaModEntry>,
    quest_rewards: Vec<LuaQuestRewardEntry>,
    config_options: Vec<LuaConfigOptionEntry>,
    inventory_slots: Vec<LuaInventorySlotEntry>,
    tree: LuaTreeDump,
}

#[derive(Debug, Deserialize)]
struct LuaDumpMeta {
    tree_version: String,
    pob2_version: String,
    luajit_version: String,
    mod_cache_entries: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LuaCoverageLine {
    line: String,
    status: String,
    #[serde(default)]
    extra: Option<String>,
    #[serde(default)]
    stat: Option<String>,
    #[serde(default)]
    stat_set: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct LuaStatSet {
    #[serde(default)]
    granted_effect_id: Option<String>,
    #[serde(default)]
    label: String,
    #[serde(default)]
    stat_description_scope: Option<String>,
    #[serde(default)]
    base_flags: Vec<String>,
    #[serde(default)]
    stats: Vec<String>,
    #[serde(default)]
    constant_stats: Vec<JsonValue>,
    #[serde(default)]
    described_lines: Vec<String>,
    #[serde(default)]
    describe_error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct LuaGrantedEffectSummary {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    is_support: bool,
    #[serde(default)]
    skill_types: Vec<String>,
    #[serde(default)]
    minion_skill_types: Vec<String>,
    #[serde(default)]
    require_skill_types: Vec<String>,
    #[serde(default)]
    exclude_skill_types: Vec<String>,
    #[serde(default)]
    add_skill_types: Vec<String>,
    #[serde(default)]
    ignore_minion_types: bool,
    #[serde(default)]
    support_gems_only: bool,
    #[serde(default)]
    cannot_be_supported: bool,
    #[serde(default)]
    is_trigger: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct LuaGemEntry {
    id: String,
    pob_id: String,
    #[serde(default)]
    variant_id: Option<String>,
    #[serde(default)]
    granted_effect_id: Option<String>,
    #[serde(default)]
    additional_granted_effect_ids: Vec<String>,
    name: String,
    #[serde(default)]
    base_type_name: Option<String>,
    #[serde(default)]
    gem_type: Option<String>,
    #[serde(default)]
    gem_family: Option<String>,
    #[serde(default)]
    tier: Option<f64>,
    is_support: bool,
    #[serde(default)]
    req_str: f64,
    #[serde(default)]
    req_dex: f64,
    #[serde(default)]
    req_int: f64,
    #[serde(default)]
    natural_max_level: u32,
    #[serde(default)]
    tag_string: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    color: Option<u32>,
    #[serde(default)]
    cast_time: Option<f64>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    additional_descriptions: Vec<String>,
    #[serde(default)]
    skill_types: Vec<String>,
    #[serde(default)]
    minion_skill_types: Vec<String>,
    #[serde(default)]
    require_skill_types: Vec<String>,
    #[serde(default)]
    exclude_skill_types: Vec<String>,
    #[serde(default)]
    add_skill_types: Vec<String>,
    #[serde(default)]
    ignore_minion_types: bool,
    #[serde(default)]
    support_gems_only: bool,
    #[serde(default)]
    cannot_be_supported: bool,
    #[serde(default)]
    is_trigger: bool,
    #[serde(default)]
    granted_effects: Vec<LuaGrantedEffectSummary>,
    #[serde(default)]
    levels_count: usize,
    #[serde(default)]
    default_level: usize,
    #[serde(default)]
    level_1: Option<JsonValue>,
    #[serde(default)]
    level_max: Option<JsonValue>,
    #[serde(default)]
    stat_sets: Vec<LuaStatSet>,
    #[serde(default)]
    coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Serialize, Deserialize)]
struct LuaSkillEntry {
    id: String,
    name: String,
    is_support: bool,
    #[serde(default)]
    from_item: bool,
    #[serde(default)]
    color: Option<u32>,
    #[serde(default)]
    cast_time: Option<f64>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    gem_family: Vec<String>,
    #[serde(default)]
    skill_types: Vec<String>,
    #[serde(default)]
    minion_skill_types: Vec<String>,
    #[serde(default)]
    require_skill_types: Vec<String>,
    #[serde(default)]
    exclude_skill_types: Vec<String>,
    #[serde(default)]
    add_skill_types: Vec<String>,
    #[serde(default)]
    ignore_minion_types: bool,
    #[serde(default)]
    support_gems_only: bool,
    #[serde(default)]
    cannot_be_supported: bool,
    #[serde(default)]
    is_trigger: bool,
    #[serde(default)]
    levels_count: usize,
    #[serde(default)]
    default_level: usize,
    #[serde(default)]
    level_1: Option<JsonValue>,
    #[serde(default)]
    level_max: Option<JsonValue>,
    #[serde(default)]
    stat_sets: Vec<LuaStatSet>,
    #[serde(default)]
    coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Serialize, Deserialize)]
struct LuaUniqueEntry {
    id: String,
    name: String,
    full_name: String,
    #[serde(default)]
    base_name: Option<String>,
    #[serde(default)]
    item_type: Option<String>,
    category: String,
    #[serde(default)]
    league: Option<String>,
    #[serde(default)]
    variants: Vec<String>,
    raw: String,
    #[serde(default)]
    buff_lines: Vec<String>,
    #[serde(default)]
    enchant_lines: Vec<String>,
    #[serde(default)]
    rune_lines: Vec<String>,
    #[serde(default)]
    implicit_lines: Vec<String>,
    #[serde(default)]
    explicit_lines: Vec<String>,
    #[serde(default)]
    coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Serialize, Deserialize)]
struct LuaBaseEntry {
    id: String,
    name: String,
    #[serde(rename = "type")]
    item_type: String,
    #[serde(default)]
    sub_type: Option<String>,
    #[serde(default)]
    socket_limit: Option<u32>,
    #[serde(default)]
    quality: Option<u32>,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    implicit: Option<String>,
    #[serde(default)]
    implicit_lines: Vec<String>,
    #[serde(default)]
    implicit_mod_types: Option<JsonValue>,
    #[serde(default)]
    req: Option<JsonValue>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    weapon: Option<JsonValue>,
    #[serde(default)]
    armour: Option<JsonValue>,
    #[serde(default)]
    flask: Option<JsonValue>,
    #[serde(default)]
    charm: Option<JsonValue>,
    #[serde(default)]
    coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Serialize, Deserialize)]
struct LuaModEntry {
    id: String,
    name: String,
    category: String,
    #[serde(default)]
    mod_type: Option<String>,
    #[serde(default)]
    affix: Option<String>,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    level: Option<u32>,
    #[serde(default)]
    lines: Vec<String>,
    #[serde(default)]
    slots: Option<JsonValue>,
    #[serde(default)]
    mod_tags: Vec<String>,
    #[serde(default)]
    weight_key: Vec<String>,
    #[serde(default)]
    weight_val: Vec<JsonValue>,
    #[serde(default)]
    stat_order: Vec<JsonValue>,
    #[serde(default)]
    coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Serialize, Deserialize)]
struct LuaQuestRewardEntry {
    id: String,
    index: usize,
    #[serde(default)]
    act: Option<u32>,
    description: String,
    area: String,
    info: String,
    #[serde(default)]
    stat: Option<String>,
    #[serde(default)]
    options: Vec<String>,
    #[serde(default)]
    quest_points: u32,
    #[serde(default)]
    area_level: Option<u32>,
    use_config: bool,
    #[serde(default)]
    config_var: Option<String>,
    #[serde(default)]
    coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Serialize, Deserialize)]
struct LuaConfigOptionEntry {
    index: usize,
    occurrence: usize,
    section: String,
    var: String,
    #[serde(rename = "type", default)]
    option_type: Option<String>,
    label: String,
    clean_label: String,
    #[serde(default)]
    default_state: Option<JsonValue>,
    #[serde(default)]
    default_index: Option<u32>,
    #[serde(default)]
    list: Option<JsonValue>,
    #[serde(default)]
    tooltip: Option<String>,
    #[serde(default)]
    if_cond: Option<JsonValue>,
    #[serde(default)]
    if_enemy_cond: Option<JsonValue>,
    #[serde(default)]
    if_flag: Option<JsonValue>,
    #[serde(default)]
    if_mod: Option<JsonValue>,
    #[serde(default)]
    if_skill_data: Option<JsonValue>,
    #[serde(default)]
    if_skill_type: Option<JsonValue>,
    #[serde(default)]
    if_option: Option<JsonValue>,
}

#[derive(Debug, Serialize, Deserialize)]
struct LuaInventorySlotEntry {
    slot_name: String,
    id: String,
    slot_x: u32,
}

#[derive(Debug, Deserialize)]
struct LuaTreeDump {
    classes: Vec<LuaTreeClass>,
    passive_coverage: HashMap<String, LuaNodeCoverage>,
}

#[derive(Debug, Deserialize)]
struct LuaTreeClass {
    name: String,
    integer_id: u32,
    start_node_id: Option<u32>,
    #[serde(default)]
    ascendancies: Vec<LuaTreeAscendancy>,
}

#[derive(Debug, Deserialize)]
struct LuaTreeAscendancy {
    ascend_class_id: u32,
    internal_id: String,
    start_node_id: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct LuaNodeCoverage {
    unknown: bool,
    extra: bool,
    #[serde(default)]
    lines: Vec<LuaCoverageLine>,
    #[serde(default)]
    overrides: HashMap<String, LuaNodeCoverage>,
    #[serde(default)]
    variants: HashMap<String, LuaVariantCoverage>,
}

#[derive(Debug, Deserialize)]
struct LuaVariantCoverage {
    #[serde(default)]
    name: String,
    unknown: bool,
    extra: bool,
    #[serde(default)]
    lines: Vec<LuaCoverageLine>,
}

// ---------------------------------------------------------------------------
// Skilltree export structures (`vendor/poe2-skilltree-export/data.json`)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct SkilltreeExport {
    classes: Vec<SkilltreeClass>,
    nodes: BTreeMap<String, JsonValue>,
    #[serde(default, rename = "skillOverrides")]
    skill_overrides: HashMap<String, JsonValue>,
}

#[derive(Debug, Deserialize)]
struct SkilltreeClass {
    name: String,
    #[serde(default)]
    ascendancies: Vec<SkilltreeAscendancy>,
    #[serde(
        default,
        rename = "overridePairs",
        deserialize_with = "deserialize_override_pairs"
    )]
    override_pairs: BTreeMap<String, u32>,
}

#[derive(Debug, Deserialize)]
struct SkilltreeAscendancy {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(
        default,
        rename = "overridePairs",
        deserialize_with = "deserialize_override_pairs"
    )]
    override_pairs: BTreeMap<String, u32>,
}

/// GGG's `data.json` serializes empty `overridePairs` as `[]` and non-empty ones as `{nodeId: overrideId}`.
fn deserialize_override_pairs<'de, D>(deserializer: D) -> std::result::Result<BTreeMap<String, u32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = JsonValue::deserialize(deserializer)?;
    match val {
        JsonValue::Null => Ok(BTreeMap::new()),
        JsonValue::Array(arr) if arr.is_empty() => Ok(BTreeMap::new()),
        JsonValue::Object(map) => {
            let mut out = BTreeMap::new();
            for (k, v) in map {
                let id = match v {
                    JsonValue::Number(n) => n
                        .as_u64()
                        .and_then(|x| u32::try_from(x).ok())
                        .ok_or_else(|| serde::de::Error::custom(format!("invalid override id for {k}")))?,
                    JsonValue::String(s) => s
                        .parse::<u32>()
                        .map_err(|_| serde::de::Error::custom(format!("invalid override id '{s}' for {k}")))?,
                    other => {
                        return Err(serde::de::Error::custom(format!(
                            "unexpected override id type for {k}: {other}"
                        )));
                    }
                };
                out.insert(k, id);
            }
            Ok(out)
        }
        other => Err(serde::de::Error::custom(format!(
            "expected object or empty array for overridePairs, got {other}"
        ))),
    }
}

// ---------------------------------------------------------------------------
// Cleanup guard for temporary files
// ---------------------------------------------------------------------------

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

// ---------------------------------------------------------------------------
// Public ingest entrypoint
// ---------------------------------------------------------------------------

/// Runs the full M2.1 ingest pipeline and atomically writes `data/poe2.db`.
pub fn run_ingest(paths: &WorkspacePaths, options: &IngestOptions) -> Result<IngestReport> {
    let total_start = Instant::now();
    let lock = paths.load_vendor_lock()?;

    let db_path = options
        .db_path
        .clone()
        .unwrap_or_else(|| default_db_path(paths));
    let overlay_path = options
        .overlay_path
        .clone()
        .unwrap_or_else(|| default_overlay_path(paths));

    let db_dir = db_path
        .parent()
        .context("output database path must have a parent directory")?;
    fs::create_dir_all(db_dir)
        .with_context(|| format!("failed to create directory {}", db_dir.display()))?;

    // Validate overlay upfront so invalid curated data aborts before running Lua.
    let (overlay_file, overlay_sha256) = OverlayFile::load_and_validate(&overlay_path)?;

    // 1. Run `lua/dump_gamedata.lua` via pinned LuaJIT into a temp JSON file.
    let lua_start = Instant::now();
    let dump = run_lua_gamedata_dump(paths, db_dir)?;
    let lua_dump_ms = lua_start.elapsed().as_millis() as u64;

    // 2. Read & parse `vendor/poe2-skilltree-export/data.json`.
    let tree_start = Instant::now();
    let data_json_path = skilltree_data_path(paths);
    let data_json_bytes = fs::read(&data_json_path)
        .with_context(|| format!("failed to read {}", data_json_path.display()))?;
    let data_json_sha256 = sha256_hex(&data_json_bytes);
    let skilltree: SkilltreeExport = serde_json::from_slice(&data_json_bytes)
        .with_context(|| format!("failed to parse {}", data_json_path.display()))?;
    let skilltree_parse_ms = tree_start.elapsed().as_millis() as u64;

    // 3. Build SQLite + FTS5 in a sibling temp file, then atomically rename into place.
    let sqlite_start = Instant::now();
    let unique_suffix = format!(
        "{}.{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let tmp_db_path = db_dir.join(format!(".poe2.db.tmp.{unique_suffix}"));
    let mut tmp_guard = TempFileGuard::new(tmp_db_path.clone());

    let ingested_at = utc_now_iso8601();
    let mut db = IndexDb::create_fresh_for_ingest(&tmp_db_path)?;

    let (passive_counts, playable_classes, ascendancy_count, mods_by_category, overlay_summary) = {
        let tx = db.connection_mut().transaction()?;

        // Insert meta table rows.
        let rel_overlay = overlay_path
            .strip_prefix(&paths.root)
            .unwrap_or(&overlay_path)
            .display()
            .to_string();
        let meta_entries = [
            ("schema_version", SCHEMA_VERSION),
            ("pob2_rev", lock.pob2.rev.as_str()),
            ("skilltree_rev", lock.skilltree.rev.as_str()),
            ("luajit_rev", lock.luajit.rev.as_str()),
            ("luautf8_rev", lock.luautf8.rev.as_str()),
            ("tree_version", dump.meta.tree_version.as_str()),
            ("pob2_version", dump.meta.pob2_version.as_str()),
            ("luajit_version", dump.meta.luajit_version.as_str()),
            ("overlay_path", rel_overlay.as_str()),
            ("overlay_sha256", overlay_sha256.as_str()),
            ("data_json_sha256", data_json_sha256.as_str()),
            ("ingested_at", ingested_at.as_str()),
        ];
        {
            let mut meta_stmt = tx.prepare("INSERT INTO meta (key, value) VALUES (?1, ?2)")?;
            for (k, v) in meta_entries {
                meta_stmt.execute(params![k, v])?;
            }
        }

        // Insert PoB2 dumped tables.
        insert_gems(&tx, &dump.gems)?;
        insert_skills(&tx, &dump.skills)?;
        insert_uniques(&tx, &dump.uniques)?;
        insert_bases(&tx, &dump.bases)?;
        let mods_by_category = insert_mods(&tx, &dump.mods)?;
        insert_quest_rewards(&tx, &dump.quest_rewards)?;
        insert_config_options(&tx, &dump.config_options)?;
        insert_inventory_slots(&tx, &dump.inventory_slots)?;

        // Insert skilltree passives, cleaned symmetric edges, overrides, and ascendancies.
        let (passive_counts, playable_classes, ascendancy_count) =
            insert_skilltree(&tx, &skilltree, &dump.tree)?;

        // Merge curated overlay (upstream wins automatically on matching (kind, id)).
        let overlay_summary = apply_overlay(&tx, &overlay_file, &rel_overlay, &overlay_sha256)?;

        tx.commit()?;
        (
            passive_counts,
            playable_classes,
            ascendancy_count,
            mods_by_category,
            overlay_summary,
        )
    };

    // Read verified counts back directly from the built SQLite DB before closing.
    let entities_by_kind = db.count_entities_by_kind()?;
    let entities_total: usize = entities_by_kind.values().sum();
    let passive_edges = db.count_passive_edges()?;
    let coverage_by_kind = db.count_coverage_by_kind()?;
    let mut coverage_by_status = CoverageStatusCounts::default();
    for counts in coverage_by_kind.values() {
        coverage_by_status.full += counts.full;
        coverage_by_status.partial += counts.partial;
        coverage_by_status.none += counts.none;
    }
    let coverage_total = coverage_by_status.total();
    let fts_rows = db.count_fts_rows()?;

    db.finalize_for_rename()?;
    fs::rename(&tmp_db_path, &db_path).with_context(|| {
        format!(
            "failed to atomically rename {} -> {}",
            tmp_db_path.display(),
            db_path.display()
        )
    })?;
    tmp_guard.disarm();

    let sqlite_build_ms = sqlite_start.elapsed().as_millis() as u64;
    let total_ms = total_start.elapsed().as_millis() as u64;

    let gems_count = entities_by_kind.get("gem").copied().unwrap_or(0);
    let supports_count = entities_by_kind.get("support").copied().unwrap_or(0);
    let skills_count = entities_by_kind.get("skill").copied().unwrap_or(0);
    let uniques_count = entities_by_kind.get("unique").copied().unwrap_or(0);
    let bases_count = entities_by_kind.get("base").copied().unwrap_or(0);
    let mods_count = entities_by_kind.get("mod").copied().unwrap_or(0);
    let quest_rewards_count = entities_by_kind.get("quest_reward").copied().unwrap_or(0);
    let config_options_count = entities_by_kind.get("config_option").copied().unwrap_or(0);
    let inventory_slots_count = entities_by_kind.get("inventory_slot").copied().unwrap_or(0);

    Ok(IngestReport {
        db_path: db_path.display().to_string(),
        schema_version: SCHEMA_VERSION.to_string(),
        ingested_at,
        timings_ms: IngestTimings {
            lua_dump_ms,
            skilltree_parse_ms,
            sqlite_build_ms,
            total_ms,
        },
        upstream: IngestUpstreamMeta {
            pob2_rev: lock.pob2.rev,
            skilltree_rev: lock.skilltree.rev,
            luajit_rev: lock.luajit.rev,
            luautf8_rev: lock.luautf8.rev,
            tree_version: dump.meta.tree_version,
            pob2_version: dump.meta.pob2_version,
            luajit_version: dump.meta.luajit_version,
            data_json_sha256,
            mod_cache_entries: dump.meta.mod_cache_entries,
        },
        overlay: overlay_summary,
        counts: IngestCounts {
            entities_total,
            entities_by_kind,
            passives: passive_counts,
            passive_edges,
            playable_classes,
            ascendancies: ascendancy_count,
            gems: gems_count,
            supports: supports_count,
            skills: skills_count,
            uniques: uniques_count,
            bases: bases_count,
            mods: mods_count,
            mods_by_category,
            quest_rewards: quest_rewards_count,
            config_options: config_options_count,
            inventory_slots: inventory_slots_count,
            coverage_total,
            coverage_by_status,
            coverage_by_kind,
            fts_rows,
        },
    })
}

fn run_lua_gamedata_dump(paths: &WorkspacePaths, temp_dir: &Path) -> Result<LuaGamedataDump> {
    let luajit = paths.luajit_bin();
    let script = dump_script_path(paths);
    let pob_src = paths.pob2_src_dir();
    let lua_cpath = format!("{}/?.so;;", paths.luautf8_lib_dir().display());

    let tmp_json = temp_dir.join(format!(
        ".dump_gamedata.{}.{}.json",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let _guard = TempFileGuard::new(tmp_json.clone());

    let output = Command::new(&luajit)
        .arg(&script)
        .arg(&tmp_json)
        .current_dir(&pob_src)
        .env("LUA_PATH", "../runtime/lua/?.lua;../runtime/lua/?/init.lua;;")
        .env("LUA_CPATH", lua_cpath)
        .env_remove("REGENERATE_MOD_CACHE")
        .env_remove("CI")
        .output()
        .with_context(|| format!("failed to execute {}", luajit.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "lua/dump_gamedata.lua exited with status {}: {}",
            output.status,
            stderr.trim()
        );
    }

    let bytes = fs::read(&tmp_json)
        .with_context(|| format!("failed to read Lua gamedata dump {}", tmp_json.display()))?;
    serde_json::from_slice(&bytes).context("failed to deserialize Lua gamedata JSON dump")
}

// ---------------------------------------------------------------------------
// Per-table SQLite inserters
// ---------------------------------------------------------------------------

fn insert_gems(conn: &Connection, gems: &[LuaGemEntry]) -> Result<()> {
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES (?1, ?2, ?3, '', ?4)",
    )?;
    let mut cov_stmt = conn.prepare(
        "INSERT INTO coverage (kind, id, scope, line, status) VALUES (?1, ?2, '', ?3, ?4)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES (?1, ?2, '', ?3, ?4, ?5)",
    )?;

    for g in gems {
        let kind = if g.is_support { "support" } else { "gem" };
        let payload = serde_json::to_string(g)?;
        ent_stmt.execute(params![kind, &g.id, &g.name, &payload])?;

        for cov in &g.coverage_lines {
            cov_stmt.execute(params![kind, &g.id, &cov.line, &cov.status])?;
        }

        let mut tag_parts: Vec<&str> = Vec::new();
        for t in &g.tags {
            tag_parts.push(t.as_str());
        }
        for st in &g.skill_types {
            tag_parts.push(st.as_str());
        }
        for mst in &g.minion_skill_types {
            tag_parts.push(mst.as_str());
        }
        if let Some(gt) = &g.gem_type {
            tag_parts.push(gt.as_str());
        }
        if let Some(gf) = &g.gem_family {
            tag_parts.push(gf.as_str());
        }
        if !g.tag_string.is_empty() {
            tag_parts.push(g.tag_string.as_str());
        }
        let tags_str = tag_parts.join(" ");

        let mut body_parts: Vec<&str> = Vec::new();
        if let Some(desc) = &g.description {
            body_parts.push(desc.as_str());
        }
        for desc in &g.additional_descriptions {
            body_parts.push(desc.as_str());
        }
        for ss in &g.stat_sets {
            for line in &ss.described_lines {
                body_parts.push(line.as_str());
            }
        }
        let body_str = body_parts.join("\n");

        fts_stmt.execute(params![kind, &g.id, &g.name, &tags_str, &body_str])?;
    }

    Ok(())
}

fn insert_skills(conn: &Connection, skills: &[LuaSkillEntry]) -> Result<()> {
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES ('skill', ?1, ?2, '', ?3)",
    )?;
    let mut cov_stmt = conn.prepare(
        "INSERT INTO coverage (kind, id, scope, line, status) VALUES ('skill', ?1, '', ?2, ?3)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES ('skill', ?1, '', ?2, ?3, ?4)",
    )?;

    for s in skills {
        let payload = serde_json::to_string(s)?;
        ent_stmt.execute(params![&s.id, &s.name, &payload])?;

        for cov in &s.coverage_lines {
            cov_stmt.execute(params![&s.id, &cov.line, &cov.status])?;
        }

        let mut tag_parts: Vec<&str> = Vec::new();
        for st in &s.skill_types {
            tag_parts.push(st.as_str());
        }
        for mst in &s.minion_skill_types {
            tag_parts.push(mst.as_str());
        }
        for gf in &s.gem_family {
            tag_parts.push(gf.as_str());
        }
        if s.from_item {
            tag_parts.push("from_item");
        }
        if s.is_support {
            tag_parts.push("support");
        }
        let tags_str = tag_parts.join(" ");

        let mut body_parts: Vec<&str> = Vec::new();
        if let Some(desc) = &s.description {
            body_parts.push(desc.as_str());
        }
        for ss in &s.stat_sets {
            for line in &ss.described_lines {
                body_parts.push(line.as_str());
            }
        }
        let body_str = body_parts.join("\n");

        fts_stmt.execute(params![&s.id, &s.name, &tags_str, &body_str])?;
    }

    Ok(())
}

fn insert_uniques(conn: &Connection, uniques: &[LuaUniqueEntry]) -> Result<()> {
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES ('unique', ?1, ?2, '', ?3)",
    )?;
    let mut cov_stmt = conn.prepare(
        "INSERT INTO coverage (kind, id, scope, line, status) VALUES ('unique', ?1, '', ?2, ?3)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES ('unique', ?1, '', ?2, ?3, ?4)",
    )?;

    for u in uniques {
        let payload = serde_json::to_string(u)?;
        ent_stmt.execute(params![&u.id, &u.name, &payload])?;

        for cov in &u.coverage_lines {
            cov_stmt.execute(params![&u.id, &cov.line, &cov.status])?;
        }

        let mut tag_parts: Vec<&str> = vec![u.category.as_str()];
        if let Some(t) = &u.item_type {
            tag_parts.push(t.as_str());
        }
        if let Some(b) = &u.base_name {
            tag_parts.push(b.as_str());
        }
        if let Some(l) = &u.league {
            tag_parts.push(l.as_str());
        }
        let tags_str = tag_parts.join(" ");

        let mut body_parts: Vec<&str> = Vec::new();
        if let Some(b) = &u.base_name {
            body_parts.push(b.as_str());
        }
        for line in &u.buff_lines {
            body_parts.push(line.as_str());
        }
        for line in &u.enchant_lines {
            body_parts.push(line.as_str());
        }
        for line in &u.rune_lines {
            body_parts.push(line.as_str());
        }
        for line in &u.implicit_lines {
            body_parts.push(line.as_str());
        }
        for line in &u.explicit_lines {
            body_parts.push(line.as_str());
        }
        let body_str = body_parts.join("\n");

        fts_stmt.execute(params![&u.id, &u.full_name, &tags_str, &body_str])?;
    }

    Ok(())
}

fn insert_bases(conn: &Connection, bases: &[LuaBaseEntry]) -> Result<()> {
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES ('base', ?1, ?2, '', ?3)",
    )?;
    let mut cov_stmt = conn.prepare(
        "INSERT INTO coverage (kind, id, scope, line, status) VALUES ('base', ?1, '', ?2, ?3)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES ('base', ?1, '', ?2, ?3, ?4)",
    )?;

    for b in bases {
        let payload = serde_json::to_string(b)?;
        ent_stmt.execute(params![&b.id, &b.name, &payload])?;

        for cov in &b.coverage_lines {
            cov_stmt.execute(params![&b.id, &cov.line, &cov.status])?;
        }

        let mut tag_parts: Vec<&str> = vec![b.item_type.as_str()];
        if let Some(st) = &b.sub_type {
            tag_parts.push(st.as_str());
        }
        for t in &b.tags {
            tag_parts.push(t.as_str());
        }
        let tags_str = tag_parts.join(" ");
        let body_str = b.implicit_lines.join("\n");

        fts_stmt.execute(params![&b.id, &b.name, &tags_str, &body_str])?;
    }

    Ok(())
}

fn insert_mods(conn: &Connection, mods: &[LuaModEntry]) -> Result<BTreeMap<String, usize>> {
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES ('mod', ?1, ?2, ?3, ?4)",
    )?;
    let mut cov_stmt = conn.prepare(
        "INSERT INTO coverage (kind, id, scope, line, status) VALUES ('mod', ?1, ?2, ?3, ?4)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES ('mod', ?1, ?2, ?3, ?4, ?5)",
    )?;

    let mut by_category: BTreeMap<String, usize> = BTreeMap::new();
    for m in mods {
        *by_category.entry(m.category.clone()).or_insert(0) += 1;
        let payload = serde_json::to_string(m)?;
        ent_stmt.execute(params![&m.id, &m.name, &m.category, &payload])?;

        for cov in &m.coverage_lines {
            cov_stmt.execute(params![&m.id, &m.category, &cov.line, &cov.status])?;
        }

        let mut tag_parts: Vec<&str> = vec![m.category.as_str()];
        if let Some(mt) = &m.mod_type {
            tag_parts.push(mt.as_str());
        }
        if let Some(grp) = &m.group {
            tag_parts.push(grp.as_str());
        }
        for t in &m.mod_tags {
            tag_parts.push(t.as_str());
        }
        let tags_str = tag_parts.join(" ");
        let body_str = m.lines.join("\n");

        fts_stmt.execute(params![&m.id, &m.category, &m.name, &tags_str, &body_str])?;
    }

    Ok(by_category)
}

fn insert_quest_rewards(conn: &Connection, rewards: &[LuaQuestRewardEntry]) -> Result<()> {
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES ('quest_reward', ?1, ?2, ?3, ?4)",
    )?;
    let mut cov_stmt = conn.prepare(
        "INSERT INTO coverage (kind, id, scope, line, status) VALUES ('quest_reward', ?1, ?2, ?3, ?4)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES ('quest_reward', ?1, ?2, ?3, ?4, ?5)",
    )?;

    for q in rewards {
        let scope = q
            .act
            .map(|a| format!("Act {a}"))
            .unwrap_or_else(|| q.description.clone());
        let name = format!("{}: {} ({})", q.description, q.area, q.info);
        let payload = serde_json::to_string(q)?;
        ent_stmt.execute(params![&q.id, &name, &scope, &payload])?;

        for cov in &q.coverage_lines {
            cov_stmt.execute(params![&q.id, &scope, &cov.line, &cov.status])?;
        }

        let tags_str = format!("{} {} quest", q.description, q.area);
        let mut body_parts: Vec<&str> = Vec::new();
        if let Some(stat) = &q.stat {
            body_parts.push(stat.as_str());
        }
        for opt in &q.options {
            body_parts.push(opt.as_str());
        }
        let body_str = body_parts.join("\n");

        fts_stmt.execute(params![&q.id, &scope, &name, &tags_str, &body_str])?;
    }

    Ok(())
}

fn insert_config_options(conn: &Connection, options: &[LuaConfigOptionEntry]) -> Result<()> {
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES ('config_option', ?1, ?2, ?3, ?4)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES ('config_option', ?1, ?2, ?3, ?4, ?5)",
    )?;

    for opt in options {
        let scope = if opt.occurrence <= 1 {
            opt.section.clone()
        } else {
            format!("{}#{}", opt.section, opt.occurrence)
        };
        let payload = serde_json::to_string(opt)?;
        let display_name = if opt.clean_label.is_empty() {
            opt.var.as_str()
        } else {
            opt.clean_label.as_str()
        };
        ent_stmt.execute(params![&opt.var, display_name, &scope, &payload])?;

        let tags_str = format!(
            "{} {} {}",
            opt.var,
            opt.section,
            opt.option_type.as_deref().unwrap_or("")
        );
        let body_str = opt.tooltip.as_deref().unwrap_or("");
        fts_stmt.execute(params![&opt.var, &scope, display_name, &tags_str, body_str])?;
    }

    Ok(())
}

fn insert_inventory_slots(conn: &Connection, slots: &[LuaInventorySlotEntry]) -> Result<()> {
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES ('inventory_slot', ?1, ?2, '', ?3)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES ('inventory_slot', ?1, '', ?2, ?3, ?4)",
    )?;

    for s in slots {
        let payload = serde_json::to_string(s)?;
        ent_stmt.execute(params![&s.slot_name, &s.slot_name, &payload])?;
        let tags_str = format!("slot {}", s.id);
        let body_str = format!("inventory_id={} slot_x={}", s.id, s.slot_x);
        fts_stmt.execute(params![&s.slot_name, &s.slot_name, &tags_str, &body_str])?;
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Skilltree passives, cleaned symmetric edges, overrides, and ascendancies
// ---------------------------------------------------------------------------

fn insert_skilltree(
    conn: &Connection,
    skilltree: &SkilltreeExport,
    lua_tree: &LuaTreeDump,
) -> Result<(PassiveCounts, usize, usize)> {
    let mut counts = PassiveCounts::default();

    // Index PoB2 class/ascendancy metadata for enrichment.
    let mut pob_class_by_name: HashMap<&str, &LuaTreeClass> = HashMap::new();
    let mut pob_asc_by_internal: HashMap<&str, (&LuaTreeClass, &LuaTreeAscendancy)> =
        HashMap::new();
    for cls in &lua_tree.classes {
        pob_class_by_name.insert(cls.name.as_str(), cls);
        for asc in &cls.ascendancies {
            pob_asc_by_internal.insert(asc.internal_id.as_str(), (cls, asc));
        }
    }

    // Build ascendancy id -> (display_name, class_name) lookup from data.json.
    let mut asc_id_to_meta: HashMap<&str, (&str, &str)> = HashMap::new();
    for cls in &skilltree.classes {
        for asc in &cls.ascendancies {
            if let Some(asc_name) = asc.name.as_deref()
                && !asc_name.is_empty()
            {
                asc_id_to_meta.insert(asc.id.as_str(), (asc_name, cls.name.as_str()));
            }
        }
    }

    // 1. Collect all real nodes (drop "root" and null-id placeholders) keyed by u32 skill id.
    let mut real_nodes: BTreeMap<u32, JsonMap<String, JsonValue>> = BTreeMap::new();
    for (key, val) in &skilltree.nodes {
        if key == "root" {
            counts.dropped_root += 1;
            continue;
        }
        let Some(obj) = val.as_object() else {
            continue;
        };
        if obj.get("id").is_none_or(JsonValue::is_null) {
            counts.dropped_null_id += 1;
            continue;
        }
        let skill_id: u32 = key
            .parse()
            .with_context(|| format!("non-numeric real passive key '{key}' in data.json"))?;
        real_nodes.insert(skill_id, obj.clone());
    }
    counts.total_real = real_nodes.len();

    // 2. Build cleaned symmetric undirected edge set (dropping mastery nodes/edges & self-loops).
    let mut edges: BTreeSet<(u32, u32)> = BTreeSet::new();
    for (&u, obj) in &real_nodes {
        if is_json_true(obj, "isMastery") {
            continue;
        }
        for field in ["in", "out"] {
            if let Some(arr) = obj.get(field).and_then(JsonValue::as_array) {
                for target_val in arr {
                    let target_id = match target_val {
                        JsonValue::String(s) => s.parse::<u32>().ok(),
                        JsonValue::Number(n) => n.as_u64().and_then(|v| u32::try_from(v).ok()),
                        _ => None,
                    };
                    if let Some(v) = target_id
                        && v != u
                        && let Some(other) = real_nodes.get(&v)
                        && !is_json_true(other, "isMastery")
                    {
                        edges.insert((u.min(v), u.max(v)));
                    }
                }
            }
        }
    }

    {
        let mut edge_stmt =
            conn.prepare("INSERT INTO passive_edges (from_id, to_id) VALUES (?1, ?2)")?;
        for (a, b) in &edges {
            edge_stmt.execute(params![*a, *b])?;
        }
    }

    // 3. Insert all 5,422 base passive nodes + coverage + FTS5.
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut cov_stmt = conn.prepare(
        "INSERT INTO coverage (kind, id, scope, line, status) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;

    // Track per-ascendancy nodes, start nodes, and coverage summaries (including parent
    // subgraph derivation for override-only ascendancies like Witch3b / Abyssal Lich, M9).
    let mut asc_nodes_by_id: HashMap<String, BTreeSet<u32>> = HashMap::new();
    let mut asc_start_nodes: HashMap<String, u32> = HashMap::new();
    let mut asc_cov_counts: HashMap<String, CoverageStatusCounts> = HashMap::new();
    let mut node_cov_by_id: HashMap<u32, CoverageStatusCounts> = HashMap::new();

    for (&skill_id, base_obj) in &real_nodes {
        if is_json_true(base_obj, "isJewelSocket") {
            counts.jewel_sockets += 1;
        }
        if is_json_true(base_obj, "isNotable") {
            counts.notables += 1;
        }
        if is_json_true(base_obj, "isKeystone") {
            counts.keystones += 1;
        }
        if is_json_true(base_obj, "isMastery") {
            counts.masteries += 1;
        }
        if is_json_true(base_obj, "isGenericAttribute") {
            counts.generic_attributes += 1;
        }
        if base_obj
            .get("unlockConstraint")
            .is_some_and(|v| !v.is_null())
        {
            counts.unlock_constraints += 1;
        }
        if is_json_true(base_obj, "isBlighted") {
            counts.blighted += 1;
        }
        if base_obj
            .get("recipe")
            .and_then(JsonValue::as_array)
            .is_some_and(|a| !a.is_empty())
        {
            counts.anoint_recipes += 1;
        }
        if is_json_true(base_obj, "isFree") {
            counts.free_nodes += 1;
        }
        if is_json_true(base_obj, "isMultipleChoiceVariant") {
            counts.variant_nodes += 1;
        }
        if is_json_true(base_obj, "isMultipleChoice") {
            counts.multiple_choice_nodes += 1;
        }
        if is_json_true(base_obj, "isMultipleChoiceOption") {
            counts.multiple_choice_options += 1;
        }

        let id_str = skill_id.to_string();
        let name = base_obj
            .get("name")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string();

        let mut enriched = base_obj.clone();
        let clean_stats = extract_clean_stats(base_obj);
        enriched.insert("clean_stats".to_string(), json!(clean_stats));

        let asc_id = base_obj
            .get("ascendancyId")
            .and_then(JsonValue::as_str)
            .map(ToString::to_string);
        if let Some(ref aid) = asc_id {
            asc_nodes_by_id.entry(aid.clone()).or_default().insert(skill_id);
            if is_json_true(base_obj, "isAscendancyStart") {
                asc_start_nodes.entry(aid.clone()).or_insert(skill_id);
            }
            if let Some((asc_name, cls_name)) = asc_id_to_meta.get(aid.as_str()) {
                enriched.insert("ascendancy_name".to_string(), json!(asc_name));
                enriched.insert("ascendancy_class".to_string(), json!(cls_name));
            }
        }

        // Attach PoB2 PassiveTree:ProcessStats coverage lines.
        let mut variant_body_lines: Vec<String> = Vec::new();
        if let Some(node_cov) = lua_tree.passive_coverage.get(&id_str) {
            let mut summary = CoverageStatusCounts::default();
            for line in &node_cov.lines {
                cov_stmt.execute(params!["passive", &id_str, "", &line.line, &line.status])?;
                match line.status.as_str() {
                    "full" => summary.full += 1,
                    "partial" => summary.partial += 1,
                    "none" => summary.none += 1,
                    _ => {}
                }
            }
            node_cov_by_id.insert(skill_id, summary.clone());
            if let Some(ref aid) = asc_id {
                let entry = asc_cov_counts.entry(aid.clone()).or_default();
                entry.full += summary.full;
                entry.partial += summary.partial;
                entry.none += summary.none;
            }
            enriched.insert(
                "coverage_summary".to_string(),
                json!({
                    "unknown": node_cov.unknown,
                    "extra": node_cov.extra,
                    "full": summary.full,
                    "partial": summary.partial,
                    "none": summary.none,
                }),
            );

            // Variant option coverage (`scope = "variant:<effectId>"`).
            let mut variant_ids: Vec<&String> = node_cov.variants.keys().collect();
            variant_ids.sort();
            for eff_id in variant_ids {
                let vcov = &node_cov.variants[eff_id];
                let vscope = format!("variant:{eff_id}");
                if !vcov.name.is_empty() {
                    variant_body_lines.push(vcov.name.clone());
                }
                for line in &vcov.lines {
                    cov_stmt.execute(params![
                        "passive",
                        &id_str,
                        &vscope,
                        &line.line,
                        &line.status
                    ])?;
                    variant_body_lines.push(line.line.clone());
                }
                let _ = (vcov.unknown, vcov.extra);
            }
        }

        // Also pull cleaned variantEffects stats from data.json for FTS indexing.
        if let Some(veffs) = base_obj.get("variantEffects").and_then(JsonValue::as_array) {
            for eff in veffs {
                if let Some(stats) = eff.get("stats").and_then(JsonValue::as_array) {
                    for st in stats {
                        if let Some(s) = st.as_str() {
                            variant_body_lines.push(clean_skilltree_stat_text(s));
                        }
                    }
                }
            }
        }

        let payload = serde_json::to_string(&JsonValue::Object(enriched))?;
        ent_stmt.execute(params!["passive", &id_str, &name, "", &payload])?;

        let tags_str = build_passive_tags(base_obj, asc_id.as_deref(), &asc_id_to_meta, None);
        let mut body_lines = clean_stats;
        body_lines.extend(variant_body_lines);
        let body_str = body_lines.join("\n");
        fts_stmt.execute(params!["passive", &id_str, "", &name, &tags_str, &body_str])?;
    }

    // 4. Insert class-level and ascendancy-level `overridePairs` passive rows.
    let mut playable_classes = 0usize;
    let mut ascendancy_count = 0usize;

    for cls in &skilltree.classes {
        let named_ascs: Vec<&SkilltreeAscendancy> = cls
            .ascendancies
            .iter()
            .filter(|a| a.name.as_deref().is_some_and(|n| !n.is_empty()))
            .collect();
        if named_ascs.is_empty() {
            // Skip unreleased classes without ascendancies (Marauder, Templar).
            continue;
        }
        playable_classes += 1;

        // Class-level overridePairs (scope = class name, e.g. "Shadow", "Duelist").
        for (target_str, &override_skill_id) in &cls.override_pairs {
            let Ok(target_id) = target_str.parse::<u32>() else {
                counts.skipped_missing_override_targets += 1;
                continue;
            };
            let Some(base_obj) = real_nodes.get(&target_id) else {
                counts.skipped_missing_override_targets += 1;
                continue;
            };
            let Some(ov_obj) = skilltree
                .skill_overrides
                .get(&override_skill_id.to_string())
                .and_then(JsonValue::as_object)
            else {
                bail!(
                    "missing skillOverrides entry {} referenced by class {} node {}",
                    override_skill_id,
                    cls.name,
                    target_id
                );
            };

            let (merged_obj, ov_name, clean_stats) = merge_passive_override(
                base_obj,
                ov_obj,
                "class",
                &cls.name,
                None,
                None,
                override_skill_id,
            );
            let mut merged_obj = merged_obj;

            if let Some(ov_cov) = lua_tree
                .passive_coverage
                .get(target_str)
                .and_then(|nc| nc.overrides.get(&cls.name))
            {
                let mut summary = CoverageStatusCounts::default();
                for line in &ov_cov.lines {
                    cov_stmt.execute(params![
                        "passive",
                        target_str,
                        &cls.name,
                        &line.line,
                        &line.status
                    ])?;
                    match line.status.as_str() {
                        "full" => summary.full += 1,
                        "partial" => summary.partial += 1,
                        "none" => summary.none += 1,
                        _ => {}
                    }
                }
                merged_obj.insert(
                    "coverage_summary".to_string(),
                    json!({
                        "unknown": ov_cov.unknown,
                        "extra": ov_cov.extra,
                        "full": summary.full,
                        "partial": summary.partial,
                        "none": summary.none,
                    }),
                );
            }

            let payload = serde_json::to_string(&JsonValue::Object(merged_obj.clone()))?;
            ent_stmt.execute(params!["passive", target_str, &ov_name, &cls.name, &payload])?;

            let tags_str = build_passive_tags(
                &merged_obj,
                merged_obj.get("ascendancyId").and_then(JsonValue::as_str),
                &asc_id_to_meta,
                Some(&cls.name),
            );
            let body_str = clean_stats.join("\n");
            fts_stmt.execute(params![
                "passive", target_str, &cls.name, &ov_name, &tags_str, &body_str
            ])?;
            counts.class_overrides += 1;
        }

        // Named ascendancies & ascendancy-level overridePairs (e.g. Witch3b / Abyssal Lich).
        let pob_cls = pob_class_by_name.get(cls.name.as_str()).copied();
        for asc in named_ascs {
            let asc_name = asc.name.as_deref().expect("filtered non-empty name");
            ascendancy_count += 1;

            let mut asc_override_cov = CoverageStatusCounts::default();
            let mut overridden_target_ids: BTreeSet<u32> = BTreeSet::new();
            let mut inferred_parent_asc: Option<String> = None;
            for (target_str, &override_skill_id) in &asc.override_pairs {
                let Ok(target_id) = target_str.parse::<u32>() else {
                    counts.skipped_missing_override_targets += 1;
                    continue;
                };
                let Some(base_obj) = real_nodes.get(&target_id) else {
                    counts.skipped_missing_override_targets += 1;
                    continue;
                };
                overridden_target_ids.insert(target_id);
                if inferred_parent_asc.is_none()
                    && let Some(parent_aid) = base_obj.get("ascendancyId").and_then(JsonValue::as_str)
                {
                    inferred_parent_asc = Some(parent_aid.to_string());
                }
                let Some(ov_obj) = skilltree
                    .skill_overrides
                    .get(&override_skill_id.to_string())
                    .and_then(JsonValue::as_object)
                else {
                    bail!(
                        "missing skillOverrides entry {} referenced by ascendancy {} node {}",
                        override_skill_id,
                        asc.id,
                        target_id
                    );
                };

                let (merged_obj, ov_name, clean_stats) = merge_passive_override(
                    base_obj,
                    ov_obj,
                    "ascendancy",
                    &cls.name,
                    Some(&asc.id),
                    Some(asc_name),
                    override_skill_id,
                );
                let mut merged_obj = merged_obj;

                if let Some(ov_cov) = lua_tree
                    .passive_coverage
                    .get(target_str)
                    .and_then(|nc| nc.overrides.get(&asc.id))
                {
                    let mut summary = CoverageStatusCounts::default();
                    for line in &ov_cov.lines {
                        cov_stmt.execute(params![
                            "passive",
                            target_str,
                            &asc.id,
                            &line.line,
                            &line.status
                        ])?;
                        match line.status.as_str() {
                            "full" => summary.full += 1,
                            "partial" => summary.partial += 1,
                            "none" => summary.none += 1,
                            _ => {}
                        }
                    }
                    asc_override_cov.full += summary.full;
                    asc_override_cov.partial += summary.partial;
                    asc_override_cov.none += summary.none;
                    merged_obj.insert(
                        "coverage_summary".to_string(),
                        json!({
                            "unknown": ov_cov.unknown,
                            "extra": ov_cov.extra,
                            "full": summary.full,
                            "partial": summary.partial,
                            "none": summary.none,
                        }),
                    );
                }

                let payload = serde_json::to_string(&JsonValue::Object(merged_obj.clone()))?;
                ent_stmt.execute(params!["passive", target_str, &ov_name, &asc.id, &payload])?;

                let tags_str = build_passive_tags(
                    &merged_obj,
                    Some(&asc.id),
                    &asc_id_to_meta,
                    Some(&asc.id),
                );
                let body_str = clean_stats.join("\n");
                fts_stmt.execute(params![
                    "passive", target_str, &asc.id, &ov_name, &tags_str, &body_str
                ])?;
                counts.ascendancy_overrides += 1;
            }

            // Insert ascendancy entity row. For override-only ascendancies (e.g. Witch3b /
            // Abyssal Lich), derive node_count, start_node_id, and coverage_summary from the
            // shared parent ascendancy subgraph (Witch3) plus overridden nodes (M9).
            let pob_asc = pob_asc_by_internal.get(asc.id.as_str()).map(|(_, a)| *a);
            let direct_nodes = asc_nodes_by_id.get(&asc.id);
            let (base_asc_id, start_node_id, node_count, cov_summary) =
                if let Some(nodes) = direct_nodes
                    && !nodes.is_empty()
                {
                    let start_id = pob_asc
                        .and_then(|a| a.start_node_id)
                        .or_else(|| asc_start_nodes.get(&asc.id).copied());
                    let cov = if overridden_target_ids.is_empty() {
                        asc_cov_counts.get(&asc.id).cloned().unwrap_or_default()
                    } else {
                        let mut total_cov = asc_override_cov.clone();
                        for &nid in nodes {
                            if !overridden_target_ids.contains(&nid)
                                && let Some(nc) = node_cov_by_id.get(&nid)
                            {
                                total_cov.full += nc.full;
                                total_cov.partial += nc.partial;
                                total_cov.none += nc.none;
                            }
                        }
                        total_cov
                    };
                    (asc.id.clone(), start_id, nodes.len(), cov)
                } else {
                    let parent_id = inferred_parent_asc
                        .clone()
                        .unwrap_or_else(|| asc.id.clone());
                    let mut effective_nodes = asc_nodes_by_id
                        .get(&parent_id)
                        .cloned()
                        .unwrap_or_default();
                    let mut total_cov = asc_override_cov.clone();
                    for &nid in &effective_nodes {
                        if !overridden_target_ids.contains(&nid)
                            && let Some(nc) = node_cov_by_id.get(&nid)
                        {
                            total_cov.full += nc.full;
                            total_cov.partial += nc.partial;
                            total_cov.none += nc.none;
                        }
                    }
                    effective_nodes.extend(overridden_target_ids.iter().copied());
                    let start_id = pob_asc
                        .and_then(|a| a.start_node_id)
                        .or_else(|| asc_start_nodes.get(&asc.id).copied())
                        .or_else(|| asc_start_nodes.get(&parent_id).copied())
                        .or_else(|| {
                            pob_asc_by_internal
                                .get(parent_id.as_str())
                                .and_then(|(_, pa)| pa.start_node_id)
                        });
                    (parent_id, start_id, effective_nodes.len(), total_cov)
                };
            let asc_json = json!({
                "id": asc.id,
                "name": asc_name,
                "class": cls.name,
                "base_ascendancy_id": base_asc_id,
                "class_integer_id": pob_cls.map(|c| c.integer_id),
                "class_start_node_id": pob_cls.and_then(|c| c.start_node_id),
                "ascend_class_id": pob_asc.map(|a| a.ascend_class_id),
                "start_node_id": start_node_id,
                "node_count": node_count,
                "override_pairs": asc.override_pairs,
                "coverage_summary": cov_summary,
            });
            let payload = serde_json::to_string(&asc_json)?;
            ent_stmt.execute(params!["ascendancy", &asc.id, asc_name, &cls.name, &payload])?;

            let tags_str = format!("ascendancy {} {}", cls.name, asc.id);
            let body_str = format!("{} ascendancy for {}", asc_name, cls.name);
            fts_stmt.execute(params![
                "ascendancy",
                &asc.id,
                &cls.name,
                asc_name,
                &tags_str,
                &body_str
            ])?;
        }
    }

    Ok((counts, playable_classes, ascendancy_count))
}

fn merge_passive_override(
    base_obj: &JsonMap<String, JsonValue>,
    ov_obj: &JsonMap<String, JsonValue>,
    scope_kind: &str,
    class_name: &str,
    ascendancy_id: Option<&str>,
    ascendancy_name: Option<&str>,
    override_skill_id: u32,
) -> (JsonMap<String, JsonValue>, String, Vec<String>) {
    let mut merged = base_obj.clone();
    if let Some(base_id) = base_obj.get("id").cloned() {
        merged.insert("base_id".to_string(), base_id);
    }
    if let Some(base_name) = base_obj.get("name").cloned() {
        merged.insert("base_name".to_string(), base_name);
    }
    if let Some(ov_id) = ov_obj.get("id").cloned() {
        merged.insert("override_id".to_string(), ov_id);
    }
    merged.insert("override_skill".to_string(), json!(override_skill_id));
    merged.insert("scope_kind".to_string(), json!(scope_kind));
    merged.insert("scope_class".to_string(), json!(class_name));
    if let Some(aid) = ascendancy_id {
        merged.insert("ascendancyId".to_string(), json!(aid));
    }
    if let Some(aname) = ascendancy_name {
        merged.insert("ascendancy_name".to_string(), json!(aname));
    }

    // Replace node content fields while keeping base node's skill id, coordinates, and edges intact.
    for (k, v) in ov_obj {
        if matches!(k.as_str(), "skill" | "in" | "out" | "group" | "orbit" | "orbitIndex" | "x" | "y")
        {
            continue;
        }
        merged.insert(k.clone(), v.clone());
    }

    let clean_stats = extract_clean_stats(&merged);
    merged.insert("clean_stats".to_string(), json!(clean_stats));
    let name = merged
        .get("name")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();

    (merged, name, clean_stats)
}

fn is_json_true(obj: &JsonMap<String, JsonValue>, key: &str) -> bool {
    obj.get(key).and_then(JsonValue::as_bool).unwrap_or(false)
}

fn extract_clean_stats(obj: &JsonMap<String, JsonValue>) -> Vec<String> {
    obj.get("stats")
        .and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(JsonValue::as_str)
                .map(clean_skilltree_stat_text)
                .collect()
        })
        .unwrap_or_default()
}

fn build_passive_tags(
    obj: &JsonMap<String, JsonValue>,
    asc_id: Option<&str>,
    asc_id_to_meta: &HashMap<&str, (&str, &str)>,
    scope_tag: Option<&str>,
) -> String {
    let mut tags: Vec<String> = Vec::new();
    if is_json_true(obj, "isKeystone") {
        tags.push("keystone".to_string());
    }
    if is_json_true(obj, "isNotable") {
        tags.push("notable".to_string());
    }
    if is_json_true(obj, "isJewelSocket") {
        tags.push("jewel_socket".to_string());
    }
    if is_json_true(obj, "isMastery") {
        tags.push("mastery".to_string());
    }
    if is_json_true(obj, "isGenericAttribute") {
        tags.push("attribute".to_string());
    }
    if is_json_true(obj, "isBlighted") {
        tags.push("blighted".to_string());
    }
    if is_json_true(obj, "isFree") {
        tags.push("free".to_string());
    }
    if is_json_true(obj, "isMultipleChoiceVariant") {
        tags.push("variant".to_string());
    }
    if obj.get("unlockConstraint").is_some_and(|v| !v.is_null()) {
        tags.push("unlock_constraint".to_string());
    }
    if obj
        .get("recipe")
        .and_then(JsonValue::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        tags.push("anointable".to_string());
    }
    if let Some(aid) = asc_id {
        tags.push("ascendancy".to_string());
        tags.push(aid.to_string());
        if let Some((aname, cname)) = asc_id_to_meta.get(aid) {
            tags.push((*aname).to_string());
            tags.push((*cname).to_string());
        }
    }
    if let Some(sc) = scope_tag {
        tags.push("override".to_string());
        tags.push(sc.to_string());
    }
    tags.join(" ")
}

// ---------------------------------------------------------------------------
// Overlay merge (upstream wins automatically on matching (kind, id))
// ---------------------------------------------------------------------------

fn apply_overlay(
    conn: &Connection,
    overlay: &OverlayFile,
    overlay_path: &str,
    overlay_sha256: &str,
) -> Result<OverlaySummary> {
    overlay.validate()?;

    // H10: Check upstream keys BEFORE inserting any overlay rows, and enforce upstream-wins
    // whenever upstream has the exact `(kind, id, scope)` OR base `scope = ''` (for non-passive
    // entities, or vice versa when the overlay omits scope on a scoped upstream entity like mod).
    let upstream_matches: Vec<bool> = {
        let mut exists_stmt = conn.prepare(
            "SELECT EXISTS(\
                SELECT 1 FROM entities \
                WHERE kind = ?1 AND id = ?2 \
                  AND (scope = ?3 OR (scope = '' AND kind != 'passive') OR (?3 = '' AND kind != 'passive'))\
             )",
        )?;
        let mut out = Vec::with_capacity(overlay.entities.len());
        for ent in &overlay.entities {
            let exists: bool =
                exists_stmt.query_row(params![&ent.kind, &ent.id, &ent.scope], |r| {
                    Ok(r.get::<_, i64>(0)? != 0)
                })?;
            out.push(exists);
        }
        out
    };

    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut cov_stmt = conn.prepare(
        "INSERT INTO coverage (kind, id, scope, line, status) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;

    let mut applied = 0usize;
    let mut superseded = 0usize;
    let mut superseded_ids = Vec::new();

    for (ent, upstream_exists) in overlay.entities.iter().zip(upstream_matches) {
        if upstream_exists {
            superseded += 1;
            superseded_ids.push(format!("{}:{}", ent.kind, ent.id));
            continue;
        }

        let mut payload_json = serde_json::to_value(&ent.payload)
            .with_context(|| format!("failed to convert overlay payload for {}:{}", ent.kind, ent.id))?;
        enrich_overlay_payload(ent, &mut payload_json);
        let payload_str = serde_json::to_string(&payload_json)?;

        ent_stmt.execute(params![
            &ent.kind,
            &ent.id,
            &ent.name,
            &ent.scope,
            &payload_str
        ])?;

        for cov in &ent.coverage {
            cov_stmt.execute(params![
                &ent.kind,
                &ent.id,
                &ent.scope,
                &cov.line,
                &cov.status
            ])?;
        }

        let mut tags: Vec<String> = Vec::new();
        for t in &ent.tags {
            let trimmed = t.trim();
            if !trimmed.is_empty() && !tags.iter().any(|existing| existing == trimmed) {
                tags.push(trimmed.to_string());
            }
        }
        if let Some(obj) = payload_json.as_object() {
            for key in ["category", "item_type", "base_name", "league"] {
                if let Some(v) = obj.get(key).and_then(JsonValue::as_str) {
                    let trimmed = v.trim();
                    if !trimmed.is_empty() && !tags.iter().any(|existing| existing == trimmed) {
                        tags.push(trimmed.to_string());
                    }
                }
            }
        }
        if !tags.iter().any(|existing| existing == "overlay") {
            tags.push("overlay".to_string());
        }
        let tags_str = tags.join(" ");

        let mut body_parts: Vec<String> = Vec::new();
        if let Some(ref b) = ent.body {
            for line in b.lines() {
                let trimmed = line.trim();
                if !trimmed.is_empty() && !body_parts.iter().any(|e| e == trimmed) {
                    body_parts.push(trimmed.to_string());
                }
            }
        }
        for line in derive_overlay_body(&payload_json).lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !body_parts.iter().any(|e| e == trimmed) {
                body_parts.push(trimmed.to_string());
            }
        }
        let body_str = body_parts.join("\n");
        fts_stmt.execute(params![
            &ent.kind, &ent.id, &ent.scope, &ent.name, &tags_str, &body_str
        ])?;
        applied += 1;
    }

    Ok(OverlaySummary {
        path: overlay_path.to_string(),
        sha256: overlay_sha256.to_string(),
        total_entries: overlay.entities.len(),
        applied,
        superseded,
        superseded_ids,
    })
}

/// Enriches an overlay entity's JSON payload with `_overlay` provenance, `tags`, and synthesized
/// canonical stat-line fields (`explicit_lines`/`implicit_lines`, `stat_sets`, `clean_stats`,
/// `lines`) from `payload.raw` / `body` / `tags` when absent (H10).
fn enrich_overlay_payload(ent: &OverlayEntity, payload_json: &mut JsonValue) {
    let Some(obj) = payload_json.as_object_mut() else {
        return;
    };

    obj.insert(
        "_overlay".to_string(),
        json!({
            "source_url": ent.source_url,
            "verified_on": ent.verified_on,
        }),
    );

    // Propagate top-level overlay `tags` into `payload.tags` (deduplicated) so `query` and
    // `synergy` can surface them uniformly alongside upstream metadata tags.
    if !ent.tags.is_empty() {
        let mut merged_tags: Vec<String> = obj
            .get("tags")
            .and_then(JsonValue::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(JsonValue::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        for tag in &ent.tags {
            let trimmed = tag.trim();
            if !trimmed.is_empty() && !merged_tags.iter().any(|t| t == trimmed) {
                merged_tags.push(trimmed.to_string());
            }
        }
        obj.insert("tags".to_string(), json!(merged_tags));
        if ent.kind == "mod" && !has_non_empty_str_array(obj, "mod_tags") {
            obj.insert("mod_tags".to_string(), json!(merged_tags));
        }
    }

    let body_lines: Vec<String> = ent
        .body
        .as_deref()
        .map(split_non_empty_lines)
        .unwrap_or_default();

    match ent.kind.as_str() {
        "unique" => {
            let has_lines = has_non_empty_str_array(obj, "explicit_lines")
                || has_non_empty_str_array(obj, "implicit_lines")
                || has_non_empty_str_array(obj, "buff_lines");
            if !has_lines {
                let base_name = obj
                    .get("base_name")
                    .and_then(JsonValue::as_str)
                    .map(ToString::to_string)
                    .or_else(|| {
                        ent.id
                            .split_once(", ")
                            .map(|(_, b)| b.trim().to_string())
                            .filter(|b| !b.is_empty())
                    });
                let (mut imp_lines, mut exp_lines) = obj
                    .get("raw")
                    .and_then(JsonValue::as_str)
                    .map(|raw| {
                        extract_overlay_unique_lines_from_raw(raw, &ent.name, base_name.as_deref())
                    })
                    .unwrap_or_default();
                for line in &body_lines {
                    if !imp_lines.iter().any(|l| l == line) && !exp_lines.iter().any(|l| l == line)
                    {
                        exp_lines.push(line.clone());
                    }
                }
                if !imp_lines.is_empty() {
                    imp_lines.retain(|l| !l.is_empty());
                    obj.insert("implicit_lines".to_string(), json!(imp_lines));
                }
                if !exp_lines.is_empty() {
                    obj.insert("explicit_lines".to_string(), json!(exp_lines));
                }
            }
        }
        "gem" | "support" | "skill" => {
            let has_stat_sets = obj
                .get("stat_sets")
                .and_then(JsonValue::as_array)
                .is_some_and(|a| !a.is_empty());
            if !has_stat_sets && !body_lines.is_empty() {
                obj.insert(
                    "stat_sets".to_string(),
                    json!([{
                        "label": ent.name,
                        "described_lines": body_lines,
                    }]),
                );
            }
        }
        "passive"
            if !has_non_empty_str_array(obj, "clean_stats")
                && !has_non_empty_str_array(obj, "stats")
                && !body_lines.is_empty() =>
        {
            obj.insert("clean_stats".to_string(), json!(body_lines));
        }
        "mod" if !has_non_empty_str_array(obj, "lines") && !body_lines.is_empty() => {
            obj.insert("lines".to_string(), json!(body_lines));
        }
        "base" if !has_non_empty_str_array(obj, "implicit_lines") && !body_lines.is_empty() => {
            obj.insert("implicit_lines".to_string(), json!(body_lines));
        }
        _ => {}
    }
}

fn has_non_empty_str_array(obj: &JsonMap<String, JsonValue>, key: &str) -> bool {
    obj.get(key)
        .and_then(JsonValue::as_array)
        .is_some_and(|arr| arr.iter().any(|v| v.as_str().is_some_and(|s| !s.trim().is_empty())))
}

fn split_non_empty_lines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let cleaned = strip_leading_pob_tags(line.trim());
        if !cleaned.is_empty() && !out.iter().any(|existing| existing == &cleaned) {
            out.push(cleaned);
        }
    }
    out
}

/// Strips leading PoB2 item-mod brace tags such as `{tags:chaos}`, `{variant:1}`, `{enchant}`.
pub(crate) fn strip_leading_pob_tags(mut s: &str) -> String {
    loop {
        let trimmed = s.trim_start();
        if let Some(rest) = trimmed.strip_prefix('{')
            && let Some(close_idx) = rest.find('}')
        {
            s = &rest[close_idx + 1..];
            continue;
        }
        return trimmed.trim_end().to_string();
    }
}

/// Extracts `(implicit_lines, explicit_lines)` from a PoB2-style `raw` unique item text block.
pub(crate) fn extract_overlay_unique_lines_from_raw(
    raw: &str,
    name: &str,
    base_name: Option<&str>,
) -> (Vec<String>, Vec<String>) {
    let mut implicit_lines = Vec::new();
    let mut explicit_lines = Vec::new();
    let mut pending_implicits: usize = 0;
    let mut skipped_name = false;
    let mut skipped_base = false;
    let mut saw_mod_section = false;

    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.chars().all(|c| c == '-') {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("implicits:") {
            pending_implicits = rest.trim().parse::<usize>().unwrap_or(0);
            saw_mod_section = true;
            continue;
        }
        if is_overlay_raw_header_line(&lower) {
            continue;
        }
        if !saw_mod_section {
            if !skipped_name && trimmed.eq_ignore_ascii_case(name) {
                skipped_name = true;
                continue;
            }
            if !skipped_base
                && let Some(base) = base_name
                && trimmed.eq_ignore_ascii_case(base)
            {
                skipped_base = true;
                continue;
            }
        }
        let cleaned = strip_leading_pob_tags(trimmed);
        if cleaned.is_empty() {
            continue;
        }
        saw_mod_section = true;
        if pending_implicits > 0 {
            if !implicit_lines.iter().any(|l| l == &cleaned) {
                implicit_lines.push(cleaned);
            }
            pending_implicits -= 1;
        } else if !explicit_lines.iter().any(|l| l == &cleaned) {
            explicit_lines.push(cleaned);
        }
    }

    (implicit_lines, explicit_lines)
}

fn is_overlay_raw_header_line(lower: &str) -> bool {
    const EXACT: &[&str] = &[
        "corrupted",
        "unidentified",
        "mirrored",
        "historic",
        "foil",
        "synthesised",
        "fractured",
        "split",
    ];
    if EXACT.contains(&lower) {
        return true;
    }
    const PREFIXES: &[&str] = &[
        "rarity:",
        "item class:",
        "item level:",
        "levelreq:",
        "quality:",
        "sockets:",
        "variant:",
        "version:",
        "selected variant:",
        "selected alt variant",
        "has alt variant",
        "league:",
        "source:",
        "limited to:",
        "radius:",
        "armour:",
        "evasion:",
        "evasion rating:",
        "energy shield:",
        "physical damage:",
        "elemental damage:",
        "chaos damage:",
        "critical hit chance:",
        "critical strike chance:",
        "attacks per second:",
        "weapon range:",
        "block:",
        "chance to block:",
        "charm slots:",
        "duration:",
        "unique id:",
        "requirements:",
        "level:",
        "str:",
        "dex:",
        "int:",
        "requires ",
        "catalyst:",
        "catalyst quality:",
    ];
    PREFIXES.iter().any(|p| lower.starts_with(p))
}

fn derive_overlay_body(payload: &JsonValue) -> String {
    let mut parts = Vec::new();
    if let Some(obj) = payload.as_object() {
        for key in ["raw", "description", "implicit", "stat"] {
            if let Some(s) = obj.get(key).and_then(JsonValue::as_str) {
                parts.push(s.to_string());
            }
        }
        for key in [
            "stats",
            "clean_stats",
            "lines",
            "buff_lines",
            "enchant_lines",
            "rune_lines",
            "explicit_lines",
            "implicit_lines",
        ] {
            if let Some(arr) = obj.get(key).and_then(JsonValue::as_array) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        parts.push(s.to_string());
                    }
                }
            }
        }
    }
    parts.join("\n")
}

// ---------------------------------------------------------------------------
// Text normalization, SHA-256 (FIPS 180-4), and UTC timestamp helpers
// ---------------------------------------------------------------------------

/// Strips PoE 2 `data.json` tooltip markup from passive stat lines:
/// - `[Key|Display]` -> `Display`
/// - `[Term]` -> `Term`
/// - `<tag>{Inner}` -> `Inner`
pub fn clean_skilltree_stat_text(input: &str) -> String {
    // Pass 1: resolve `[key|display]` and `[term]`.
    let mut after_brackets = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '['
            && let Some(close_rel) = chars[i + 1..].iter().position(|&c| c == ']')
        {
            let inner: String = chars[i + 1..i + 1 + close_rel].iter().collect();
            if let Some((_, display)) = inner.split_once('|') {
                after_brackets.push_str(display);
            } else {
                after_brackets.push_str(&inner);
            }
            i = i + 2 + close_rel;
            continue;
        }
        after_brackets.push(chars[i]);
        i += 1;
    }

    // Pass 2: resolve `<tag>{inner}` (e.g. `<underline>{Fire Spell on Hit}`).
    let mut out = String::with_capacity(after_brackets.len());
    let bchars: Vec<char> = after_brackets.chars().collect();
    let mut j = 0;
    while j < bchars.len() {
        if bchars[j] == '<'
            && let Some(gt_rel) = bchars[j + 1..].iter().position(|&c| c == '>')
        {
            let gt_idx = j + 1 + gt_rel;
            if gt_idx + 1 < bchars.len() && bchars[gt_idx + 1] == '{' {
                // Find matching `}` respecting nested braces.
                let mut depth = 1usize;
                let mut k = gt_idx + 2;
                while k < bchars.len() && depth > 0 {
                    if bchars[k] == '{' {
                        depth += 1;
                    } else if bchars[k] == '}' {
                        depth -= 1;
                    }
                    k += 1;
                }
                if depth == 0 {
                    let inner: String = bchars[gt_idx + 2..k - 1].iter().collect();
                    out.push_str(&clean_skilltree_stat_text(&inner));
                    j = k;
                    continue;
                }
            }
        }
        out.push(bchars[j]);
        j += 1;
    }

    out
}

/// Computes lowercase hexadecimal SHA-256 digest (FIPS 180-4) with zero external crates.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

fn utc_now_iso8601() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil-from-days algorithm (days since 1970-01-01).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn clean_skilltree_stat_text_strips_brackets_and_markup() {
        assert_eq!(
            clean_skilltree_stat_text("[Minion|Minions] deal 10% increased [Spell] Damage"),
            "Minions deal 10% increased Spell Damage"
        );
        assert_eq!(
            clean_skilltree_stat_text("Grants Skill: <underline>{Fire Spell on Hit}"),
            "Grants Skill: Fire Spell on Hit"
        );
        assert_eq!(
            clean_skilltree_stat_text(
                "While you are not on [LowMana|Low Mana], gain [UnholyMight|Unholy Might]"
            ),
            "While you are not on Low Mana, gain Unholy Might"
        );
    }

    #[test]
    fn overlay_validation_enforces_required_provenance() {
        let valid: OverlayFile = toml::from_str(
            r#"
schema_version = 1
target_patch = "1.0"

[[entities]]
kind = "unique"
id = "Test Dagger, Kris"
name = "Test Dagger"
source_url = "https://poe2db.tw/us/Test_Dagger"
verified_on = "2026-12-12"
tags = ["dagger"]

[entities.payload]
base_name = "Kris"
"#,
        )
        .expect("parse valid overlay");
        valid.validate().expect("valid overlay passes");

        let bad_url: OverlayFile = toml::from_str(
            r#"
schema_version = 1
target_patch = "1.0"

[[entities]]
kind = "unique"
id = "Test Dagger, Kris"
name = "Test Dagger"
source_url = "not-a-url"
verified_on = "2026-12-12"

[entities.payload]
base_name = "Kris"
"#,
        )
        .expect("parse");
        assert!(bad_url.validate().is_err());

        let bad_date: OverlayFile = toml::from_str(
            r#"
schema_version = 1
target_patch = "1.0"

[[entities]]
kind = "unique"
id = "Test Dagger, Kris"
name = "Test Dagger"
source_url = "https://poe2db.tw/us/Test_Dagger"
verified_on = "12/12/2026"

[entities.payload]
base_name = "Kris"
"#,
        )
        .expect("parse");
        assert!(bad_date.validate().is_err());

        // H10: Impossible calendar dates (2026-99-99, non-leap 2026-02-29, 2026-04-31) must fail.
        for bad in ["2026-99-99", "2026-00-10", "2026-13-01", "2026-02-29", "2026-04-31"] {
            assert!(
                !is_iso_date(bad),
                "invalid calendar date '{bad}' must be rejected"
            );
        }
        assert!(is_iso_date("2024-02-29"), "leap day 2024-02-29 must be valid");
        assert!(is_iso_date("2026-12-12"), "2026-12-12 must be valid");

        // H10: Duplicate overlay keys must be rejected.
        let dup_keys: OverlayFile = toml::from_str(
            r#"
schema_version = 1
target_patch = "1.0"

[[entities]]
kind = "unique"
id = "Dup Dagger, Kris"
name = "Dup Dagger"
source_url = "https://poe2db.tw/us/Dup_Dagger"
verified_on = "2026-12-12"

[entities.payload]
base_name = "Kris"

[[entities]]
kind = "unique"
id = "Dup Dagger, Kris"
name = "Dup Dagger 2"
scope = "custom"
source_url = "https://poe2db.tw/us/Dup_Dagger"
verified_on = "2026-12-12"

[entities.payload]
base_name = "Kris"
"#,
        )
        .expect("parse dup overlay");
        assert!(
            dup_keys.validate().is_err(),
            "duplicate overlay unique key must fail validation"
        );
    }

    #[test]
    fn overlay_merge_fills_missing_and_lets_upstream_win() {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("overlay_test.db");
        let db = IndexDb::create_fresh_for_ingest(&db_path).expect("create db");

        // Seed one upstream unique entity.
        db.connection()
            .execute(
                "INSERT INTO entities (kind, id, name, scope, json) VALUES ('unique', ?1, ?2, '', ?3)",
                params![
                    "Astramentis, Stellar Amulet",
                    "Astramentis",
                    r#"{"source":"upstream"}"#
                ],
            )
            .expect("seed upstream");

        let overlay: OverlayFile = toml::from_str(
            r#"
schema_version = 1
target_patch = "1.0"

[[entities]]
kind = "unique"
id = "Astramentis, Stellar Amulet"
name = "Astramentis Overlay Override Attempt"
source_url = "https://poe2db.tw/us/Astramentis"
verified_on = "2026-12-12"

[entities.payload]
source = "overlay"

[[entities]]
kind = "unique"
id = "Nightshade Edge, Glass Shank"
name = "Nightshade Edge"
source_url = "https://poe2db.tw/us/Nightshade_Edge"
verified_on = "2026-12-12"
tags = ["dagger", "poison"]
body = "Adds 12 to 24 Chaos Damage"

[entities.payload]
base_name = "Glass Shank"
category = "dagger"

[[entities.coverage]]
line = "Adds 12 to 24 Chaos Damage"
status = "none"
"#,
        )
        .expect("parse overlay");
        overlay.validate().expect("valid");

        let summary = apply_overlay(db.connection(), &overlay, "test.toml", "deadbeef")
            .expect("apply overlay");
        assert_eq!(summary.total_entries, 2);
        assert_eq!(summary.applied, 1);
        assert_eq!(summary.superseded, 1);
        assert_eq!(
            summary.superseded_ids,
            vec!["unique:Astramentis, Stellar Amulet".to_string()]
        );

        // Upstream Astramentis must remain untouched.
        let upstream = db
            .get_entity("unique", "Astramentis, Stellar Amulet", "")
            .expect("get upstream")
            .expect("exists");
        assert_eq!(upstream.name, "Astramentis");
        assert_eq!(upstream.json["source"], "upstream");

        // Missing entity must be inserted with _overlay provenance, FTS entry, and coverage.
        let added = db
            .get_entity("unique", "Nightshade Edge, Glass Shank", "")
            .expect("get added")
            .expect("exists");
        assert_eq!(added.name, "Nightshade Edge");
        assert_eq!(
            added.json["_overlay"]["source_url"],
            "https://poe2db.tw/us/Nightshade_Edge"
        );
        let cov = db
            .entity_coverage("unique", "Nightshade Edge, Glass Shank", "")
            .expect("cov");
        assert_eq!(cov.len(), 1);
        assert_eq!(cov[0].status, "none");

        let fts_hit: String = db
            .connection()
            .query_row(
                "SELECT id FROM search_fts WHERE search_fts MATCH 'nightshade' AND kind = 'unique'",
                [],
                |r| r.get(0),
            )
            .expect("fts hit");
        assert_eq!(fts_hit, "Nightshade Edge, Glass Shank");
    }

    #[test]
    fn full_workspace_ingest_matches_spec_2_3_counts() {
        let paths = WorkspacePaths::discover(None).expect("workspace");
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("poe2_test.db");

        let report = run_ingest(
            &paths,
            &IngestOptions {
                db_path: Some(db_path.clone()),
                overlay_path: None,
            },
        )
        .expect("run_ingest");

        // Verify all §2.3 ground-truth counts.
        assert_eq!(report.counts.passives.total_real, 5_422);
        assert_eq!(report.counts.passives.dropped_root, 1);
        assert_eq!(report.counts.passives.dropped_null_id, 170);
        assert_eq!(report.counts.passive_edges, 5_695);
        assert_eq!(report.counts.passives.jewel_sockets, 67);
        assert_eq!(report.counts.passives.notables, 1_326);
        assert_eq!(report.counts.passives.keystones, 38);
        assert_eq!(report.counts.passives.masteries, 435);
        assert_eq!(report.counts.passives.generic_attributes, 305);
        assert_eq!(report.counts.passives.unlock_constraints, 225);
        assert_eq!(report.counts.passives.blighted, 23);
        assert_eq!(report.counts.passives.anoint_recipes, 960);
        assert_eq!(report.counts.passives.free_nodes, 10);
        assert_eq!(report.counts.passives.variant_nodes, 15);
        assert_eq!(report.counts.passives.multiple_choice_nodes, 1);
        assert_eq!(report.counts.passives.multiple_choice_options, 3);
        assert_eq!(report.counts.passives.class_overrides, 221);
        assert_eq!(report.counts.passives.ascendancy_overrides, 13);
        assert_eq!(report.counts.playable_classes, 10);
        assert_eq!(report.counts.ascendancies, 27);

        // Verify non-empty PoB2 gamedata tables.
        assert!(report.counts.gems > 500);
        assert!(report.counts.supports > 600);
        assert_eq!(report.counts.uniques, 443);
        assert!(report.counts.bases > 1_800);
        assert!(report.counts.mods > 3_500);
        assert_eq!(report.counts.quest_rewards, 29);
        assert_eq!(report.counts.inventory_slots, 21);
        assert!(report.counts.config_options > 500);
        assert!(report.counts.coverage_total > 10_000);
        assert_eq!(report.counts.fts_rows, report.counts.entities_total);

        // Spot-check opened DB directly.
        let db = IndexDb::open_readonly(&db_path).expect("open db");
        let meta = db.read_meta().expect("read meta");
        assert_eq!(meta.get("schema_version").map(String::as_str), Some("1"));
        assert_eq!(
            meta.get("pob2_rev").map(String::as_str),
            Some(report.upstream.pob2_rev.as_str())
        );

        // Self-loop node 35653 must NOT have itself as neighbor.
        let n35653 = db.passive_neighbors(35653).expect("neighbors 35653");
        assert!(!n35653.contains(&35653));
        assert!(!n35653.is_empty());

        // Class override (Shadow node 10364) and ascendancy override (Witch3b node 23352).
        let shadow_override = db
            .get_entity("passive", "10364", "Shadow")
            .expect("shadow override")
            .expect("exists");
        assert_eq!(shadow_override.name, "Attack Damage");
        let lich_override = db
            .get_entity("passive", "23352", "Witch3b")
            .expect("witch3b override")
            .expect("exists");
        assert_eq!(lich_override.name, "Rupture the Flesh");

        // FTS5 lookup for Fireball gem.
        let fireball_id: String = db
            .connection()
            .query_row(
                "SELECT id FROM search_fts WHERE search_fts MATCH 'Fireball' AND kind = 'gem' LIMIT 1",
                [],
                |r| r.get(0),
            )
            .expect("fts fireball");
        assert_eq!(fireball_id, "Metadata/Items/Gem/SkillGemFireball");
    }
}
