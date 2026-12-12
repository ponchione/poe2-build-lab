use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value as JsonValue, json};

use crate::buildspec::MilestoneContext;
use crate::config::WorkspacePaths;
use crate::copilot::{
    ItemEvalOptions, ItemInputSource, evaluate_item_with_supervisor, normalize_raw_item_text,
    read_item_from_clipboard, read_item_from_file,
};
use crate::db::{IndexDb, QueryOptions, default_db_path};
use crate::doctor::run_doctor;
use crate::eval::{EvalOptions, InputFormat, UpstreamPins, evaluate_with_supervisor};
use crate::export::{ExportOptions, StagingMode, run_export};
use crate::guardrails::{
    AuditOptions, GuardrailsFile, MilestonesFile, OutputKeyRegistry, StarterGearProfileFile,
    audit_spec_with_supervisor, load_buildspec_input,
};
use crate::optimizer::{
    AnointMetric, AnointOptions, AscendancyMode, OptimizeOptions, SensitivityOptions,
    SensitivitySortBy, SolveTreeOptions, SupportRankMetric, SupportRankOptions,
    optimize_spec_with_supervisor, sensitivity_with_supervisor, solve_tree_with_supervisor,
    supports_with_supervisor,
};
use crate::pob::PobSupervisor;
use crate::synergy::{SynergyOptions, query_synergies};
use crate::tree::{
    EngineTreeGrants, PassiveGraph, TreeValidationReport, WeaponSetSplitOptions, validate_tree,
};

use super::protocol::{CallToolResult, ToolDefinition};

/// Canonical ordered list of all 13 MCP tools exposed by `poe2lab mcp` (M6.2).
pub const TOOL_NAMES: &[&str] = &[
    "doctor",
    "query",
    "node",
    "eval",
    "check_tree",
    "audit",
    "export",
    "item_eval",
    "solve_tree",
    "optimize",
    "supports",
    "sensitivity",
    "synergy",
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

/// Top-level JSON report matching `poe2lab check-tree --json` (`src/cli/tree.rs::CheckTreeCliReport`).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CheckTreeReport {
    pub input: String,
    pub input_format: InputFormat,
    pub upstream: UpstreamPins,
    pub engine_grants: EngineTreeGrants,
    #[serde(flatten)]
    pub report: TreeValidationReport,
}

// ---------------------------------------------------------------------------
// Default value helpers matching CLI defaults
// ---------------------------------------------------------------------------

