use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value as JsonValue, json};

use crate::buildspec::{BuildSpec, InputFormat, load_buildspec_input};
use crate::character::{
    CharacterListReport, CharacterUseReport, SnapshotDiffOptions, character_dir,
    diff_snapshots_with_supervisor, get_active_character, list_characters, resolve_spec_target,
    set_active_character, show_character, validate_slug as validate_character_slug,
    ResolvedSpecTarget,
};
use crate::config::WorkspacePaths;
use crate::copilot::{
    DeathDamageKind, DeathDamageType, DeathLogOptions, DeathLogReport, ItemEvalOptions,
    ItemInputSource, evaluate_item_with_supervisor, normalize_raw_item_text,
    read_item_from_clipboard, read_item_from_file, record_death_with_supervisor, validate_slug,
};
use crate::db::{IndexDb, QueryOptions, default_db_path};
use crate::doctor::run_doctor;
use crate::eval::{EvalOptions, evaluate_with_supervisor};
use crate::export::{CANONICAL_MILESTONES, ExportOptions, StagingMode, run_export};
use crate::guardrails::{
    AuditOptions, AuditReport, GuardrailsFile, MilestonesFile, OutputKeyRegistry,
    StarterGearProfileFile, audit_spec_with_supervisor,
};
use crate::optimizer::{
    AnointMetric, AnointOptions, AscendancyMode, OptimizeOptions, SensitivityOptions,
    SensitivitySortBy, SolveTreeOptions, SupportRankMetric, SupportRankOptions,
    optimize_spec_with_supervisor, sensitivity_with_supervisor, solve_tree_with_supervisor,
    supports_with_supervisor,
};
use crate::pob::PobSupervisor;
use crate::synergy::radar::{DEFAULT_LEAGUE, RadarOptions, RadarReport, run_radar};
use crate::synergy::{SynergyOptions, query_synergies};
use crate::tree::{CheckTreeCliReport, PassiveGraph, WeaponSetSplitOptions, check_tree};

use super::protocol::{CallToolResult, ToolDefinition};

/// Canonical ordered list of all 19 MCP tools exposed by `poe2lab mcp` (M6.2 + F12 + M8).
pub const TOOL_NAMES: &[&str] = &[
    "doctor",
    "query",
    "node",
    "eval",
    "check_tree",
    "audit",
    "export",
    "item_eval",
    "death_log",
    "solve_tree",
    "optimize",
    "supports",
    "sensitivity",
    "synergy",
    "radar",
    "character_list",
    "character_show",
    "character_use",
    "snapshot_diff",
];

/// Dispatch error separating JSON-RPC protocol/schema errors (`-32602`) from tool runtime errors
/// (`isError: true`).
#[derive(Debug)]
pub enum ToolDispatchError {
    UnknownTool(String),
    InvalidArguments(String),
    ExecutionFailed(anyhow::Error),
}

/// Session resources passed into tool execution, sharing one persistent [`PobSupervisor`] and
/// cached read-only [`PassiveGraph`] across calls in an MCP session.
pub struct ToolExecutionContext<'a> {
    pub paths: &'a WorkspacePaths,
    pub boot_timeout: Duration,
    pub default_request_timeout: Duration,
    pub supervisor: &'a mut Option<PobSupervisor>,
    pub graph: &'a mut Option<PassiveGraph>,
}

impl<'a> ToolExecutionContext<'a> {
    fn ensure_graph(&mut self) -> Result<&PassiveGraph> {
        if self.graph.is_none() {
            let loaded = PassiveGraph::load_from_workspace(self.paths)?;
            *self.graph = Some(loaded);
        }
        Ok(self.graph.as_ref().expect("graph ensured"))
    }

    fn ensure_supervisor(&mut self) -> Result<&mut PobSupervisor> {
        if self.supervisor.is_none() {
            let sup = PobSupervisor::new(
                self.paths.clone(),
                self.boot_timeout,
                self.default_request_timeout,
            )
            .context("failed to boot persistent PoB2 worker supervisor")?;
            *self.supervisor = Some(sup);
        }
        Ok(self.supervisor.as_mut().expect("supervisor ensured"))
    }

    fn ensure_supervisor_and_graph(&mut self) -> Result<(&mut PobSupervisor, &PassiveGraph)> {
        if self.graph.is_none() {
            let loaded = PassiveGraph::load_from_workspace(self.paths)?;
            *self.graph = Some(loaded);
        }
        if self.supervisor.is_none() {
            let sup = PobSupervisor::new(
                self.paths.clone(),
                self.boot_timeout,
                self.default_request_timeout,
            )
            .context("failed to boot persistent PoB2 worker supervisor")?;
            *self.supervisor = Some(sup);
        }
        Ok((
            self.supervisor.as_mut().expect("supervisor ensured"),
            self.graph.as_ref().expect("graph ensured"),
        ))
    }

    fn with_supervisor<T, F>(&mut self, request_timeout_secs: Option<u64>, f: F) -> Result<T>
    where
        F: FnOnce(&WorkspacePaths, &mut PobSupervisor) -> Result<T>,
    {
        let paths = self.paths;
        let default_timeout = self.default_request_timeout;
        let sup = self.ensure_supervisor()?;
        if let Some(secs) = request_timeout_secs {
            sup.set_request_timeout(Duration::from_secs(secs));
        }
        let res = f(paths, sup);
        if request_timeout_secs.is_some() {
            sup.set_request_timeout(default_timeout);
        }
        res
    }

    fn with_supervisor_and_graph<T, F>(
        &mut self,
        request_timeout_secs: Option<u64>,
        f: F,
    ) -> Result<T>
    where
        F: FnOnce(&WorkspacePaths, &mut PobSupervisor, &PassiveGraph) -> Result<T>,
    {
        let paths = self.paths;
        let default_timeout = self.default_request_timeout;
        let (sup, graph) = self.ensure_supervisor_and_graph()?;
        if let Some(secs) = request_timeout_secs {
            sup.set_request_timeout(Duration::from_secs(secs));
        }
        let res = f(paths, sup, graph);
        if request_timeout_secs.is_some() {
            sup.set_request_timeout(default_timeout);
        }
        res
    }
}

// ---------------------------------------------------------------------------
// Default value helpers matching CLI defaults
// ---------------------------------------------------------------------------

fn default_true() -> bool {
    true
}

fn default_radar_league() -> String {
    DEFAULT_LEAGUE.to_string()
}

fn default_radar_timeout_secs() -> u64 {
    10
}

fn default_doctor_boot_timeout_secs() -> u64 {
    20
}

fn default_limit_20() -> usize {
    20
}

fn default_max_bundle_cost() -> u32 {
    10
}

fn default_ws_max_rounds() -> usize {
    6
}

fn default_ws_max_branch_size() -> usize {
    6
}

fn default_anoint_top() -> usize {
    10
}

fn default_group_1() -> usize {
    1
}

fn default_supports_top() -> usize {
    25
}

fn deserialize_string_or_u64<'de, D>(deserializer: D) -> std::result::Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let val = JsonValue::deserialize(deserializer)?;
    match val {
        JsonValue::String(s) => Ok(s),
        JsonValue::Number(n) if n.is_u64() => Ok(n.to_string()),
        other => Err(serde::de::Error::custom(format!(
            "expected string or non-negative integer for 'id_or_name', got {other}"
        ))),
    }
}