fn default_true() -> bool {
    true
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
    input: String,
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
    spec: String,
    #[serde(default)]
    milestone: Option<String>,
    #[serde(default = "default_true")]
    strict_ws_pool: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AuditToolArgs {
    spec: String,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    milestone: Option<String>,
    #[serde(default = "default_true")]
    strict_ws_pool: bool,
    #[serde(default)]
    request_timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportToolArgs {
    spec: String,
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
    #[serde(default = "default_true")]
    strict_ws_pool: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemEvalToolArgs {
    build: String,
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
struct SolveTreeToolArgs {
    spec: String,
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
    #[serde(default = "default_true")]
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
    spec: String,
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
    #[serde(default = "default_true")]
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
    spec: String,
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
    spec: String,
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
                        "type": "string",
                        "minLength": 1,
                        "description": "Passive node numeric GGG ID (e.g. \"50042\") or exact name (e.g. \"Manifold Master\", \"From the Shadows\")."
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
            description: "Evaluate a BuildSpec (.toml/.json), PoB2 XML (file or inline), or PoB2 share code against the persistent headless PathOfBuilding-PoE2 engine, returning full outputs, warnings, and coverage flags.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "input": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code."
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
                "required": ["input"],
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
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code."
                    },
                    "milestone": {
                        "type": "string",
                        "description": "Optional milestone checkpoint context (act1, act3, act6, early-maps, endgame)."
                    },
                    "strict_ws_pool": {
                        "type": "boolean",
                        "default": true,
                        "description": "Enforce Rule 3 strict_ws_pool check (m <= max(0, level - 1 + E - C))."
                    }
                },
                "required": ["spec"],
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
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code."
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
                        "default": true,
                        "description": "Enforce Rule 3 strict_ws_pool check."
                    },
                    "request_timeout_secs": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional per-request worker RPC timeout override in seconds."
                    }
                },
                "required": ["spec"],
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
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code."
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
                        "default": true,
                        "description": "Enforce Rule 3 strict_ws_pool check when deriving milestone prefix trees."
                    }
                },
                "required": ["spec"],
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
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code."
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
                "required": ["build"],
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
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code."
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
                        "minimum": 1,
                        "default": 10,
                        "description": "Maximum hop-cost per greedy candidate path bundle."
                    },
                    "max_candidates": {
                        "type": "integer",
                        "minimum": 1,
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
                        "default": true,
                        "description": "Enforce Rule 3 strict_ws_pool check."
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
                "required": ["spec"],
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
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code."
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
                        "minimum": 1,
                        "default": 10,
                        "description": "Maximum hop-cost per greedy candidate path bundle."
                    },
                    "max_candidates": {
                        "type": "integer",
                        "minimum": 1,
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
                        "minimum": 1,
                        "default": 6,
                        "description": "Maximum iterative rounds for Stage 5 Weapon-Set split."
                    },
                    "ws_max_branch_size": {
                        "type": "integer",
                        "minimum": 1,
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
                        "minimum": 1,
                        "default": 10,
                        "description": "Number of top anoint recommendations to return."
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
                        "default": true,
                        "description": "Enforce Rule 3 strict_ws_pool check."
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
                "required": ["spec"],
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
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code."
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
                        "minimum": 1,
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
                "required": ["spec"],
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
                        "description": "Path to spec.toml / spec.json / PoB2 .xml, inline PoB2 XML, or a PoB2 share code."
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
                "required": ["spec"],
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
            let opts = EvalOptions {
                milestone: args.milestone,
                weapon_set: args.weapon_set,
                main_socket_group: args.main_socket_group,
            };
            let report = ctx
                .with_supervisor(args.request_timeout_secs, |paths, sup| {
                    evaluate_with_supervisor(paths, sup, &args.input, &opts)
                })
                .map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "check_tree" => {
            let args: CheckTreeToolArgs = parse_tool_args(name, args_value)?;
            let report = execute_check_tree(ctx, args).map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "audit" => {
            let args: AuditToolArgs = parse_tool_args(name, args_value)?;
            validate_profile_opt(args.profile.as_deref())?;
            validate_positive_u64_opt(args.request_timeout_secs, "request_timeout_secs")?;
            let report = execute_audit(ctx, args).map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "export" => {
            let args: ExportToolArgs = parse_tool_args(name, args_value)?;
            let milestones = args.milestones.and_then(|v| (!v.is_empty()).then_some(v));
            let opts = ExportOptions {
                out_dir: args.out,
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
            let report = run_export(ctx.paths, &args.spec, &opts)
                .map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "item_eval" => {
            let args: ItemEvalToolArgs = parse_tool_args(name, args_value)?;
            validate_positive_u64_opt(args.request_timeout_secs, "request_timeout_secs")?;
            let report = execute_item_eval(ctx, args)?;
            serialize_tool_report(&report)
        }
        "solve_tree" => {
            let args: SolveTreeToolArgs = parse_tool_args(name, args_value)?;
            validate_profile_opt(args.profile.as_deref())?;
            validate_benchmark_jewel_opt(args.benchmark_jewel.as_deref())?;
            validate_positive_u64_opt(args.request_timeout_secs, "request_timeout_secs")?;
            if args.max_bundle_cost == 0 {
                return Err(ToolDispatchError::InvalidArguments(
                    "'max_bundle_cost' must be >= 1".to_string(),
                ));
            }
            validate_positive_usize_opt(args.max_candidates, "max_candidates")?;
            let report =
                execute_solve_tree(ctx, args).map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "optimize" => {
            let args: OptimizeToolArgs = parse_tool_args(name, args_value)?;
            validate_profile_opt(args.profile.as_deref())?;
            validate_benchmark_jewel_opt(args.benchmark_jewel.as_deref())?;
            validate_positive_u64_opt(args.request_timeout_secs, "request_timeout_secs")?;
            if args.max_bundle_cost == 0 {
                return Err(ToolDispatchError::InvalidArguments(
                    "'max_bundle_cost' must be >= 1".to_string(),
                ));
            }
            validate_positive_usize_opt(args.max_candidates, "max_candidates")?;
            if args.ws_max_rounds == 0 {
                return Err(ToolDispatchError::InvalidArguments(
                    "'ws_max_rounds' must be >= 1".to_string(),
                ));
            }
            if args.ws_max_branch_size == 0 {
                return Err(ToolDispatchError::InvalidArguments(
                    "'ws_max_branch_size' must be >= 1".to_string(),
                ));
            }
            if args.anoint_top == 0 {
                return Err(ToolDispatchError::InvalidArguments(
                    "'anoint_top' must be >= 1".to_string(),
                ));
            }
            let report = execute_optimize(ctx, args).map_err(ToolDispatchError::ExecutionFailed)?;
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
            if args.level == Some(0) {
                return Err(ToolDispatchError::InvalidArguments(
                    "'level' must be >= 1".to_string(),
                ));
            }
            validate_positive_u64_opt(args.request_timeout_secs, "request_timeout_secs")?;
            let report = execute_supports(ctx, args).map_err(ToolDispatchError::ExecutionFailed)?;
            serialize_tool_report(&report)
        }
        "sensitivity" => {
            let args: SensitivityToolArgs = parse_tool_args(name, args_value)?;
            validate_weapon_set_opt(args.weapon_set)?;
            validate_positive_usize_opt(args.group, "group")?;
            validate_positive_u64_opt(args.request_timeout_secs, "request_timeout_secs")?;
            let report =
                execute_sensitivity(ctx, args).map_err(ToolDispatchError::ExecutionFailed)?;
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
        unknown => Err(ToolDispatchError::UnknownTool(unknown.to_string())),
    }
}

// ---------------------------------------------------------------------------
// Concrete tool executors wrapping src/lib.rs services directly
// ---------------------------------------------------------------------------

fn execute_check_tree(
    ctx: &mut ToolExecutionContext<'_>,
    args: CheckTreeToolArgs,
) -> Result<CheckTreeReport> {
    let lock = ctx.paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);
    let graph = ctx.ensure_graph()?;

    let (source, input_format, spec) =
        load_buildspec_input(&args.spec, args.milestone.as_deref())?;

    let effective_milestone = args
        .milestone
        .as_deref()
        .or_else(|| {
            let m = spec.meta.milestone.trim();
            if m.is_empty() { None } else { Some(m) }
        })
        .unwrap_or("endgame");

    let milestone_ctx = MilestoneContext::for_milestone(effective_milestone)
        .with_context(|| format!("invalid milestone '{effective_milestone}'"))?;

    let engine_grants =
        EngineTreeGrants::infer_from_tree_with_strict(graph, &spec, args.strict_ws_pool);
    let report = validate_tree(graph, &spec, &milestone_ctx, &engine_grants);

    Ok(CheckTreeReport {
        input: source,
        input_format,
        upstream,
        engine_grants,
        report,
    })
}

fn execute_audit(
    ctx: &mut ToolExecutionContext<'_>,
    args: AuditToolArgs,
) -> Result<crate::guardrails::AuditReport> {
    let (source, input_format, spec) =
        load_buildspec_input(&args.spec, args.milestone.as_deref())?;
    let db = open_index_db(ctx.paths, None)?;
    let keys = OutputKeyRegistry::load_from_workspace(ctx.paths)?;
    let milestones = MilestonesFile::load_from_workspace(ctx.paths)?;
    let guardrails = GuardrailsFile::load_from_workspace(ctx.paths)?;
    let starter_profiles = StarterGearProfileFile::load_from_workspace(ctx.paths)?;

    let opts = AuditOptions {
        profile: args.profile,
        milestone: args.milestone,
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
            source,
            input_format,
            &spec,
            &opts,
        )
    })
}

fn execute_item_eval(
    ctx: &mut ToolExecutionContext<'_>,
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
        milestone: args.milestone,
    };

    ctx.with_supervisor(args.request_timeout_secs, |paths, sup| {
        evaluate_item_with_supervisor(paths, sup, &args.build, &raw_item, item_source, &opts)
    })
    .map_err(ToolDispatchError::ExecutionFailed)
}

fn execute_solve_tree(
    ctx: &mut ToolExecutionContext<'_>,
    args: SolveTreeToolArgs,
) -> Result<crate::optimizer::SolveTreeReport> {
    let (source, input_format, spec) =
        load_buildspec_input(&args.spec, args.milestone.as_deref())?;
    let db = open_index_db(ctx.paths, None)?;
    let keys = OutputKeyRegistry::load_from_workspace(ctx.paths)?;
    let milestones = MilestonesFile::load_from_workspace(ctx.paths)?;
    let guardrails = GuardrailsFile::load_from_workspace(ctx.paths)?;
    let starter_profiles = StarterGearProfileFile::load_from_workspace(ctx.paths)?;

    let opts = SolveTreeOptions {
        profile: args.profile,
        milestone: args.milestone,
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
            source,
            input_format,
            &spec,
            &opts,
        )
    })
}