// ---------------------------------------------------------------------------
// Typed tool argument structs (strict schema matching CLI options)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DoctorToolArgs {
    #[serde(default = "default_doctor_boot_timeout_secs")]
    boot_timeout_secs: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct QueryToolArgs {
    text: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default = "default_limit_20")]
    limit: usize,
    #[serde(default)]
    db: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeToolArgs {
    #[serde(deserialize_with = "deserialize_string_or_u64")]
    id_or_name: String,
    #[serde(default)]
    class: Option<String>,
    #[serde(default)]
    db: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EvalToolArgs {
    #[serde(default)]
    input: Option<String>,
    #[serde(default, rename = "char")]
    char_slug: Option<String>,
    #[serde(default)]
    milestone: Option<String>,
    #[serde(default)]
    weapon_set: Option<u8>,
    #[serde(default)]
    main_socket_group: Option<usize>,
    #[serde(default)]
    request_timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckTreeToolArgs {
    #[serde(default)]
    spec: Option<String>,
    #[serde(default, rename = "char")]
    char_slug: Option<String>,
    #[serde(default)]
    milestone: Option<String>,
    #[serde(default)]
    strict_ws_pool: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AuditToolArgs {
    #[serde(default)]
    spec: Option<String>,
    #[serde(default, rename = "char")]
    char_slug: Option<String>,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    milestone: Option<String>,
    #[serde(default)]
    strict_ws_pool: bool,
    #[serde(default)]
    request_timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportToolArgs {
    #[serde(default)]
    spec: Option<String>,
    #[serde(default, rename = "char")]
    char_slug: Option<String>,
    #[serde(default)]
    out: Option<PathBuf>,
    #[serde(default)]
    install: bool,
    #[serde(default)]
    create: bool,
    #[serde(default)]
    install_dir: Option<PathBuf>,
    #[serde(default)]
    milestones: Option<Vec<String>>,
    #[serde(default)]
    unified_level_interval: bool,
    #[serde(default)]
    link: Option<String>,
    #[serde(default)]
    strict_ws_pool: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemEvalToolArgs {
    #[serde(default)]
    build: Option<String>,
    #[serde(default, rename = "char")]
    char_slug: Option<String>,
    #[serde(default)]
    item: Option<PathBuf>,
    #[serde(default)]
    item_text: Option<String>,
    #[serde(default)]
    clipboard: bool,
    #[serde(default)]
    slot: Option<String>,
    #[serde(default)]
    milestone: Option<String>,
    #[serde(default)]
    request_timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeathLogToolArgs {
    #[serde(default)]
    build: Option<String>,
    #[serde(default, rename = "char")]
    char_slug: Option<String>,
    damage_type: String,
    kind: String,
    source: String,
    #[serde(default)]
    area_mods: Vec<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    milestone: Option<String>,
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    audit_file: Option<PathBuf>,
    #[serde(default)]
    log_file: Option<PathBuf>,
    #[serde(default)]
    no_eval: bool,
    #[serde(default)]
    request_timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SolveTreeToolArgs {
    #[serde(default)]
    spec: Option<String>,
    #[serde(default, rename = "char")]
    char_slug: Option<String>,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    milestone: Option<String>,
    #[serde(default)]
    seed: u64,
    #[serde(default)]
    exploration_noise: f64,
    #[serde(default)]
    extra_required: Vec<u32>,
    #[serde(default)]
    blocked_nodes: Vec<u32>,
    #[serde(default)]
    enumerate_ascendancy: bool,
    #[serde(default)]
    include_unverified_ascendancy: bool,
    #[serde(default)]
    backbone_only: bool,
    #[serde(default = "default_max_bundle_cost")]
    max_bundle_cost: u32,
    #[serde(default)]
    max_candidates: Option<usize>,
    #[serde(default)]
    max_main_points: Option<u32>,
    #[serde(default = "default_true")]
    allow_keystones: bool,
    #[serde(default = "default_true")]
    fill_remaining_small_nodes: bool,
    #[serde(default)]
    benchmark_jewel: Option<String>,
    #[serde(default)]
    skip_attributes: bool,
    #[serde(default)]
    weapon_set_split: bool,
    #[serde(default)]
    strict_ws_pool: bool,
    #[serde(default)]
    allow_unverified: bool,
    #[serde(default)]
    out: Option<PathBuf>,
    #[serde(default)]
    request_timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OptimizeToolArgs {
    #[serde(default)]
    spec: Option<String>,
    #[serde(default, rename = "char")]
    char_slug: Option<String>,
    #[serde(default)]
    seed: u64,
    #[serde(default)]
    milestone: Option<String>,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    exploration_noise: f64,
    #[serde(default)]
    extra_required: Vec<u32>,
    #[serde(default)]
    blocked_nodes: Vec<u32>,
    #[serde(default)]
    enumerate_ascendancy: bool,
    #[serde(default)]
    include_unverified_ascendancy: bool,
    #[serde(default = "default_max_bundle_cost")]
    max_bundle_cost: u32,
    #[serde(default)]
    max_candidates: Option<usize>,
    #[serde(default)]
    max_main_points: Option<u32>,
    #[serde(default = "default_true")]
    allow_keystones: bool,
    #[serde(default = "default_true")]
    fill_remaining_small_nodes: bool,
    #[serde(default)]
    benchmark_jewel: Option<String>,
    #[serde(default)]
    skip_weapon_set_split: bool,
    #[serde(default = "default_ws_max_rounds")]
    ws_max_rounds: usize,
    #[serde(default = "default_ws_max_branch_size")]
    ws_max_branch_size: usize,
    #[serde(default)]
    skip_anoint: bool,
    #[serde(default)]
    anoint_metric: AnointMetric,
    #[serde(default = "default_anoint_top")]
    anoint_top: usize,
    #[serde(default)]
    include_unverified_anoints: bool,
    #[serde(default)]
    apply_anoint: bool,
    #[serde(default)]
    strict_ws_pool: bool,
    #[serde(default)]
    allow_unverified: bool,
    #[serde(default)]
    out: Option<PathBuf>,
    #[serde(default)]
    request_timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SupportsToolArgs {
    #[serde(default)]
    spec: Option<String>,
    #[serde(default, rename = "char")]
    char_slug: Option<String>,
    #[serde(default = "default_group_1")]
    group: usize,
    #[serde(default)]
    replace_gem: Option<usize>,
    #[serde(default)]
    milestone: Option<String>,
    #[serde(default)]
    weapon_set: Option<u8>,
    #[serde(default)]
    metric: SupportRankMetric,
    #[serde(default = "default_supports_top")]
    top: usize,
    #[serde(default)]
    candidate_supports: Vec<String>,
    #[serde(default)]
    include_same_family: bool,
    #[serde(default)]
    exclude_conditional: bool,
    #[serde(default)]
    exclude_unverified: bool,
    #[serde(default)]
    level: Option<u32>,
    #[serde(default)]
    quality: u32,
    #[serde(default)]
    request_timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SensitivityToolArgs {
    #[serde(default)]
    spec: Option<String>,
    #[serde(default, rename = "char")]
    char_slug: Option<String>,
    #[serde(default)]
    milestone: Option<String>,
    #[serde(default)]
    weapon_set: Option<u8>,
    #[serde(default)]
    group: Option<usize>,
    #[serde(default)]
    sort: SensitivitySortBy,
    #[serde(default = "default_true")]
    use_full_dps: bool,
    #[serde(default)]
    request_timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SynergyToolArgs {
    #[serde(default)]
    mechanic: Option<String>,
    #[serde(default)]
    include_unverified: bool,
    #[serde(default = "default_limit_20")]
    limit: usize,
    #[serde(default)]
    db: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RadarToolArgs {
    #[serde(default = "default_radar_league")]
    league: String,
    #[serde(default)]
    skill: Option<String>,
    #[serde(default)]
    unique: Option<String>,
    #[serde(default)]
    offline: bool,
    #[serde(default)]
    snapshot: Option<PathBuf>,
    #[serde(default)]
    no_cache: bool,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default = "default_radar_timeout_secs")]
    timeout_secs: u64,
    #[serde(default)]
    db: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CharacterListToolArgs {
    #[serde(default)]
    include_archived: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CharacterShowToolArgs {
    #[serde(default)]
    slug: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CharacterUseToolArgs {
    slug: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotDiffToolArgs {
    #[serde(default, rename = "char")]
    char_slug: Option<String>,
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    milestone: Option<String>,
    #[serde(default)]
    request_timeout_secs: Option<u64>,
}

// ---------------------------------------------------------------------------
// Tool catalog (`tools/list`)
// ---------------------------------------------------------------------------

pub fn list_tool_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "doctor".to_string(),
            description: "Verify pinned vendor checkouts, compiled LuaJIT + lua-utf8 runtime, headless PoB2 worker boot/clean-vendor invariant, and WSL2 interop.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "boot_timeout_secs": {
                        "type": "integer",
                        "minimum": 1,
                        "default": 20,
                        "description": "Timeout in seconds waiting for the headless PoB2 worker hello frame."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "query".to_string(),
            description: "Search the local PoE 2 v1.0 SQLite + FTS5 mechanics index (gems, supports, uniques, bases, mods, passives, ascendancies) with PoB2 parse-coverage metadata.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "text": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Search text (quotes preserved; supports uppercase OR/AND and trailing * prefixes)."
                    },
                    "kind": {
                        "type": "string",
                        "description": "Optional entity kind filter (gem, support, skill, unique, base, mod, passive, ascendancy, quest_reward, inventory_slot, config_option)."
                    },
                    "scope": {
                        "type": "string",
                        "description": "Optional entity scope filter (e.g. Shadow, Duelist, Witch3b, Item, Charm, Act 1)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "default": 20,
                        "description": "Maximum number of ranked hits to return."
                    },
                    "db": {
                        "type": "string",
                        "description": "Optional override path to SQLite mechanics index (defaults to data/poe2.db)."
                    }
                },
                "required": ["text"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "node".to_string(),
            description: "Inspect a passive tree node by numeric GGG ID or exact name, resolving optional class/ascendancy overridePairs, neighbors, unlockConstraint, anoint recipe, variants, and PoB2 parse coverage.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id_or_name": {
                        "type": ["string", "integer"],
                        "minLength": 1,
                        "minimum": 0,
                        "description": "Passive node numeric GGG ID (e.g. \"50042\" or 50042) or exact name (e.g. \"Manifold Master\", \"From the Shadows\")."
                    },
                    "class": {
                        "type": "string",
                        "description": "Optional class or ascendancy name/ID to apply overridePairs (e.g. Shadow, Duelist, Witch3b)."
                    },
                    "db": {
                        "type": "string",
                        "description": "Optional override path to SQLite mechanics index (defaults to data/poe2.db)."
                    }
                },
                "required": ["id_or_name"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "eval".to_string(),
            description: "Evaluate a BuildSpec (.toml/.json), PoB2 XML (file or inline), PoB2 share code, or character profile against the persistent headless PathOfBuilding-PoE2 engine, returning full outputs, warnings, and coverage flags.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "input": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code (omit to use 'char', POE2LAB_CHAR, or builds/.active)."
                    },
                    "char": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Optional character slug under builds/<slug>/ (overrides POE2LAB_CHAR and builds/.active)."
                    },
                    "milestone": {
                        "type": "string",
                        "description": "Optional milestone checkpoint context (act1, act3, act6, early-maps, endgame)."
                    },
                    "weapon_set": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 3,
                        "description": "Optional weapon set to evaluate (1, 2, or 3)."
                    },
                    "main_socket_group": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional 1-based main socket group index to evaluate."
                    },
                    "request_timeout_secs": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional per-request worker RPC timeout override in seconds."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "check_tree".to_string(),
            description: "Validate a build's passive tree against all 8 PoE 2 v1.0 legality rules (connectivity, global nodes, point/weapon-set budgets, Weapon Set 3 grant, ascendancy points, unlockConstraint gates, choices, item-granted nodes).".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "spec": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code (omit to use 'char', POE2LAB_CHAR, or builds/.active)."
                    },
                    "char": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Optional character slug under builds/<slug>/ (overrides POE2LAB_CHAR and builds/.active)."
                    },
                    "milestone": {
                        "type": "string",
                        "description": "Optional milestone checkpoint context (act1, act3, act6, early-maps, endgame)."
                    },
                    "strict_ws_pool": {
                        "type": "boolean",
                        "default": false,
                        "description": "Opt in to Rule 3 strict_ws_pool check (m <= max(0, level - 1 + E))."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "audit".to_string(),
            description: "Run the 6-pass Anti-PoB-Warrior guardrail audit (tree legality precondition, model coverage, honest uptime config, starter-gear gate, survivability floors, multi-weapon-set resources, and playability) using the persistent PoB2 worker.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "spec": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code (omit to use 'char', POE2LAB_CHAR, or builds/.active)."
                    },
                    "char": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Optional character slug under builds/<slug>/ (overrides POE2LAB_CHAR and builds/.active)."
                    },
                    "profile": {
                        "type": "string",
                        "enum": ["balanced", "relaxed", "active"],
                        "description": "Optional guardrail profile override (defaults to spec.meta.profile or balanced)."
                    },
                    "milestone": {
                        "type": "string",
                        "description": "Optional milestone checkpoint override (act1, act3, act6, early-maps, endgame)."
                    },
                    "strict_ws_pool": {
                        "type": "boolean",
                        "default": false,
                        "description": "Opt in to Rule 3 strict_ws_pool check."
                    },
                    "request_timeout_secs": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional per-request worker RPC timeout override in seconds."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "export".to_string(),
            description: "Export a PoB2 share code and strict GGG .build v1 milestone files (with optional WSL2 Windows BuildPlanner installation).".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "spec": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code (omit to use 'char', POE2LAB_CHAR, or builds/.active)."
                    },
                    "char": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Optional character slug under builds/<slug>/ (overrides POE2LAB_CHAR and builds/.active)."
                    },
                    "out": {
                        "type": "string",
                        "description": "Optional output directory override (defaults to builds/<slug>/export/)."
                    },
                    "install": {
                        "type": "boolean",
                        "default": false,
                        "description": "Copy exported .build files to the Windows BuildPlanner directory via /mnt/c."
                    },
                    "create": {
                        "type": "boolean",
                        "default": false,
                        "description": "Allow install to create the BuildPlanner directory if it does not exist yet."
                    },
                    "install_dir": {
                        "type": "string",
                        "description": "Explicit target directory override for install."
                    },
                    "milestones": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional list of specific milestones to stage (act1, act3, act6, early-maps, endgame)."
                    },
                    "unified_level_interval": {
                        "type": "boolean",
                        "default": false,
                        "description": "Emit a single unified .build file using level_interval spans instead of one file per milestone."
                    },
                    "link": {
                        "type": "string",
                        "description": "Optional reference URL written into the GGG .build link field."
                    },
                    "strict_ws_pool": {
                        "type": "boolean",
                        "default": false,
                        "description": "Opt in to Rule 3 strict_ws_pool check when deriving milestone prefix trees."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "item_eval".to_string(),
            description: "Compare a candidate item (file path, raw inline item text, or Windows clipboard) against a build across every active weapon set via PoB2's item parser and Tier A deltas, surfacing unparsed/partial lines.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "build": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code (omit to use 'char', POE2LAB_CHAR, or builds/.active)."
                    },
                    "char": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Optional character slug under builds/<slug>/ (overrides POE2LAB_CHAR and builds/.active)."
                    },
                    "item": {
                        "type": "string",
                        "description": "Path to a file containing raw PoE 2 / PoB2 item text (mutually exclusive with item_text and clipboard)."
                    },
                    "item_text": {
                        "type": "string",
                        "description": "Raw PoE 2 / PoB2 item text passed inline (mutually exclusive with item and clipboard)."
                    },
                    "clipboard": {
                        "type": "boolean",
                        "default": false,
                        "description": "Read raw item text from the Windows clipboard via WSL2 powershell.exe (mutually exclusive with item and item_text)."
                    },
                    "slot": {
                        "type": "string",
                        "description": "Optional explicit PoB2 equipment slot override (e.g. \"Helmet\", \"Ring 2\", \"Weapon 1 Swap\")."
                    },
                    "milestone": {
                        "type": "string",
                        "description": "Optional milestone checkpoint override (act1, act3, act6, early-maps, endgame)."
                    },
                    "request_timeout_secs": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional per-request worker RPC timeout override in seconds."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "death_log".to_string(),
            description: "Append a structured death record to builds/<slug>/deaths.jsonl and map it against Pass 4 survivability floors (reusing cached audit data or the persistent PoB2 worker).".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "build": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code (omit to use 'char', POE2LAB_CHAR, or builds/.active)."
                    },
                    "char": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Optional character slug under builds/<slug>/ (overrides POE2LAB_CHAR and builds/.active)."
                    },
                    "damage_type": {
                        "type": "string",
                        "enum": [
                            "physical", "fire", "cold", "lightning", "chaos",
                            "elemental", "bleed", "poison", "ignite", "freeze",
                            "stun", "mixed", "unknown"
                        ],
                        "description": "Fatal damage type (also accepts CLI aliases like phys, light, elem, bleeding, burn)."
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["hit", "dot"],
                        "description": "Damage delivery kind ('hit' or 'dot')."
                    },
                    "source": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Source of the lethal hit or DoT (e.g. \"Pinnacle Boss Slam\")."
                    },
                    "area_mods": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional active area/map modifiers."
                    },
                    "notes": {
                        "type": "string",
                        "description": "Optional free-form notes about the death."
                    },
                    "profile": {
                        "type": "string",
                        "enum": ["balanced", "relaxed", "active"],
                        "description": "Optional guardrail profile override."
                    },
                    "milestone": {
                        "type": "string",
                        "description": "Optional milestone checkpoint override (act1, act3, act6, early-maps, endgame)."
                    },
                    "slug": {
                        "type": "string",
                        "description": "Optional build slug override used for builds/<slug>/deaths.jsonl."
                    },
                    "audit_file": {
                        "type": "string",
                        "description": "Optional path to a saved poe2lab audit --json report to cross-reference Pass 4 floors."
                    },
                    "log_file": {
                        "type": "string",
                        "description": "Optional override for the output JSONL file path (defaults to builds/<slug>/deaths.jsonl)."
                    },
                    "no_eval": {
                        "type": "boolean",
                        "default": false,
                        "description": "Skip live PoB2 Pass 4 evaluation when no cached audit JSON exists (map against profile floors only)."
                    },
                    "request_timeout_secs": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional per-request worker RPC timeout override in seconds."
                    }
                },
                "required": ["damage_type", "kind", "source"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "solve_tree".to_string(),
            description: "Solve a legal PoE 2 v1.0 passive tree (Ascendancy -> KMB Steiner backbone -> Greedy path-bundle fill -> Generic attributes -> optional Weapon-Set split) using the persistent PoB2 worker.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "spec": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code (omit to use 'char', POE2LAB_CHAR, or builds/.active)."
                    },
                    "char": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Optional character slug under builds/<slug>/ (overrides POE2LAB_CHAR and builds/.active)."
                    },
                    "profile": {
                        "type": "string",
                        "enum": ["balanced", "relaxed", "active"],
                        "description": "Optional guardrail profile override."
                    },
                    "milestone": {
                        "type": "string",
                        "description": "Optional milestone checkpoint override (act1, act3, act6, early-maps, endgame)."
                    },
                    "seed": {
                        "type": "integer",
                        "minimum": 0,
                        "default": 0,
                        "description": "Deterministic RNG seed."
                    },
                    "exploration_noise": {
                        "type": "number",
                        "minimum": 0.0,
                        "maximum": 0.25,
                        "default": 0.0,
                        "description": "Relative seeded exploration perturbation in [0.0, 0.25]."
                    },
                    "extra_required": {
                        "type": "array",
                        "items": { "type": "integer", "minimum": 0 },
                        "description": "Additional required passive node IDs merged with spec.tree.required."
                    },
                    "blocked_nodes": {
                        "type": "array",
                        "items": { "type": "integer", "minimum": 0 },
                        "description": "Passive node IDs excluded from traversal/allocation."
                    },
                    "enumerate_ascendancy": {
                        "type": "boolean",
                        "default": false,
                        "description": "Enumerate maximal legal ascendancy allocations instead of preserving spec ascendancy."
                    },
                    "include_unverified_ascendancy": {
                        "type": "boolean",
                        "default": false,
                        "description": "Include ascendancy nodes with partial/unparsed PoB2 coverage during ascendancy enumeration."
                    },
                    "backbone_only": {
                        "type": "boolean",
                        "default": false,
                        "description": "Stop after Stage 2 KMB Steiner backbone without greedy fill, attributes, or WS split."
                    },
                    "max_bundle_cost": {
                        "type": "integer",
                        "minimum": 0,
                        "default": 10,
                        "description": "Maximum hop-cost per greedy candidate path bundle."
                    },
                    "max_candidates": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Optional cap on greedy path-bundle candidates scored per iteration."
                    },
                    "max_main_points": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Optional cap on Weapon Set 0 main-tree passive points."
                    },
                    "allow_keystones": {
                        "type": "boolean",
                        "default": true,
                        "description": "Allow Keystones as greedy path-bundle targets."
                    },
                    "fill_remaining_small_nodes": {
                        "type": "boolean",
                        "default": true,
                        "description": "Enable 1-hop small passive fallback when no notable/keystone/socket fits remaining budget."
                    },
                    "benchmark_jewel": {
                        "type": "string",
                        "enum": ["ruby", "emerald", "sapphire"],
                        "description": "Optional explicit benchmark rare jewel base from profiles/starter_gear.toml."
                    },
                    "skip_attributes": {
                        "type": "boolean",
                        "default": false,
                        "description": "Skip Stage 4 generic attribute assignment."
                    },
                    "weapon_set_split": {
                        "type": "boolean",
                        "default": false,
                        "description": "Also run Stage 5 Weapon-Set split after attribute solving."
                    },
                    "strict_ws_pool": {
                        "type": "boolean",
                        "default": false,
                        "description": "Opt in to Rule 3 strict_ws_pool check."
                    },
                    "allow_unverified": {
                        "type": "boolean",
                        "default": false,
                        "description": "Allow solving builds flagged engine_unverified by Pass 1 (exploratory override)."
                    },
                    "out": {
                        "type": "string",
                        "description": "Optional file path (.toml or .json) to write the solved BuildSpec."
                    },
                    "request_timeout_secs": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional per-request worker RPC timeout override in seconds."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "optimize".to_string(),
            description: "Run the full M5 optimization pipeline (Ascendancy -> Steiner backbone -> Greedy fill -> Attributes -> Weapon-Set split -> Anoint proposal -> Tier C 6-pass audit in starter & target gear) using the persistent PoB2 worker.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "spec": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code (omit to use 'char', POE2LAB_CHAR, or builds/.active)."
                    },
                    "char": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Optional character slug under builds/<slug>/ (overrides POE2LAB_CHAR and builds/.active)."
                    },
                    "seed": {
                        "type": "integer",
                        "minimum": 0,
                        "default": 0,
                        "description": "Deterministic RNG seed."
                    },
                    "milestone": {
                        "type": "string",
                        "description": "Optional milestone checkpoint override (act1, act3, act6, early-maps, endgame)."
                    },
                    "profile": {
                        "type": "string",
                        "enum": ["balanced", "relaxed", "active"],
                        "description": "Optional guardrail profile override."
                    },
                    "exploration_noise": {
                        "type": "number",
                        "minimum": 0.0,
                        "maximum": 0.25,
                        "default": 0.0,
                        "description": "Relative seeded exploration perturbation in [0.0, 0.25]."
                    },
                    "extra_required": {
                        "type": "array",
                        "items": { "type": "integer", "minimum": 0 },
                        "description": "Additional required passive node IDs merged with spec.tree.required."
                    },
                    "blocked_nodes": {
                        "type": "array",
                        "items": { "type": "integer", "minimum": 0 },
                        "description": "Passive node IDs excluded from traversal/allocation."
                    },
                    "enumerate_ascendancy": {
                        "type": "boolean",
                        "default": false,
                        "description": "Enumerate maximal legal ascendancy allocations instead of preserving spec ascendancy."
                    },
                    "include_unverified_ascendancy": {
                        "type": "boolean",
                        "default": false,
                        "description": "Include ascendancy nodes with partial/unparsed PoB2 coverage during ascendancy enumeration."
                    },
                    "max_bundle_cost": {
                        "type": "integer",
                        "minimum": 0,
                        "default": 10,
                        "description": "Maximum hop-cost per greedy candidate path bundle."
                    },
                    "max_candidates": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Optional cap on greedy path-bundle candidates scored per iteration."
                    },
                    "max_main_points": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Optional cap on Weapon Set 0 main-tree passive points."
                    },
                    "allow_keystones": {
                        "type": "boolean",
                        "default": true,
                        "description": "Allow Keystones as greedy path-bundle targets."
                    },
                    "fill_remaining_small_nodes": {
                        "type": "boolean",
                        "default": true,
                        "description": "Enable 1-hop small passive fallback when no notable/keystone/socket fits remaining budget."
                    },
                    "benchmark_jewel": {
                        "type": "string",
                        "enum": ["ruby", "emerald", "sapphire"],
                        "description": "Optional explicit benchmark rare jewel base from profiles/starter_gear.toml."
                    },
                    "skip_weapon_set_split": {
                        "type": "boolean",
                        "default": false,
                        "description": "Skip Stage 5 Weapon-Set split."
                    },
                    "ws_max_rounds": {
                        "type": "integer",
                        "minimum": 0,
                        "default": 6,
                        "description": "Maximum iterative rounds for Stage 5 Weapon-Set split."
                    },
                    "ws_max_branch_size": {
                        "type": "integer",
                        "minimum": 0,
                        "default": 6,
                        "description": "Maximum branch size for Stage 5 Weapon-Set split."
                    },
                    "skip_anoint": {
                        "type": "boolean",
                        "default": false,
                        "description": "Skip Stage 6 amulet anoint proposal."
                    },
                    "anoint_metric": {
                        "type": "string",
                        "enum": ["full_dps", "combined_dps", "total_ehp", "balanced"],
                        "default": "full_dps",
                        "description": "Ranking metric for Stage 6 amulet anoint proposal."
                    },
                    "anoint_top": {
                        "type": "integer",
                        "minimum": 0,
                        "default": 10,
                        "description": "Number of top anoint recommendations to return (0 = return all evaluated)."
                    },
                    "include_unverified_anoints": {
                        "type": "boolean",
                        "default": false,
                        "description": "Include notables with partial/unparsed PoB2 coverage in Stage 6 anoint ranking."
                    },
                    "apply_anoint": {
                        "type": "boolean",
                        "default": false,
                        "description": "Apply the Tier-C-verified #1 anoint directly to the equipped Amulet before final audit."
                    },
                    "strict_ws_pool": {
                        "type": "boolean",
                        "default": false,
                        "description": "Opt in to Rule 3 strict_ws_pool check."
                    },
                    "allow_unverified": {
                        "type": "boolean",
                        "default": false,
                        "description": "Allow optimizing builds flagged engine_unverified by Pass 1 (exploratory override)."
                    },
                    "out": {
                        "type": "string",
                        "description": "Optional file path (.toml or .json) to write the optimized BuildSpec."
                    },
                    "request_timeout_secs": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional per-request worker RPC timeout override in seconds."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "supports".to_string(),
            description: "Rank PoB2-compatible support gems for a socket group via Tier B mutations using the persistent PoB2 worker, reporting exact DPS, Spirit, Mana, and attribute deltas plus conditional-padding flags.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "spec": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code (omit to use 'char', POE2LAB_CHAR, or builds/.active)."
                    },
                    "char": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Optional character slug under builds/<slug>/ (overrides POE2LAB_CHAR and builds/.active)."
                    },
                    "group": {
                        "type": "integer",
                        "minimum": 1,
                        "default": 1,
                        "description": "1-based socket group index in spec.skills to rank supports for."
                    },
                    "replace_gem": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional 1-based gem index inside the socket group to replace (default: append new slot)."
                    },
                    "milestone": {
                        "type": "string",
                        "description": "Optional milestone checkpoint override (act1, act3, act6, early-maps, endgame)."
                    },
                    "weapon_set": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 3,
                        "description": "Optional weapon set override (1, 2, or 3)."
                    },
                    "metric": {
                        "type": "string",
                        "enum": ["combined_dps", "full_dps", "total_dps", "total_dot_dps"],
                        "default": "combined_dps",
                        "description": "Primary DPS metric used to rank candidate supports."
                    },
                    "top": {
                        "type": "integer",
                        "minimum": 0,
                        "default": 25,
                        "description": "Maximum number of ranked supports returned (0 = return all evaluated)."
                    },
                    "candidate_supports": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional explicit list of support gameId(s) to evaluate."
                    },
                    "include_same_family": {
                        "type": "boolean",
                        "default": false,
                        "description": "Include supports already in the group or sharing a gem_family with an existing support."
                    },
                    "exclude_conditional": {
                        "type": "boolean",
                        "default": false,
                        "description": "Exclude conditional-padding supports instead of merely flagging them."
                    },
                    "exclude_unverified": {
                        "type": "boolean",
                        "default": false,
                        "description": "Exclude supports with unsupported stat lines in PoB2 coverage."
                    },
                    "level": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Optional support gem level override."
                    },
                    "quality": {
                        "type": "integer",
                        "minimum": 0,
                        "default": 0,
                        "description": "Support gem quality."
                    },
                    "request_timeout_secs": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional per-request worker RPC timeout override in seconds."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "sensitivity".to_string(),
            description: "Run fixed-probe Tier A affix sensitivity analysis using the persistent PoB2 worker to produce ranked offensive and defensive gear stat weights.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "spec": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code (omit to use 'char', POE2LAB_CHAR, or builds/.active)."
                    },
                    "char": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Optional character slug under builds/<slug>/ (overrides POE2LAB_CHAR and builds/.active)."
                    },
                    "milestone": {
                        "type": "string",
                        "description": "Optional milestone checkpoint override (act1, act3, act6, early-maps, endgame)."
                    },
                    "weapon_set": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 3,
                        "description": "Optional weapon set override (1, 2, or 3)."
                    },
                    "group": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional 1-based main socket group index."
                    },
                    "sort": {
                        "type": "string",
                        "enum": ["combined", "offence", "defence"],
                        "default": "combined",
                        "description": "Primary sort order for sensitivity probes."
                    },
                    "use_full_dps": {
                        "type": "boolean",
                        "default": true,
                        "description": "Score against build-wide FullDPS (true) or socket-group CombinedDPS (false)."
                    },
                    "request_timeout_secs": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional per-request worker RPC timeout override in seconds."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "synergy".to_string(),
            description: "Run saved SQLite/FTS5 synergy queries pairing enablers and payoffs across gems, supports, uniques, ascendancies, and passives, defaulting strictly to full PoB2 parse coverage.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "mechanic": {
                        "type": "string",
                        "description": "Optional mechanic term or saved query ID (e.g. bleed, poison, freeze, armour-break, frenzy-charge, thorns). Omit to scan all saved mechanics."
                    },
                    "include_unverified": {
                        "type": "boolean",
                        "default": false,
                        "description": "Include entities whose PoB2 coverage is partial, none, or no_lines."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "default": 20,
                        "description": "Maximum number of ranked enabler-payoff synergy pairs to return."
                    },
                    "db": {
                        "type": "string",
                        "description": "Optional override path to SQLite mechanics index (defaults to data/poe2.db)."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "radar".to_string(),
            description: "Check Softcore Trade build popularity and Currency Exchange pricing via optional poe.ninja endpoints with clean offline/snapshot fallback and local data/poe2.db cross-referencing.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "league": {
                        "type": "string",
                        "default": DEFAULT_LEAGUE,
                        "description": "Target PoE 2 league name (defaults to Softcore Trade \"Conquerors of Wraeclast\")."
                    },
                    "skill": {
                        "type": "string",
                        "description": "Optional skill gem, support, class, or ascendancy filter."
                    },
                    "unique": {
                        "type": "string",
                        "description": "Optional unique item or exchange item filter."
                    },
                    "offline": {
                        "type": "boolean",
                        "default": false,
                        "description": "Force offline mode without performing HTTP requests even when built with --features radar-live."
                    },
                    "snapshot": {
                        "type": "string",
                        "description": "Optional path to a local RadarSnapshotBundle JSON file for deterministic offline inspection."
                    },
                    "no_cache": {
                        "type": "boolean",
                        "default": false,
                        "description": "Bypass local file cache when running live poe.ninja requests."
                    },
                    "base_url": {
                        "type": "string",
                        "description": "Optional override for the poe.ninja base URL (for testing or local proxy)."
                    },
                    "timeout_secs": {
                        "type": "integer",
                        "minimum": 1,
                        "default": 10,
                        "description": "HTTP request timeout in seconds for live poe.ninja queries."
                    },
                    "db": {
                        "type": "string",
                        "description": "Optional override path to SQLite mechanics index (defaults to data/poe2.db)."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "character_list".to_string(),
            description: "List isolated character workspaces under builds/<slug>/ along with the active character slug.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "include_archived": {
                        "type": "boolean",
                        "default": false,
                        "description": "Include archived character workspaces."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "character_show".to_string(),
            description: "Inspect a character workspace (character.toml metadata, active spec path, snapshot/death/loot counts). Defaults to POE2LAB_CHAR or builds/.active when slug is omitted.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "slug": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Optional character slug (defaults to POE2LAB_CHAR or builds/.active)."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "character_use".to_string(),
            description: "Set the active character slug in builds/.active.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "slug": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Character slug to activate."
                    }
                },
                "required": ["slug"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "snapshot_diff".to_string(),
            description: "Evaluate two character specs/snapshots (defaulting to live vs planned) via the persistent PoB2 worker and return exact DPS, EHP, Max Hit, Spirit, Mana, passive node (resolved via PassiveGraph), gem, and item slot diffs.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "char": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Optional character slug under builds/<slug>/ (overrides POE2LAB_CHAR and builds/.active)."
                    },
                    "from": {
                        "type": "string",
                        "description": "Baseline endpoint (`live`, `planned`, snapshot ID, or build path; defaults to `live`)."
                    },
                    "to": {
                        "type": "string",
                        "description": "Target endpoint (`planned`, `live`, snapshot ID, or build path; defaults to `planned`)."
                    },
                    "milestone": {
                        "type": "string",
                        "description": "Optional milestone override applied to both builds (act1, act3, act6, early-maps, endgame)."
                    },
                    "request_timeout_secs": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional per-request worker RPC timeout override in seconds."
                    }
                },
                "additionalProperties": false
            }),
        },
    ]
}

// ---------------------------------------------------------------------------
// Tool dispatch
// ---------------------------------------------------------------------------

pub fn dispatch_tool(
    ctx: &mut ToolExecutionContext<'_>,
    name: &str,
    raw_arguments: Option<JsonValue>,
) -> std::result::Result<CallToolResult, ToolDispatchError> {
    let args_value = match raw_arguments {
        None | Some(JsonValue::Null) => json!({}),
        Some(val @ JsonValue::Object(_)) => val,
        Some(other) => {
            return Err(ToolDispatchError::InvalidArguments(format!(
                "tool 'arguments' must be a JSON object, got {other}"
            )));
        }
    };

    match name {
        "doctor" => {
            let args: DoctorToolArgs = parse_tool_args(name, args_value)?;
            validate_positive_u64(args.boot_timeout_secs, "boot_timeout_secs")?;
            let report = run_doctor(ctx.paths, Duration::from_secs(args.boot_timeout_secs))
                .map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "query" => {
            let args: QueryToolArgs = parse_tool_args(name, args_value)?;
            if args.text.trim().is_empty() {
                return Err(ToolDispatchError::InvalidArguments(
                    "'text' must not be empty".to_string(),
                ));
            }
            if args.limit == 0 {
                return Err(ToolDispatchError::InvalidArguments(
                    "'limit' must be >= 1".to_string(),
                ));
            }
            let db = open_index_db(ctx.paths, args.db).map_err(ToolDispatchError::ExecutionFailed)?;
            let response = db
                .query(
                    &args.text,
                    &QueryOptions {
                        kind: args.kind,
                        scope: args.scope,
                        limit: args.limit,
                    },
                )
                .map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&response)
        }
        "node" => {
            let args: NodeToolArgs = parse_tool_args(name, args_value)?;
            if args.id_or_name.trim().is_empty() {
                return Err(ToolDispatchError::InvalidArguments(
                    "'id_or_name' must not be empty".to_string(),
                ));
            }
            let db = open_index_db(ctx.paths, args.db).map_err(ToolDispatchError::ExecutionFailed)?;
            let inspection = db
                .inspect_node(&args.id_or_name, args.class.as_deref())
                .map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&inspection)
        }
        "eval" => {
            let args: EvalToolArgs = parse_tool_args(name, args_value)?;
            validate_weapon_set_opt(args.weapon_set)?;
            validate_positive_usize_opt(args.main_socket_group, "main_socket_group")?;
            validate_positive_u64_opt(args.request_timeout_secs, "request_timeout_secs")?;
            let target = resolve_mcp_build_target(
                ctx.paths,
                args.input.as_deref(),
                args.char_slug.as_deref(),
                "input",
            )?;
            let opts = EvalOptions {
                milestone: args.milestone.or(target.default_milestone),
                weapon_set: args.weapon_set,
                main_socket_group: args.main_socket_group,
            };
            let report = ctx
                .with_supervisor(args.request_timeout_secs, |paths, sup| {
                    evaluate_with_supervisor(paths, sup, &target.input, &opts)
                })
                .map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "check_tree" => {
            let args: CheckTreeToolArgs = parse_tool_args(name, args_value)?;
            let target = resolve_mcp_build_target(
                ctx.paths,
                args.spec.as_deref(),
                args.char_slug.as_deref(),
                "spec",
            )?;
            let report =
                execute_check_tree(ctx, target, args).map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "audit" => {
            let args: AuditToolArgs = parse_tool_args(name, args_value)?;
            validate_profile_opt(args.profile.as_deref())?;
            validate_positive_u64_opt(args.request_timeout_secs, "request_timeout_secs")?;
            let target = resolve_mcp_build_target(
                ctx.paths,
                args.spec.as_deref(),
                args.char_slug.as_deref(),
                "spec",
            )?;
            let report =
                execute_audit(ctx, target, args).map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "export" => {
            let args: ExportToolArgs = parse_tool_args(name, args_value)?;
            let target = resolve_mcp_build_target(
                ctx.paths,
                args.spec.as_deref(),
                args.char_slug.as_deref(),
                "spec",
            )?;
            let default_out = match target.slug.as_deref() {
                Some(slug) => Some(
                    character_dir(ctx.paths, slug)
                        .map_err(ToolDispatchError::ExecutionFailed)?
                        .join("export"),
                ),
                None => None,
            };
            let milestones = args.milestones.and_then(|v| (!v.is_empty()).then_some(v));
            let opts = ExportOptions {
                out_dir: args.out.or(default_out),
                milestones,
                staging_mode: if args.unified_level_interval {
                    StagingMode::UnifiedLevelInterval
                } else {
                    StagingMode::PerMilestone
                },
                install: args.install,
                create: args.create,
                install_dir: args.install_dir,
                link: args.link,
                strict_ws_pool: args.strict_ws_pool,
            };
            let report = run_export(ctx.paths, &target.input, &opts)
                .map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "item_eval" => {
            let args: ItemEvalToolArgs = parse_tool_args(name, args_value)?;
            validate_positive_u64_opt(args.request_timeout_secs, "request_timeout_secs")?;
            let target = resolve_mcp_build_target(
                ctx.paths,
                args.build.as_deref(),
                args.char_slug.as_deref(),
                "build",
            )?;
            let report = execute_item_eval(ctx, target, args)?;
            serialize_tool_report(&report)
        }
        "death_log" => {
            let args: DeathLogToolArgs = parse_tool_args(name, args_value)?;
            if args.source.trim().is_empty() {
                return Err(ToolDispatchError::InvalidArguments(
                    "'source' must not be empty".to_string(),
                ));
            }
            validate_profile_opt(args.profile.as_deref())?;
            validate_positive_u64_opt(args.request_timeout_secs, "request_timeout_secs")?;
            let damage_type = DeathDamageType::from_str(&args.damage_type)
                .map_err(|e| ToolDispatchError::InvalidArguments(e.to_string()))?;
            let kind = DeathDamageKind::from_str(&args.kind)
                .map_err(|e| ToolDispatchError::InvalidArguments(e.to_string()))?;
            let target = resolve_mcp_build_target(
                ctx.paths,
                args.build.as_deref(),
                args.char_slug.as_deref(),
                "build",
            )?;
            let report = execute_death_log(ctx, target, args, damage_type, kind)
                .map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "solve_tree" => {
            let args: SolveTreeToolArgs = parse_tool_args(name, args_value)?;
            validate_profile_opt(args.profile.as_deref())?;
            validate_benchmark_jewel_opt(args.benchmark_jewel.as_deref())?;
            validate_exploration_noise(args.exploration_noise)?;
            validate_positive_u64_opt(args.request_timeout_secs, "request_timeout_secs")?;
            let target = resolve_mcp_build_target(
                ctx.paths,
                args.spec.as_deref(),
                args.char_slug.as_deref(),
                "spec",
            )?;
            let report = execute_solve_tree(ctx, target, args)
                .map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "optimize" => {
            let args: OptimizeToolArgs = parse_tool_args(name, args_value)?;
            validate_profile_opt(args.profile.as_deref())?;
            validate_benchmark_jewel_opt(args.benchmark_jewel.as_deref())?;
            validate_exploration_noise(args.exploration_noise)?;
            validate_positive_u64_opt(args.request_timeout_secs, "request_timeout_secs")?;
            let target = resolve_mcp_build_target(
                ctx.paths,
                args.spec.as_deref(),
                args.char_slug.as_deref(),
                "spec",
            )?;
            let report =
                execute_optimize(ctx, target, args).map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "supports" => {
            let args: SupportsToolArgs = parse_tool_args(name, args_value)?;
            if args.group == 0 {
                return Err(ToolDispatchError::InvalidArguments(
                    "'group' must be >= 1 (1-based socket group index)".to_string(),
                ));
            }
            validate_positive_usize_opt(args.replace_gem, "replace_gem")?;
            validate_weapon_set_opt(args.weapon_set)?;
            validate_positive_u64_opt(args.request_timeout_secs, "request_timeout_secs")?;
            let target = resolve_mcp_build_target(
                ctx.paths,
                args.spec.as_deref(),
                args.char_slug.as_deref(),
                "spec",
            )?;
            let report =
                execute_supports(ctx, target, args).map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "sensitivity" => {
            let args: SensitivityToolArgs = parse_tool_args(name, args_value)?;
            validate_weapon_set_opt(args.weapon_set)?;
            validate_positive_usize_opt(args.group, "group")?;
            validate_positive_u64_opt(args.request_timeout_secs, "request_timeout_secs")?;
            let target = resolve_mcp_build_target(
                ctx.paths,
                args.spec.as_deref(),
                args.char_slug.as_deref(),
                "spec",
            )?;
            let report = execute_sensitivity(ctx, target, args)
                .map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "synergy" => {
            let args: SynergyToolArgs = parse_tool_args(name, args_value)?;
            if args.limit == 0 {
                return Err(ToolDispatchError::InvalidArguments(
                    "'limit' must be >= 1".to_string(),
                ));
            }
            let db = open_index_db(ctx.paths, args.db).map_err(ToolDispatchError::ExecutionFailed)?;
            let report = query_synergies(
                &db,
                &SynergyOptions {
                    mechanic: args.mechanic,
                    include_unverified: args.include_unverified,
                    limit: args.limit,
                },
            )
            .map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "radar" => {
            let args: RadarToolArgs = parse_tool_args(name, args_value)?;
            validate_positive_u64(args.timeout_secs, "timeout_secs")?;
            let report = execute_radar(ctx, args).map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "character_list" => {
            let args: CharacterListToolArgs = parse_tool_args(name, args_value)?;
            let active_slug = get_active_character(ctx.paths)
                .map_err(ToolDispatchError::ExecutionFailed)?;
            let characters = list_characters(ctx.paths, args.include_archived)
                .map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&CharacterListReport {
                active_slug,
                characters,
            })
        }
        "character_show" => {
            let args: CharacterShowToolArgs = parse_tool_args(name, args_value)?;
            if let Some(slug) = args.slug.as_deref()
                && let Err(err) = validate_character_slug(slug.trim())
            {
                return Err(ToolDispatchError::InvalidArguments(err.to_string()));
            }
            let report = show_character(ctx.paths, args.slug.as_deref())
                .map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "character_use" => {
            let args: CharacterUseToolArgs = parse_tool_args(name, args_value)?;
            if let Err(err) = validate_character_slug(args.slug.trim()) {
                return Err(ToolDispatchError::InvalidArguments(err.to_string()));
            }
            let profile = set_active_character(ctx.paths, args.slug.trim())
                .map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&CharacterUseReport {
                active_slug: profile.slug.clone(),
                character: profile,
            })
        }
        "snapshot_diff" => {
            let args: SnapshotDiffToolArgs = parse_tool_args(name, args_value)?;
            validate_positive_u64_opt(args.request_timeout_secs, "request_timeout_secs")?;
            if let Some(ch) = args.char_slug.as_deref()
                && let Err(err) = validate_character_slug(ch.trim())
            {
                return Err(ToolDispatchError::InvalidArguments(err.to_string()));
            }
            let opts = SnapshotDiffOptions {
                char_slug: args.char_slug,
                from: args.from,
                to: args.to,
                milestone: args.milestone,
            };
            let report = ctx
                .with_supervisor_and_graph(args.request_timeout_secs, |paths, sup, graph| {
                    diff_snapshots_with_supervisor(paths, sup, graph, &opts)
                })
                .map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        unknown => Err(ToolDispatchError::UnknownTool(unknown.to_string())),
    }
}

// ---------------------------------------------------------------------------
// Concrete tool executors wrapping src/lib.rs services directly
// ---------------------------------------------------------------------------

fn execute_check_tree(
    ctx: &mut ToolExecutionContext<'_>,
    target: ResolvedSpecTarget,
    args: CheckTreeToolArgs,
) -> Result<CheckTreeCliReport> {
    let paths = ctx.paths;
    let graph = ctx.ensure_graph()?;
    let milestone = args.milestone.or(target.default_milestone);
    check_tree(
        paths,
        graph,
        &target.input,
        milestone.as_deref(),
        args.strict_ws_pool,
    )
}

fn canonical_milestone_index(milestone: &str) -> Option<usize> {
    let target = milestone.trim();
    CANONICAL_MILESTONES
        .iter()
        .position(|&m| m.eq_ignore_ascii_case(target))
}

fn has_sibling_milestone_override(base_path: &Path, milestone: &str) -> bool {
    let Some(parent) = base_path.parent() else {
        return false;
    };
    let stem = base_path.file_stem().and_then(|s| s.to_str());
    let mut candidates = Vec::new();
    if let Some(s) = stem.filter(|s| !s.is_empty()) {
        candidates.push(parent.join(format!("{s}.{milestone}.toml")));
        candidates.push(parent.join(format!("{s}.{milestone}.json")));
    }
    if stem != Some("spec") {
        candidates.push(parent.join(format!("spec.{milestone}.toml")));
        candidates.push(parent.join(format!("spec.{milestone}.json")));
    }
    candidates.into_iter().any(|p| p.is_file())
}

fn execute_audit(
    ctx: &mut ToolExecutionContext<'_>,
    target: ResolvedSpecTarget,
    args: AuditToolArgs,
) -> Result<AuditReport> {
    let effective_milestone = args.milestone.or(target.default_milestone);
    let effective_profile = args.profile.or(target.default_profile);
    let mut loaded =
        load_buildspec_input(&target.input, effective_milestone.as_deref(), Some(ctx.paths))?;
    let db = open_index_db(ctx.paths, None)?;
    let keys = OutputKeyRegistry::load_from_workspace(ctx.paths)?;
    let milestones = MilestonesFile::load_from_workspace(ctx.paths)?;
    let guardrails = GuardrailsFile::load_from_workspace(ctx.paths)?;
    let starter_profiles = StarterGearProfileFile::load_from_workspace(ctx.paths)?;

    // Preserve the spec's original milestone when `args.milestone` was specified without a sibling
    // `<stem>.<m>.toml`/`.json` override so `audit_spec_with_supervisor` knows whether to
    // auto-derive an earlier-milestone prefix variant (matching `run_audit`, H15).
    if let Some(req_milestone) = effective_milestone.as_deref() {
        match loaded.format {
            InputFormat::BuildSpecToml | InputFormat::BuildSpecJson => {
                let src_path = Path::new(&loaded.source);
                if src_path.is_file() && !has_sibling_milestone_override(src_path, req_milestone) {
                    let base_spec = BuildSpec::from_file(src_path)?;
                    loaded.spec.meta.milestone = base_spec.meta.milestone;
                }
            }
            InputFormat::Pob2Xml | InputFormat::ShareCode => {
                if let (Some(req_pos), Some(end_pos)) = (
                    canonical_milestone_index(req_milestone),
                    canonical_milestone_index("endgame"),
                ) && req_pos < end_pos
                    && let Ok(target_profile) = milestones.get(req_milestone)
                    && loaded.spec.character.level > target_profile.level
                {
                    loaded.spec.meta.milestone = "endgame".to_string();
                }
            }
        }
    }

    let opts = AuditOptions {
        profile: effective_profile,
        milestone: effective_milestone,
        strict_ws_pool: args.strict_ws_pool,
        skip_starter_gear: false,
    };

    ctx.with_supervisor_and_graph(args.request_timeout_secs, |paths, sup, graph| {
        audit_spec_with_supervisor(
            paths,
            sup,
            graph,
            &db,
            &keys,
            &milestones,
            &guardrails,
            &starter_profiles,
            loaded.source,
            loaded.format,
            &loaded.spec,
            &opts,
        )
    })
}

fn execute_item_eval(
    ctx: &mut ToolExecutionContext<'_>,
    target: ResolvedSpecTarget,
    args: ItemEvalToolArgs,
) -> std::result::Result<crate::copilot::ItemEvalReport, ToolDispatchError> {
    let source_count = usize::from(args.item.is_some())
        + usize::from(args.item_text.is_some())
        + usize::from(args.clipboard);
    if source_count != 1 {
        return Err(ToolDispatchError::InvalidArguments(
            "item_eval requires exactly one of 'item' (file path), 'item_text' (raw text), or 'clipboard: true'"
                .to_string(),
        ));
    }

    let (raw_item, item_source) = if args.clipboard {
        read_item_from_clipboard().map_err(ToolDispatchError::ExecutionFailed)?
    } else if let Some(path) = args.item.as_deref() {
        if path == Path::new("-") {
            return Err(ToolDispatchError::InvalidArguments(
                "'item' cannot be '-' under MCP stdio transport; pass raw item text via 'item_text' instead"
                    .to_string(),
            ));
        }
        read_item_from_file(path).map_err(ToolDispatchError::ExecutionFailed)?
    } else {
        let raw = args.item_text.as_deref().unwrap_or_default();
        let normalized =
            normalize_raw_item_text(raw).map_err(ToolDispatchError::ExecutionFailed)?;
        (normalized, ItemInputSource::Inline)
    };

    let opts = ItemEvalOptions {
        slot: args.slot,
        milestone: args.milestone.or(target.default_milestone),
    };

    ctx.with_supervisor(args.request_timeout_secs, |paths, sup| {
        evaluate_item_with_supervisor(paths, sup, &target.input, &raw_item, item_source, &opts)
    })
    .map_err(ToolDispatchError::ExecutionFailed)
}

fn death_log_needs_live_worker(paths: &WorkspacePaths, opts: &DeathLogOptions) -> Result<bool> {
    if opts.no_eval {
        return Ok(false);
    }
    let loaded = load_buildspec_input(&opts.build_input, opts.milestone.as_deref(), Some(paths))?;
    let raw_slug = opts
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            let s = loaded.spec.meta.slug.trim();
            if s.is_empty() {
                None
            } else {
                Some(s.to_string())
            }
        })
        .or_else(|| {
            let path = Path::new(opts.build_input.trim());
            if path.is_file() {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "unnamed-build".to_string());
    let slug = validate_slug(&raw_slug)?;

    if let Some(audit_path) = opts.audit_file.as_deref() {
        let text = fs::read_to_string(audit_path)
            .with_context(|| format!("failed to read audit file {}", audit_path.display()))?;
        let report: AuditReport = serde_json::from_str(&text)
            .with_context(|| format!("failed to parse AuditReport JSON from {}", audit_path.display()))?;
        if report.milestone.eq_ignore_ascii_case(&loaded.milestone) {
            return Ok(report.pass4_survivability.is_none());
        }
        return Ok(true);
    }

    let build_dir = paths.root.join("builds").join(&slug);
    for candidate in ["latest_audit.json", "audit.json"] {
        let p = build_dir.join(candidate);
        if p.is_file() {
            let text = fs::read_to_string(&p)
                .with_context(|| format!("failed to read cached audit {}", p.display()))?;
            if let Ok(report) = serde_json::from_str::<AuditReport>(&text)
                && report.milestone.eq_ignore_ascii_case(&loaded.milestone)
            {
                return Ok(report.pass4_survivability.is_none());
            }
        }
    }

    Ok(true)
}

fn execute_death_log(
    ctx: &mut ToolExecutionContext<'_>,
    target: ResolvedSpecTarget,
    args: DeathLogToolArgs,
    damage_type: DeathDamageType,
    kind: DeathDamageKind,
) -> Result<DeathLogReport> {
    let request_timeout_secs = args.request_timeout_secs;
    let opts = DeathLogOptions {
        build_input: target.input,
        damage_type,
        kind,
        source: args.source,
        area_mods: args.area_mods,
        notes: args.notes,
        profile: args.profile.or(target.default_profile),
        milestone: args.milestone.or(target.default_milestone),
        slug: args.slug.or(target.slug),
        audit_file: args.audit_file,
        log_file: args.log_file,
        no_eval: args.no_eval,
    };

    if death_log_needs_live_worker(ctx.paths, &opts)? {
        ctx.with_supervisor(request_timeout_secs, |paths, sup| {
            record_death_with_supervisor(paths, Some(sup), &opts)
        })
    } else {
        record_death_with_supervisor(ctx.paths, None, &opts)
    }
}

fn execute_radar(
    ctx: &mut ToolExecutionContext<'_>,
    args: RadarToolArgs,
) -> Result<RadarReport> {
    run_radar(
        ctx.paths,
        &RadarOptions {
            league: args.league,
            skill: args.skill,
            unique: args.unique,
            offline: args.offline,
            base_url: args.base_url,
            timeout_secs: args.timeout_secs,
            cache_dir: None,
            no_cache: args.no_cache,
            snapshot: args.snapshot,
            db_path: args.db,
        },
    )
}

fn execute_solve_tree(
    ctx: &mut ToolExecutionContext<'_>,
    target: ResolvedSpecTarget,
    args: SolveTreeToolArgs,
) -> Result<crate::optimizer::SolveTreeReport> {
    let effective_milestone = args.milestone.or(target.default_milestone);
    let effective_profile = args.profile.or(target.default_profile);
    let loaded =
        load_buildspec_input(&target.input, effective_milestone.as_deref(), Some(ctx.paths))?;
    let db = open_index_db(ctx.paths, None)?;
    let keys = OutputKeyRegistry::load_from_workspace(ctx.paths)?;
    let milestones = MilestonesFile::load_from_workspace(ctx.paths)?;
    let guardrails = GuardrailsFile::load_from_workspace(ctx.paths)?;
    let starter_profiles = StarterGearProfileFile::load_from_workspace(ctx.paths)?;

    let opts = SolveTreeOptions {
        profile: effective_profile,
        milestone: effective_milestone,
        seed: args.seed,
        exploration_noise: args.exploration_noise,
        extra_required: args.extra_required,
        blocked_nodes: args.blocked_nodes.into_iter().collect::<BTreeSet<_>>(),
        ascendancy_mode: if args.enumerate_ascendancy {
            AscendancyMode::Enumerate
        } else {
            AscendancyMode::FromSpec
        },
        include_unverified_ascendancy: args.include_unverified_ascendancy,
        backbone_only: args.backbone_only,
        max_bundle_cost: args.max_bundle_cost,
        max_candidates_per_step: args.max_candidates,
        max_main_points: args.max_main_points,
        allow_keystones: args.allow_keystones,
        fill_remaining_small_nodes: args.fill_remaining_small_nodes,
        benchmark_jewel: args.benchmark_jewel,
        skip_attributes: args.skip_attributes,
        run_weapon_set_split: args.weapon_set_split,
        weapon_set_split_options: WeaponSetSplitOptions::default(),
        strict_ws_pool: args.strict_ws_pool,
        allow_unverified: args.allow_unverified,
        out_spec_path: args.out,
    };

    ctx.with_supervisor_and_graph(args.request_timeout_secs, |paths, sup, graph| {
        solve_tree_with_supervisor(
            paths,
            sup,
            graph,
            &db,
            &keys,
            &milestones,
            &guardrails,
            &starter_profiles,
            loaded.source,
            loaded.format,
            &loaded.spec,
            &opts,
        )
    })
}

fn execute_optimize(
    ctx: &mut ToolExecutionContext<'_>,
    target: ResolvedSpecTarget,
    args: OptimizeToolArgs,
) -> Result<crate::optimizer::OptimizeReport> {
    let effective_milestone = args.milestone.or(target.default_milestone);
    let effective_profile = args.profile.or(target.default_profile);
    let loaded =
        load_buildspec_input(&target.input, effective_milestone.as_deref(), Some(ctx.paths))?;
    let db = open_index_db(ctx.paths, None)?;
    let keys = OutputKeyRegistry::load_from_workspace(ctx.paths)?;
    let milestones = MilestonesFile::load_from_workspace(ctx.paths)?;
    let guardrails = GuardrailsFile::load_from_workspace(ctx.paths)?;
    let starter_profiles = StarterGearProfileFile::load_from_workspace(ctx.paths)?;

    let ws_opts = WeaponSetSplitOptions {
        max_rounds: args.ws_max_rounds,
        max_branch_size: args.ws_max_branch_size,
        strict_ws_pool: args.strict_ws_pool,
        ..Default::default()
    };
    let anoint_opts = AnointOptions {
        metric: args.anoint_metric,
        top_n: args.anoint_top,
        include_unverified_coverage: args.include_unverified_anoints,
        ..Default::default()
    };

    let opts = OptimizeOptions {
        profile: effective_profile,
        milestone: effective_milestone,
        seed: args.seed,
        exploration_noise: args.exploration_noise,
        extra_required: args.extra_required,
        blocked_nodes: args.blocked_nodes.into_iter().collect::<BTreeSet<_>>(),
        ascendancy_mode: if args.enumerate_ascendancy {
            AscendancyMode::Enumerate
        } else {
            AscendancyMode::FromSpec
        },
        include_unverified_ascendancy: args.include_unverified_ascendancy,
        max_bundle_cost: args.max_bundle_cost,
        max_candidates_per_step: args.max_candidates,
        max_main_points: args.max_main_points,
        allow_keystones: args.allow_keystones,
        fill_remaining_small_nodes: args.fill_remaining_small_nodes,
        benchmark_jewel: args.benchmark_jewel,
        skip_weapon_set_split: args.skip_weapon_set_split,
        weapon_set_split_options: ws_opts,
        skip_anoint: args.skip_anoint,
        anoint_options: anoint_opts,
        apply_top_anoint: args.apply_anoint,
        strict_ws_pool: args.strict_ws_pool,
        allow_unverified: args.allow_unverified,
        out_spec_path: args.out,
    };

    ctx.with_supervisor_and_graph(args.request_timeout_secs, |paths, sup, graph| {
        optimize_spec_with_supervisor(
            paths,
            sup,
            graph,
            &db,
            &keys,
            &milestones,
            &guardrails,
            &starter_profiles,
            loaded.source,
            loaded.format,
            &loaded.spec,
            &opts,
        )
    })
}

fn execute_supports(
    ctx: &mut ToolExecutionContext<'_>,
    target: ResolvedSpecTarget,
    args: SupportsToolArgs,
) -> Result<crate::optimizer::SupportsServiceReport> {
    let effective_milestone = args.milestone.or(target.default_milestone);
    let loaded =
        load_buildspec_input(&target.input, effective_milestone.as_deref(), Some(ctx.paths))?;
    let db = open_index_db(ctx.paths, None)?;
    let keys = OutputKeyRegistry::load_from_workspace(ctx.paths)?;
    let milestones = MilestonesFile::load_from_workspace(ctx.paths)?;

    let opts = SupportRankOptions {
        milestone: effective_milestone,
        group_index: args.group,
        replace_gem_index: args.replace_gem,
        weapon_set: args.weapon_set,
        metric: args.metric,
        top_n: args.top,
        candidate_support_ids: if args.candidate_supports.is_empty() {
            None
        } else {
            Some(args.candidate_supports)
        },
        skip_same_family: !args.include_same_family,
        exclude_conditional: args.exclude_conditional,
        exclude_unverified_coverage: args.exclude_unverified,
        level: args.level,
        quality: args.quality,
    };

    ctx.with_supervisor(args.request_timeout_secs, |paths, sup| {
        supports_with_supervisor(
            paths,
            sup,
            &db,
            &keys,
            &milestones,
            loaded.source,
            loaded.format,
            &loaded.spec,
            &opts,
        )
    })
}

fn execute_sensitivity(
    ctx: &mut ToolExecutionContext<'_>,
    target: ResolvedSpecTarget,
    args: SensitivityToolArgs,
) -> Result<crate::optimizer::SensitivityServiceReport> {
    let effective_milestone = args.milestone.or(target.default_milestone);
    let loaded =
        load_buildspec_input(&target.input, effective_milestone.as_deref(), Some(ctx.paths))?;
    let keys = OutputKeyRegistry::load_from_workspace(ctx.paths)?;
    let milestones = MilestonesFile::load_from_workspace(ctx.paths)?;

    let opts = SensitivityOptions {
        milestone: effective_milestone,
        weapon_set: args.weapon_set,
        main_socket_group: args.group,
        use_full_dps: args.use_full_dps,
        sort_by: args.sort,
        probes: None,
    };

    ctx.with_supervisor(args.request_timeout_secs, |paths, sup| {
        sensitivity_with_supervisor(
            paths,
            sup,
            &keys,
            &milestones,
            loaded.source,
            loaded.format,
            &loaded.spec,
            &opts,
        )
    })
}

fn resolve_mcp_build_target(
    paths: &WorkspacePaths,
    explicit: Option<&str>,
    char_slug: Option<&str>,
    explicit_field: &str,
) -> std::result::Result<ResolvedSpecTarget, ToolDispatchError> {
    if explicit.is_some() && char_slug.is_some() {
        return Err(ToolDispatchError::InvalidArguments(format!(
            "cannot specify both '{explicit_field}' and 'char'"
        )));
    }
    if let Some(raw) = explicit
        && raw.trim().is_empty()
    {
        return Err(ToolDispatchError::InvalidArguments(format!(
            "'{explicit_field}' must not be empty"
        )));
    }
    if let Some(ch) = char_slug
        && let Err(err) = validate_character_slug(ch.trim())
    {
        return Err(ToolDispatchError::InvalidArguments(err.to_string()));
    }
    resolve_spec_target(paths, explicit, char_slug).map_err(ToolDispatchError::ExecutionFailed)
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn open_index_db(paths: &WorkspacePaths, db_override: Option<PathBuf>) -> Result<IndexDb> {
    let db_path = db_override.unwrap_or_else(|| default_db_path(paths));
    if !db_path.exists() {
        bail!(
            "mechanics index {} does not exist; run 'poe2lab ingest' first",
            db_path.display()
        );
    }
    IndexDb::open_readonly(&db_path)
}

fn parse_tool_args<T: for<'de> Deserialize<'de>>(
    tool_name: &str,
    val: JsonValue,
) -> std::result::Result<T, ToolDispatchError> {
    serde_json::from_value(val).map_err(|err| {
        ToolDispatchError::InvalidArguments(format!(
            "invalid arguments for tool '{tool_name}': {err}"
        ))
    })
}

fn serialize_tool_report<T: Serialize>(
    report: &T,
) -> std::result::Result<CallToolResult, ToolDispatchError> {
    CallToolResult::from_serializable(report)
        .context("failed to serialize tool report to JSON")
        .map_err(ToolDispatchError::ExecutionFailed)
}

fn validate_positive_u64(v: u64, field: &str) -> std::result::Result<(), ToolDispatchError> {
    if v == 0 {
        return Err(ToolDispatchError::InvalidArguments(format!(
            "'{field}' must be >= 1"
        )));
    }
    Ok(())
}

fn validate_positive_u64_opt(
    v: Option<u64>,
    field: &str,
) -> std::result::Result<(), ToolDispatchError> {
    if let Some(n) = v {
        validate_positive_u64(n, field)?;
    }
    Ok(())
}

fn validate_positive_usize_opt(
    v: Option<usize>,
    field: &str,
) -> std::result::Result<(), ToolDispatchError> {
    if let Some(0) = v {
        return Err(ToolDispatchError::InvalidArguments(format!(
            "'{field}' must be >= 1"
        )));
    }
    Ok(())
}

fn validate_weapon_set_opt(ws: Option<u8>) -> std::result::Result<(), ToolDispatchError> {
    if let Some(n) = ws
        && !(1..=3).contains(&n)
    {
        return Err(ToolDispatchError::InvalidArguments(format!(
            "'weapon_set' must be 1, 2, or 3 (got {n})"
        )));
    }
    Ok(())
}

fn validate_profile_opt(profile: Option<&str>) -> std::result::Result<(), ToolDispatchError> {
    if let Some(p) = profile
        && !matches!(p, "balanced" | "relaxed" | "active")
    {
        return Err(ToolDispatchError::InvalidArguments(format!(
            "'profile' must be one of 'balanced', 'relaxed', 'active' (got '{p}')"
        )));
    }
    Ok(())
}

fn validate_benchmark_jewel_opt(jewel: Option<&str>) -> std::result::Result<(), ToolDispatchError> {
    if let Some(j) = jewel
        && !matches!(j, "ruby" | "emerald" | "sapphire")
    {
        return Err(ToolDispatchError::InvalidArguments(format!(
            "'benchmark_jewel' must be one of 'ruby', 'emerald', 'sapphire' (got '{j}')"
        )));
    }
    Ok(())
}

fn validate_exploration_noise(noise: f64) -> std::result::Result<(), ToolDispatchError> {
    if !noise.is_finite() || !(0.0..=0.25).contains(&noise) {
        return Err(ToolDispatchError::InvalidArguments(format!(
            "'exploration_noise' must be finite and within 0.0..=0.25 (got {noise})"
        )));
    }
    Ok(())
}