fn execute_optimize(
    ctx: &mut ToolExecutionContext<'_>,
    args: OptimizeToolArgs,
) -> Result<crate::optimizer::OptimizeReport> {
    let (source, input_format, spec) =
        load_buildspec_input(&args.spec, args.milestone.as_deref())?;
    let db = open_index_db(ctx.paths, None)?;
    let keys = OutputKeyRegistry::load_from_workspace(ctx.paths)?;
    let milestones = MilestonesFile::load_from_workspace(ctx.paths)?;
    let guardrails = GuardrailsFile::load_from_workspace(ctx.paths)?;
    let starter_profiles = StarterGearProfileFile::load_from_workspace(ctx.paths)?;

    let ws_opts = WeaponSetSplitOptions {
        max_rounds: args.ws_max_rounds,
        max_branch_size: args.ws_max_branch_size,
        ..Default::default()
    };
    let anoint_opts = AnointOptions {
        metric: args.anoint_metric,
        top_n: args.anoint_top,
        include_unverified_coverage: args.include_unverified_anoints,
        ..Default::default()
    };

    let opts = OptimizeOptions {
        profile: args.profile,
        milestone: args.milestone,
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
            source,
            input_format,
            &spec,
            &opts,
        )
    })
}

fn execute_supports(
    ctx: &mut ToolExecutionContext<'_>,
    args: SupportsToolArgs,
) -> Result<crate::optimizer::SupportsServiceReport> {
    let (source, input_format, spec) =
        load_buildspec_input(&args.spec, args.milestone.as_deref())?;
    let db = open_index_db(ctx.paths, None)?;
    let keys = OutputKeyRegistry::load_from_workspace(ctx.paths)?;
    let milestones = MilestonesFile::load_from_workspace(ctx.paths)?;

    let opts = SupportRankOptions {
        milestone: args.milestone,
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
            source,
            input_format,
            &spec,
            &opts,
        )
    })
}

fn execute_sensitivity(
    ctx: &mut ToolExecutionContext<'_>,
    args: SensitivityToolArgs,
) -> Result<crate::optimizer::SensitivityServiceReport> {
    let (source, input_format, spec) =
        load_buildspec_input(&args.spec, args.milestone.as_deref())?;
    let keys = OutputKeyRegistry::load_from_workspace(ctx.paths)?;
    let milestones = MilestonesFile::load_from_workspace(ctx.paths)?;

    let opts = SensitivityOptions {
        milestone: args.milestone,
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
            source,
            input_format,
            &spec,
            &opts,
        )
    })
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
