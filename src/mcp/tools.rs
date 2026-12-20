use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Deserializer};
use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::buildspec::load_buildspec_input;
use crate::character::{
    CharacterUseReport, ResolvedSpecTarget, SnapshotDiffOptions, character_dir,
    diff_snapshots_with_supervisor, list_characters_report, set_active_character, show_character,
};
use crate::copilot::{
    DeathDamageKind, DeathDamageType, DeathLogOptions, ItemEvalOptions, ItemInputSource,
    evaluate_item_with_session, flag_level_requirement, normalize_raw_item_text,
    read_item_from_clipboard, read_item_from_file,
};
use crate::db::QueryOptions;
use crate::doctor::run_doctor;
use crate::eval::{EvalOptions, evaluate_loaded_with_supervisor};
use crate::export::{ExportOptions, StagingMode, run_export_with_resources};
use crate::guardrails::{
    AuditOptions, AuditReport, apply_requested_milestone_if_needed,
    audit_spec_with_eval_and_context,
};
use crate::optimizer::{
    AnointMetric, AnointOptions, AscendancyMode, OptimizeOptions, SensitivityOptions,
    SensitivitySortBy, ServiceInput, SolveTreeOptions, SupportRankMetric, SupportRankOptions,
    optimize_spec_with_supervisor, sensitivity_with_supervisor, solve_tree_with_supervisor,
    supports_with_supervisor,
};
use crate::synergy::radar::{DEFAULT_LEAGUE, RadarOptions, run_radar};
use crate::synergy::{SynergyOptions, query_synergies};
use crate::tree::{WeaponSetSplitOptions, check_tree};

use super::context::ToolExecutionContext;
use super::protocol::{CallToolResult, ToolDefinition};
use super::validation::{
    DispatchRes, exec_json, invalid_arg, parse_tool_args, resolve_mcp_target, validate_enum_opt,
    validate_exploration_noise, validate_non_empty, validate_positive, validate_positive_opt,
    validate_slug, validate_slug_opt, validate_weapon_set_opt,
};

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

const PROFILES: &[&str] = &["balanced", "relaxed", "active"];
const JEWELS: &[&str] = &["ruby", "emerald", "sapphire"];

const fn def_u64<const N: u64>() -> u64 {
    N
}
const fn def_u32<const N: u32>() -> u32 {
    N
}
const fn def_usize<const N: usize>() -> usize {
    N
}
fn def_true() -> bool {
    true
}
fn def_league() -> String {
    DEFAULT_LEAGUE.to_string()
}

fn deserialize_string_or_u64<'de, D>(deserializer: D) -> std::result::Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    match JsonValue::deserialize(deserializer)? {
        JsonValue::String(s) => Ok(s),
        JsonValue::Number(n) if n.is_u64() => Ok(n.to_string()),
        other => Err(serde::de::Error::custom(format!(
            "expected string or non-negative integer for 'id_or_name', got {other}"
        ))),
    }
}

macro_rules! define_solver_args {
    ($name:ident { $( $(#[$meta:meta])* $field:ident : $ty:ty ),* $(,)? }) => {
        #[derive(Debug, Default, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        struct $name {
            spec: Option<String>,
            #[serde(rename = "char")]
            char_slug: Option<String>,
            profile: Option<String>,
            milestone: Option<String>,
            seed: u64,
            exploration_noise: f64,
            extra_required: Vec<u32>,
            blocked_nodes: Vec<u32>,
            enumerate_ascendancy: bool,
            include_unverified_ascendancy: bool,
            #[serde(default = "def_u32::<10>")]
            max_bundle_cost: u32,
            max_candidates: Option<usize>,
            max_main_points: Option<u32>,
            #[serde(default = "def_true")]
            allow_keystones: bool,
            #[serde(default = "def_true")]
            fill_remaining_small_nodes: bool,
            benchmark_jewel: Option<String>,
            strict_ws_pool: bool,
            allow_unverified: bool,
            out: Option<PathBuf>,
            request_timeout_secs: Option<u64>,
            $( $(#[$meta])* $field: $ty, )*
        }
    };
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct DoctorToolArgs {
    #[serde(default = "def_u64::<20>")]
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
    #[serde(default = "def_usize::<20>")]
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

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct EvalToolArgs {
    input: Option<String>,
    #[serde(rename = "char")]
    char_slug: Option<String>,
    milestone: Option<String>,
    weapon_set: Option<u8>,
    main_socket_group: Option<usize>,
    request_timeout_secs: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct CheckTreeToolArgs {
    spec: Option<String>,
    #[serde(rename = "char")]
    char_slug: Option<String>,
    milestone: Option<String>,
    strict_ws_pool: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct AuditToolArgs {
    spec: Option<String>,
    #[serde(rename = "char")]
    char_slug: Option<String>,
    profile: Option<String>,
    milestone: Option<String>,
    strict_ws_pool: bool,
    request_timeout_secs: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ExportToolArgs {
    spec: Option<String>,
    #[serde(rename = "char")]
    char_slug: Option<String>,
    out: Option<PathBuf>,
    install: bool,
    create: bool,
    install_dir: Option<PathBuf>,
    milestones: Option<Vec<String>>,
    unified_level_interval: bool,
    link: Option<String>,
    strict_ws_pool: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ItemEvalToolArgs {
    build: Option<String>,
    #[serde(rename = "char")]
    char_slug: Option<String>,
    item: Option<PathBuf>,
    item_text: Option<String>,
    clipboard: bool,
    slot: Option<String>,
    milestone: Option<String>,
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

define_solver_args!(SolveTreeToolArgs {
    backbone_only: bool,
    skip_attributes: bool,
    weapon_set_split: bool,
});

define_solver_args!(OptimizeToolArgs {
    skip_weapon_set_split: bool,
    #[serde(default = "def_usize::<6>")]
    ws_max_rounds: usize,
    #[serde(default = "def_usize::<6>")]
    ws_max_branch_size: usize,
    skip_anoint: bool,
    anoint_metric: AnointMetric,
    #[serde(default = "def_usize::<10>")]
    anoint_top: usize,
    include_unverified_anoints: bool,
    apply_anoint: bool,
});

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct SupportsToolArgs {
    spec: Option<String>,
    #[serde(rename = "char")]
    char_slug: Option<String>,
    #[serde(default = "def_usize::<1>")]
    group: usize,
    replace_gem: Option<usize>,
    stat_set: Option<u32>,
    milestone: Option<String>,
    weapon_set: Option<u8>,
    metric: SupportRankMetric,
    #[serde(default = "def_usize::<25>")]
    top: usize,
    candidate_supports: Vec<String>,
    include_same_family: bool,
    exclude_conditional: bool,
    exclude_unverified: bool,
    level: Option<u32>,
    quality: u32,
    request_timeout_secs: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct SensitivityToolArgs {
    spec: Option<String>,
    #[serde(rename = "char")]
    char_slug: Option<String>,
    milestone: Option<String>,
    weapon_set: Option<u8>,
    group: Option<usize>,
    sort: SensitivitySortBy,
    #[serde(default = "def_true")]
    use_full_dps: bool,
    request_timeout_secs: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct SynergyToolArgs {
    mechanic: Option<String>,
    include_unverified: bool,
    #[serde(default = "def_usize::<20>")]
    limit: usize,
    db: Option<PathBuf>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RadarToolArgs {
    #[serde(default = "def_league")]
    league: String,
    skill: Option<String>,
    unique: Option<String>,
    offline: bool,
    snapshot: Option<PathBuf>,
    no_cache: bool,
    base_url: Option<String>,
    #[serde(default = "def_u64::<10>")]
    timeout_secs: u64,
    db: Option<PathBuf>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct CharacterListToolArgs {
    include_archived: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct CharacterShowToolArgs {
    slug: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CharacterUseToolArgs {
    slug: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct SnapshotDiffToolArgs {
    #[serde(rename = "char")]
    char_slug: Option<String>,
    from: Option<String>,
    to: Option<String>,
    milestone: Option<String>,
    request_timeout_secs: Option<u64>,
}

pub(crate) fn cached_tool_definitions() -> &'static [ToolDefinition] {
    static TOOL_DEFS: OnceLock<Vec<ToolDefinition>> = OnceLock::new();
    TOOL_DEFS.get_or_init(build_tool_definitions).as_slice()
}

pub fn list_tool_definitions() -> Vec<ToolDefinition> {
    cached_tool_definitions().to_vec()
}

type Prop = (&'static str, JsonValue);

fn tool_def(
    name: &str,
    description: &str,
    props: impl IntoIterator<Item = Prop>,
    required: &[&str],
) -> ToolDefinition {
    let map: JsonMap<String, JsonValue> =
        props.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    let mut schema = JsonMap::from_iter([
        ("type".into(), json!("object")),
        ("properties".into(), JsonValue::Object(map)),
        ("additionalProperties".into(), json!(false)),
    ]);
    if !required.is_empty() {
        schema.insert("required".into(), json!(required));
    }
    ToolDefinition {
        name: name.into(),
        description: description.into(),
        input_schema: JsonValue::Object(schema),
    }
}

fn p_str(k: &'static str, d: &str) -> Prop {
    (k, json!({ "type": "string", "description": d }))
}
fn p_str1(k: &'static str, d: &str) -> Prop {
    (
        k,
        json!({ "type": "string", "minLength": 1, "description": d }),
    )
}
fn p_bool(k: &'static str, def: bool, d: &str) -> Prop {
    (
        k,
        json!({ "type": "boolean", "default": def, "description": d }),
    )
}
fn p_strs(k: &'static str, d: &str) -> Prop {
    (
        k,
        json!({ "type": "array", "items": { "type": "string" }, "description": d }),
    )
}
fn p_u32s(k: &'static str, d: &str) -> Prop {
    (
        k,
        json!({ "type": "array", "items": { "type": "integer", "minimum": 0 }, "description": d }),
    )
}
fn p_enum(k: &'static str, vals: &[&str], def: Option<&str>, d: &str) -> Prop {
    let mut m = JsonMap::from_iter([
        ("type".into(), json!("string")),
        ("enum".into(), json!(vals)),
        ("description".into(), json!(d)),
    ]);
    if let Some(v) = def {
        m.insert("default".into(), json!(v));
    }
    (k, JsonValue::Object(m))
}
fn p_int(k: &'static str, min: u64, def: Option<u64>, d: &str) -> Prop {
    let mut m = JsonMap::from_iter([
        ("type".into(), json!("integer")),
        ("minimum".into(), json!(min)),
        ("description".into(), json!(d)),
    ]);
    if let Some(v) = def {
        m.insert("default".into(), json!(v));
    }
    (k, JsonValue::Object(m))
}
fn p_ws() -> Prop {
    (
        "weapon_set",
        json!({ "type": "integer", "minimum": 1, "maximum": 3, "description": "Optional weapon set override (1, 2, or 3)." }),
    )
}
fn p_build(k: &'static str) -> Prop {
    p_str1(
        k,
        "Path to spec/XML, inline PoB2 XML, or share code (omit to use char/active).",
    )
}
fn p_char() -> Prop {
    p_str1("char", "Optional character slug under builds/<slug>/.")
}
fn p_ms() -> Prop {
    p_str(
        "milestone",
        "Optional milestone checkpoint (act1..act6, early-maps, endgame).",
    )
}
fn p_prof() -> Prop {
    p_enum(
        "profile",
        PROFILES,
        None,
        "Optional guardrail profile override.",
    )
}
fn p_to() -> Prop {
    p_int(
        "request_timeout_secs",
        1,
        None,
        "Optional worker RPC timeout override (seconds).",
    )
}
fn p_db() -> Prop {
    p_str(
        "db",
        "Optional SQLite index path override (defaults to data/poe2.db).",
    )
}
fn p_sws() -> Prop {
    p_bool(
        "strict_ws_pool",
        false,
        "Opt in to Rule 3 strict_ws_pool check.",
    )
}

fn common_solver_props(extra: impl IntoIterator<Item = Prop>) -> Vec<Prop> {
    let mut v = vec![
        p_build("spec"),
        p_char(),
        p_prof(),
        p_ms(),
        p_int("seed", 0, Some(0), "Deterministic RNG seed."),
        (
            "exploration_noise",
            json!({ "type": "number", "minimum": 0.0, "maximum": 0.25, "default": 0.0, "description": "Seeded exploration perturbation in [0.0, 0.25]." }),
        ),
        p_u32s("extra_required", "Additional required passive node IDs."),
        p_u32s(
            "blocked_nodes",
            "Passive node IDs excluded from allocation.",
        ),
        p_bool(
            "enumerate_ascendancy",
            false,
            "Enumerate legal ascendancy allocations.",
        ),
        p_bool(
            "include_unverified_ascendancy",
            false,
            "Include partial/unparsed ascendancy nodes.",
        ),
        p_int(
            "max_bundle_cost",
            0,
            Some(10),
            "Max hop-cost per greedy path bundle.",
        ),
        p_int(
            "max_candidates",
            0,
            None,
            "Optional cap on greedy candidates scored per step.",
        ),
        p_int(
            "max_main_points",
            0,
            None,
            "Optional cap on WS0 main-tree passive points.",
        ),
        p_bool(
            "allow_keystones",
            true,
            "Allow Keystones as greedy targets.",
        ),
        p_bool(
            "fill_remaining_small_nodes",
            true,
            "Enable 1-hop small passive fallback.",
        ),
        p_enum(
            "benchmark_jewel",
            JEWELS,
            None,
            "Optional benchmark rare jewel base.",
        ),
        p_sws(),
        p_to(),
        p_bool(
            "allow_unverified",
            false,
            "Allow running on engine_unverified builds.",
        ),
        p_str(
            "out",
            "Optional .toml/.json output path for the resulting BuildSpec.",
        ),
    ];
    v.extend(extra);
    v
}

fn build_tool_definitions() -> Vec<ToolDefinition> {
    vec![
        tool_def(
            "doctor",
            "Verify pinned vendor checkouts, LuaJIT + lua-utf8 runtime, headless PoB2 worker boot, and WSL2 interop.",
            [p_int(
                "boot_timeout_secs",
                1,
                Some(20),
                "Worker boot timeout in seconds.",
            )],
            &[],
        ),
        tool_def(
            "query",
            "Search the local PoE 2 v1.0 SQLite + FTS5 mechanics index with PoB2 parse-coverage metadata.",
            [
                p_str1(
                    "text",
                    "Search text (quotes, uppercase OR/AND, trailing * prefixes).",
                ),
                p_str("kind", "Optional entity kind filter."),
                p_str("scope", "Optional entity scope filter."),
                p_int("limit", 1, Some(20), "Max ranked hits to return."),
                p_db(),
            ],
            &["text"],
        ),
        tool_def(
            "node",
            "Inspect a passive node by numeric GGG ID or exact name with class overridePairs, neighbors, unlockConstraint, anoint recipe, variants, and coverage.",
            [
                (
                    "id_or_name",
                    json!({ "type": ["string", "integer"], "minLength": 1, "minimum": 0, "description": "Passive node numeric GGG ID or exact name." }),
                ),
                p_str(
                    "class",
                    "Optional class/ascendancy name or ID for overridePairs.",
                ),
                p_db(),
            ],
            &["id_or_name"],
        ),
        tool_def(
            "eval",
            "Evaluate a BuildSpec, PoB2 XML, share code, or character against headless PoB2.",
            [
                p_build("input"),
                p_char(),
                p_ms(),
                p_ws(),
                p_int(
                    "main_socket_group",
                    1,
                    None,
                    "Optional 1-based main socket group index.",
                ),
                p_to(),
            ],
            &[],
        ),
        tool_def(
            "check_tree",
            "Validate a build's passive tree against all 8 PoE 2 v1.0 legality rules.",
            [p_build("spec"), p_char(), p_ms(), p_sws()],
            &[],
        ),
        tool_def(
            "audit",
            "Run the 6-pass Anti-PoB-Warrior guardrail audit using the persistent PoB2 worker.",
            [p_build("spec"), p_char(), p_prof(), p_ms(), p_sws(), p_to()],
            &[],
        ),
        tool_def(
            "export",
            "Export a PoB2 share code and strict GGG .build v1 milestone files.",
            [
                p_build("spec"),
                p_char(),
                p_str("out", "Optional output directory override."),
                p_bool(
                    "install",
                    false,
                    "Install .build files into Windows BuildPlanner via /mnt/c.",
                ),
                p_bool(
                    "create",
                    false,
                    "Allow install to create BuildPlanner dir if missing.",
                ),
                p_str(
                    "install_dir",
                    "Explicit target directory override for install.",
                ),
                p_strs("milestones", "Optional specific milestones to stage."),
                p_bool(
                    "unified_level_interval",
                    false,
                    "Emit a single unified level_interval .build file.",
                ),
                p_str(
                    "link",
                    "Optional reference URL written into GGG .build link field.",
                ),
                p_sws(),
            ],
            &[],
        ),
        tool_def(
            "item_eval",
            "Compare a candidate item (file, inline text, or clipboard) against a build across active weapon sets.",
            [
                p_build("build"),
                p_char(),
                p_str("item", "Path to file containing raw item text."),
                p_str("item_text", "Inline raw PoE 2 / PoB2 item text."),
                p_bool("clipboard", false, "Read item text from Windows clipboard."),
                p_str("slot", "Optional explicit PoB2 equipment slot override."),
                p_ms(),
                p_to(),
            ],
            &[],
        ),
        tool_def(
            "death_log",
            "Append a structured death record to builds/<slug>/deaths.jsonl mapped against Pass 4 survivability floors.",
            [
                p_build("build"),
                p_char(),
                p_enum(
                    "damage_type",
                    &[
                        "physical",
                        "fire",
                        "cold",
                        "lightning",
                        "chaos",
                        "elemental",
                        "bleed",
                        "poison",
                        "ignite",
                        "freeze",
                        "shock",
                        "electrocute",
                        "stun",
                        "mixed",
                        "unknown",
                    ],
                    None,
                    "Fatal damage type (also accepts CLI aliases).",
                ),
                p_enum(
                    "kind",
                    &["hit", "dot"],
                    None,
                    "Damage delivery kind ('hit' or 'dot').",
                ),
                p_str1("source", "Source of the lethal hit or DoT."),
                p_strs("area_mods", "Optional active area/map modifiers."),
                p_str("notes", "Optional free-form notes."),
                p_prof(),
                p_ms(),
                p_str("slug", "Optional build slug override."),
                p_str("audit_file", "Optional saved audit --json report path."),
                p_str("log_file", "Optional output JSONL path override."),
                p_bool("no_eval", false, "Skip live PoB2 Pass 4 evaluation."),
                p_to(),
            ],
            &["damage_type", "kind", "source"],
        ),
        tool_def(
            "solve_tree",
            "Solve a legal PoE 2 v1.0 passive tree using the persistent PoB2 worker.",
            common_solver_props([
                p_bool(
                    "backbone_only",
                    false,
                    "Stop after Stage 2 KMB Steiner backbone.",
                ),
                p_bool(
                    "skip_attributes",
                    false,
                    "Skip Stage 4 generic attribute assignment.",
                ),
                p_bool("weapon_set_split", false, "Run Stage 5 Weapon-Set split."),
            ]),
            &[],
        ),
        tool_def(
            "optimize",
            "Run the full M5 optimization pipeline (Stages 1-6 + Tier C 6-pass audit).",
            common_solver_props([
                p_bool(
                    "skip_weapon_set_split",
                    false,
                    "Skip Stage 5 Weapon-Set split.",
                ),
                p_int(
                    "ws_max_rounds",
                    0,
                    Some(6),
                    "Max iterative rounds for WS split.",
                ),
                p_int(
                    "ws_max_branch_size",
                    0,
                    Some(6),
                    "Max branch size for WS split.",
                ),
                p_bool("skip_anoint", false, "Skip Stage 6 amulet anoint proposal."),
                p_enum(
                    "anoint_metric",
                    &["full_dps", "combined_dps", "total_ehp", "balanced"],
                    Some("full_dps"),
                    "Ranking metric for Stage 6 anoint.",
                ),
                p_int(
                    "anoint_top",
                    0,
                    Some(10),
                    "Top anoint recommendations to return (0 = all).",
                ),
                p_bool(
                    "include_unverified_anoints",
                    false,
                    "Include unparsed notables in anoint ranking.",
                ),
                p_bool(
                    "apply_anoint",
                    false,
                    "Apply #1 Tier-C-verified anoint to equipped Amulet.",
                ),
            ]),
            &[],
        ),
        tool_def(
            "supports",
            "Rank PoB2-compatible support gems for a socket group via Tier B mutations.",
            [
                p_build("spec"),
                p_char(),
                p_int("group", 1, Some(1), "1-based socket group index."),
                p_int(
                    "replace_gem",
                    1,
                    None,
                    "Optional 1-based gem index to replace.",
                ),
                p_int("stat_set", 1, None, "Optional 1-based statSet index."),
                p_ms(),
                p_ws(),
                p_enum(
                    "metric",
                    &["combined_dps", "full_dps", "total_dps", "total_dot_dps"],
                    Some("combined_dps"),
                    "Primary DPS ranking metric.",
                ),
                p_int(
                    "top",
                    0,
                    Some(25),
                    "Max ranked supports returned (0 = all).",
                ),
                p_strs("candidate_supports", "Optional explicit support gameId(s)."),
                p_bool(
                    "include_same_family",
                    false,
                    "Include existing or same-family supports.",
                ),
                p_bool(
                    "exclude_conditional",
                    false,
                    "Exclude conditional-padding supports.",
                ),
                p_bool(
                    "exclude_unverified",
                    false,
                    "Exclude supports with unparsed lines.",
                ),
                p_int("level", 0, None, "Optional support gem level override."),
                p_int("quality", 0, Some(0), "Support gem quality."),
                p_to(),
            ],
            &[],
        ),
        tool_def(
            "sensitivity",
            "Run fixed-probe Tier A affix sensitivity analysis for ranked gear stat weights.",
            [
                p_build("spec"),
                p_char(),
                p_ms(),
                p_ws(),
                p_int(
                    "group",
                    1,
                    None,
                    "Optional 1-based main socket group index.",
                ),
                p_enum(
                    "sort",
                    &["combined", "offence", "defence"],
                    Some("combined"),
                    "Sort order for probes.",
                ),
                p_bool(
                    "use_full_dps",
                    true,
                    "Score against FullDPS (true) or CombinedDPS (false).",
                ),
                p_to(),
            ],
            &[],
        ),
        tool_def(
            "synergy",
            "Run saved SQLite/FTS5 synergy queries pairing enablers and payoffs (full coverage default).",
            [
                p_str("mechanic", "Optional mechanic term or saved query ID."),
                p_bool(
                    "include_unverified",
                    false,
                    "Include partial/none/no_lines entities.",
                ),
                p_int("limit", 1, Some(20), "Max ranked synergy pairs to return."),
                p_db(),
            ],
            &[],
        ),
        tool_def(
            "radar",
            "Check Softcore Trade build popularity and Currency Exchange pricing with offline/snapshot fallback.",
            [
                (
                    "league",
                    json!({ "type": "string", "default": DEFAULT_LEAGUE, "description": "Target PoE 2 league name." }),
                ),
                p_str("skill", "Optional skill/support/class/ascendancy filter."),
                p_str("unique", "Optional unique or exchange item filter."),
                p_bool(
                    "offline",
                    false,
                    "Force offline mode without HTTP requests.",
                ),
                p_str("snapshot", "Optional local RadarSnapshotBundle JSON path."),
                p_bool(
                    "no_cache",
                    false,
                    "Bypass local file cache for live requests.",
                ),
                p_str("base_url", "Optional poe.ninja base URL override."),
                p_int("timeout_secs", 1, Some(10), "HTTP timeout in seconds."),
                p_db(),
            ],
            &[],
        ),
        tool_def(
            "character_list",
            "List isolated character workspaces under builds/<slug>/.",
            [p_bool(
                "include_archived",
                false,
                "Include archived character workspaces.",
            )],
            &[],
        ),
        tool_def(
            "character_show",
            "Inspect a character workspace (defaults to POE2LAB_CHAR or builds/.active).",
            [p_str1("slug", "Optional character slug.")],
            &[],
        ),
        tool_def(
            "character_use",
            "Set the active character slug in builds/.active.",
            [p_str1("slug", "Character slug to activate.")],
            &["slug"],
        ),
        tool_def(
            "snapshot_diff",
            "Evaluate and diff two character specs/snapshots via the persistent PoB2 worker.",
            [
                p_char(),
                p_str("from", "Baseline endpoint (default: live)."),
                p_str("to", "Target endpoint (default: planned)."),
                p_ms(),
                p_to(),
            ],
            &[],
        ),
    ]
}

fn validate_solver_common(
    profile: Option<&str>,
    jewel: Option<&str>,
    noise: f64,
    timeout: Option<u64>,
) -> DispatchRes<()> {
    validate_enum_opt(profile, "profile", PROFILES)?;
    validate_enum_opt(jewel, "benchmark_jewel", JEWELS)?;
    validate_exploration_noise(noise)?;
    validate_positive_opt(timeout, "request_timeout_secs")
}

fn ascendancy_mode(enumerate: bool) -> AscendancyMode {
    if enumerate {
        AscendancyMode::Enumerate
    } else {
        AscendancyMode::FromSpec
    }
}

pub fn dispatch_tool(
    ctx: &mut ToolExecutionContext<'_>,
    name: &str,
    raw_arguments: Option<JsonValue>,
) -> DispatchRes<CallToolResult> {
    let args_value = match raw_arguments {
        None | Some(JsonValue::Null) => json!({}),
        Some(val @ JsonValue::Object(_)) => val,
        Some(other) => {
            return Err(invalid_arg(format!(
                "tool 'arguments' must be a JSON object, got {other}"
            )));
        }
    };

    match name {
        "doctor" => {
            let a: DoctorToolArgs = parse_tool_args(name, args_value)?;
            validate_positive(a.boot_timeout_secs, "boot_timeout_secs")?;
            exec_json(run_doctor(
                ctx.paths,
                Duration::from_secs(a.boot_timeout_secs),
            ))
        }
        "query" => {
            let a: QueryToolArgs = parse_tool_args(name, args_value)?;
            validate_non_empty(&a.text, "text")?;
            validate_positive(a.limit as u64, "limit")?;
            exec_json(ctx.ensure_db(a.db.as_deref()).and_then(|db| {
                db.query(
                    &a.text,
                    &QueryOptions {
                        kind: a.kind,
                        scope: a.scope,
                        limit: a.limit,
                    },
                )
            }))
        }
        "node" => {
            let a: NodeToolArgs = parse_tool_args(name, args_value)?;
            validate_non_empty(&a.id_or_name, "id_or_name")?;
            exec_json(
                ctx.ensure_db(a.db.as_deref())
                    .and_then(|db| db.inspect_node(&a.id_or_name, a.class.as_deref())),
            )
        }
        "eval" => {
            let a: EvalToolArgs = parse_tool_args(name, args_value)?;
            validate_weapon_set_opt(a.weapon_set)?;
            validate_positive_opt(a.main_socket_group.map(|v| v as u64), "main_socket_group")?;
            validate_positive_opt(a.request_timeout_secs, "request_timeout_secs")?;
            let target = resolve_mcp_target(
                ctx.paths,
                a.input.as_deref(),
                a.char_slug.as_deref(),
                "input",
                false,
            )?;
            let opts = EvalOptions {
                milestone: a.milestone.or(target.default_milestone),
                weapon_set: a.weapon_set,
                main_socket_group: a.main_socket_group,
            };
            exec_json((|| {
                ctx.ensure_upstream()?;
                ctx.ensure_supervisor()?;
                let loaded = load_buildspec_input(
                    &target.input,
                    opts.milestone.as_deref(),
                    Some(ctx.paths),
                )?;
                ctx.run_with_timeout(a.request_timeout_secs, |_paths, cache| {
                    let sup = cache.supervisor.as_mut().expect("supervisor ensured");
                    let upstream = &cache.upstream.as_ref().expect("upstream ensured").value;
                    evaluate_loaded_with_supervisor(sup, &loaded, upstream, &opts)
                })
            })())
        }
        "check_tree" => {
            let a: CheckTreeToolArgs = parse_tool_args(name, args_value)?;
            let target = resolve_mcp_target(
                ctx.paths,
                a.spec.as_deref(),
                a.char_slug.as_deref(),
                "spec",
                false,
            )?;
            exec_json((|| {
                let paths = ctx.paths;
                let graph = ctx.ensure_graph()?;
                let ms = a.milestone.or(target.default_milestone);
                check_tree(paths, graph, &target.input, ms.as_deref(), a.strict_ws_pool)
            })())
        }
        "audit" => {
            let a: AuditToolArgs = parse_tool_args(name, args_value)?;
            validate_enum_opt(a.profile.as_deref(), "profile", PROFILES)?;
            validate_positive_opt(a.request_timeout_secs, "request_timeout_secs")?;
            let target = resolve_mcp_target(
                ctx.paths,
                a.spec.as_deref(),
                a.char_slug.as_deref(),
                "spec",
                false,
            )?;
            exec_json(execute_audit(ctx, target, a))
        }
        "export" => {
            let a: ExportToolArgs = parse_tool_args(name, args_value)?;
            let target = resolve_mcp_target(
                ctx.paths,
                a.spec.as_deref(),
                a.char_slug.as_deref(),
                "spec",
                false,
            )?;
            exec_json((|| {
                let default_out = target
                    .slug
                    .as_deref()
                    .map(|slug| {
                        Ok::<_, anyhow::Error>(character_dir(ctx.paths, slug)?.join("export"))
                    })
                    .transpose()?;
                let opts = ExportOptions {
                    out_dir: a.out.or(default_out),
                    milestones: a.milestones.filter(|v| !v.is_empty()),
                    staging_mode: if a.unified_level_interval {
                        StagingMode::UnifiedLevelInterval
                    } else {
                        StagingMode::PerMilestone
                    },
                    install: a.install,
                    create: a.create,
                    install_dir: a.install_dir,
                    link: a.link,
                    strict_ws_pool: a.strict_ws_pool,
                    live_notes: None,
                };
                ctx.ensure_export_resources()?;
                let resources = ctx.cache.export_resources();
                run_export_with_resources(ctx.paths, &target.input, &opts, false, &resources)
            })())
        }
        "item_eval" => {
            let a: ItemEvalToolArgs = parse_tool_args(name, args_value)?;
            validate_positive_opt(a.request_timeout_secs, "request_timeout_secs")?;
            let sources = usize::from(a.item.is_some())
                + usize::from(a.item_text.is_some())
                + usize::from(a.clipboard);
            if sources != 1 {
                return Err(invalid_arg(
                    "item_eval requires exactly one of 'item' (file path), 'item_text' (raw text), or 'clipboard: true'",
                ));
            }
            if a.item.as_deref() == Some(Path::new("-")) {
                return Err(invalid_arg(
                    "'item' cannot be '-' under MCP stdio transport; pass raw item text via 'item_text' instead",
                ));
            }
            let target = resolve_mcp_target(
                ctx.paths,
                a.build.as_deref(),
                a.char_slug.as_deref(),
                "build",
                true,
            )?;
            exec_json(execute_item_eval(ctx, target, a))
        }
        "death_log" => {
            let a: DeathLogToolArgs = parse_tool_args(name, args_value)?;
            validate_non_empty(&a.source, "source")?;
            validate_enum_opt(a.profile.as_deref(), "profile", PROFILES)?;
            validate_positive_opt(a.request_timeout_secs, "request_timeout_secs")?;
            let damage_type = DeathDamageType::from_str(&a.damage_type)
                .map_err(|e| invalid_arg(e.to_string()))?;
            let kind =
                DeathDamageKind::from_str(&a.kind).map_err(|e| invalid_arg(e.to_string()))?;
            let target = resolve_mcp_target(
                ctx.paths,
                a.build.as_deref(),
                a.char_slug.as_deref(),
                "build",
                true,
            )?;
            let opts = DeathLogOptions {
                build_input: target.input,
                damage_type,
                kind,
                source: a.source,
                area_mods: a.area_mods,
                notes: a.notes,
                profile: a.profile.or(target.default_profile),
                milestone: a.milestone.or(target.default_milestone),
                slug: a.slug.or(target.slug),
                audit_file: a.audit_file,
                log_file: a.log_file,
                no_eval: a.no_eval,
            };
            exec_json(ctx.execute_death_log_cached(a.request_timeout_secs, &opts))
        }
        "solve_tree" => {
            let a: SolveTreeToolArgs = parse_tool_args(name, args_value)?;
            validate_solver_common(
                a.profile.as_deref(),
                a.benchmark_jewel.as_deref(),
                a.exploration_noise,
                a.request_timeout_secs,
            )?;
            let target = resolve_mcp_target(
                ctx.paths,
                a.spec.as_deref(),
                a.char_slug.as_deref(),
                "spec",
                false,
            )?;
            exec_json(execute_solve_tree(ctx, target, a))
        }
        "optimize" => {
            let a: OptimizeToolArgs = parse_tool_args(name, args_value)?;
            validate_solver_common(
                a.profile.as_deref(),
                a.benchmark_jewel.as_deref(),
                a.exploration_noise,
                a.request_timeout_secs,
            )?;
            let target = resolve_mcp_target(
                ctx.paths,
                a.spec.as_deref(),
                a.char_slug.as_deref(),
                "spec",
                false,
            )?;
            exec_json(execute_optimize(ctx, target, a))
        }
        "supports" => {
            let a: SupportsToolArgs = parse_tool_args(name, args_value)?;
            if a.group == 0 {
                return Err(invalid_arg(
                    "'group' must be >= 1 (1-based socket group index)",
                ));
            }
            validate_positive_opt(a.replace_gem.map(|v| v as u64), "replace_gem")?;
            validate_weapon_set_opt(a.weapon_set)?;
            validate_positive_opt(a.request_timeout_secs, "request_timeout_secs")?;
            let target = resolve_mcp_target(
                ctx.paths,
                a.spec.as_deref(),
                a.char_slug.as_deref(),
                "spec",
                false,
            )?;
            exec_json(execute_supports(ctx, target, a))
        }
        "sensitivity" => {
            let a: SensitivityToolArgs = parse_tool_args(name, args_value)?;
            validate_weapon_set_opt(a.weapon_set)?;
            validate_positive_opt(a.group.map(|v| v as u64), "group")?;
            validate_positive_opt(a.request_timeout_secs, "request_timeout_secs")?;
            let target = resolve_mcp_target(
                ctx.paths,
                a.spec.as_deref(),
                a.char_slug.as_deref(),
                "spec",
                false,
            )?;
            exec_json(execute_sensitivity(ctx, target, a))
        }
        "synergy" => {
            let a: SynergyToolArgs = parse_tool_args(name, args_value)?;
            validate_positive(a.limit as u64, "limit")?;
            exec_json(ctx.ensure_db(a.db.as_deref()).and_then(|db| {
                query_synergies(
                    db,
                    &SynergyOptions {
                        mechanic: a.mechanic,
                        include_unverified: a.include_unverified,
                        limit: a.limit,
                    },
                )
            }))
        }
        "radar" => {
            let a: RadarToolArgs = parse_tool_args(name, args_value)?;
            validate_positive(a.timeout_secs, "timeout_secs")?;
            exec_json(run_radar(
                ctx.paths,
                &RadarOptions {
                    league: a.league,
                    skill: a.skill,
                    unique: a.unique,
                    offline: a.offline,
                    base_url: a.base_url,
                    timeout_secs: a.timeout_secs,
                    cache_dir: None,
                    no_cache: a.no_cache,
                    snapshot: a.snapshot,
                    db_path: a.db,
                },
            ))
        }
        "character_list" => {
            let a: CharacterListToolArgs = parse_tool_args(name, args_value)?;
            exec_json(list_characters_report(ctx.paths, a.include_archived))
        }
        "character_show" => {
            let a: CharacterShowToolArgs = parse_tool_args(name, args_value)?;
            validate_slug_opt(a.slug.as_deref())?;
            exec_json(show_character(ctx.paths, a.slug.as_deref()))
        }
        "character_use" => {
            let a: CharacterUseToolArgs = parse_tool_args(name, args_value)?;
            validate_slug(&a.slug)?;
            exec_json(
                set_active_character(ctx.paths, a.slug.trim()).map(|profile| CharacterUseReport {
                    active_slug: profile.slug.clone(),
                    character: profile,
                }),
            )
        }
        "snapshot_diff" => {
            let a: SnapshotDiffToolArgs = parse_tool_args(name, args_value)?;
            validate_positive_opt(a.request_timeout_secs, "request_timeout_secs")?;
            validate_slug_opt(a.char_slug.as_deref())?;
            let opts = SnapshotDiffOptions {
                char_slug: a.char_slug,
                from: a.from,
                to: a.to,
                milestone: a.milestone,
            };
            exec_json((|| {
                ctx.ensure_supervisor_and_graph()?;
                ctx.run_with_timeout(a.request_timeout_secs, |paths, cache| {
                    let sup = cache.supervisor.as_mut().expect("supervisor ensured");
                    let graph = cache.graph.as_deref().expect("graph ensured");
                    diff_snapshots_with_supervisor(paths, sup, graph, &opts)
                })
            })())
        }
        unknown => Err(ToolDispatchError::UnknownTool(unknown.to_string())),
    }
}

fn execute_audit(
    ctx: &mut ToolExecutionContext<'_>,
    target: ResolvedSpecTarget,
    a: AuditToolArgs,
) -> Result<AuditReport> {
    let ms = a.milestone.or(target.default_milestone);
    let mut loaded = load_buildspec_input(&target.input, ms.as_deref(), Some(ctx.paths))?;
    let milestones = ctx.ensure_milestones()?;
    apply_requested_milestone_if_needed(
        &mut loaded.spec,
        loaded.format,
        Some(Path::new(&loaded.source)),
        milestones,
        ms.as_deref(),
    )?;
    let opts = AuditOptions {
        profile: a.profile.or(target.default_profile),
        milestone: ms,
        strict_ws_pool: a.strict_ws_pool,
        skip_starter_gear: false,
    };
    ctx.with_audit_resources(a.request_timeout_secs, |sup, res, audit_ctx| {
        audit_spec_with_eval_and_context(
            sup,
            res,
            loaded.source,
            loaded.format,
            &loaded.spec,
            &opts,
            audit_ctx,
        )
        .map(|out| out.report)
    })
}

fn execute_item_eval(
    ctx: &mut ToolExecutionContext<'_>,
    target: ResolvedSpecTarget,
    a: ItemEvalToolArgs,
) -> Result<crate::copilot::ItemEvalReport> {
    let (raw_item, item_source) = if a.clipboard {
        read_item_from_clipboard()?
    } else if let Some(path) = a.item.as_deref() {
        read_item_from_file(path)?
    } else {
        (
            normalize_raw_item_text(a.item_text.as_deref().unwrap_or_default())?,
            ItemInputSource::Inline,
        )
    };
    let opts = ItemEvalOptions {
        slot: a.slot,
        milestone: a.milestone.or(target.default_milestone),
    };
    ctx.ensure_item_eval_session()?;
    let mut report = ctx.run_with_timeout(a.request_timeout_secs, |paths, cache| {
        let sup = cache.supervisor.as_mut().expect("supervisor ensured");
        evaluate_item_with_session(
            paths,
            sup,
            &mut cache.item_session,
            &target.input,
            &raw_item,
            item_source,
            &opts,
        )
    })?;
    if let Some(profile) = &target.character {
        flag_level_requirement(&mut report, profile.current_level);
    }
    Ok(report)
}

fn execute_solve_tree(
    ctx: &mut ToolExecutionContext<'_>,
    target: ResolvedSpecTarget,
    a: SolveTreeToolArgs,
) -> Result<crate::optimizer::SolveTreeReport> {
    let ms = a.milestone.or(target.default_milestone);
    let loaded = load_buildspec_input(&target.input, ms.as_deref(), Some(ctx.paths))?;
    let opts = SolveTreeOptions {
        profile: a.profile.or(target.default_profile),
        milestone: ms,
        seed: a.seed,
        exploration_noise: a.exploration_noise,
        extra_required: a.extra_required,
        blocked_nodes: a.blocked_nodes.into_iter().collect::<BTreeSet<_>>(),
        ascendancy_mode: ascendancy_mode(a.enumerate_ascendancy),
        include_unverified_ascendancy: a.include_unverified_ascendancy,
        backbone_only: a.backbone_only,
        max_bundle_cost: a.max_bundle_cost,
        max_candidates_per_step: a.max_candidates,
        max_main_points: a.max_main_points,
        allow_keystones: a.allow_keystones,
        fill_remaining_small_nodes: a.fill_remaining_small_nodes,
        benchmark_jewel: a.benchmark_jewel,
        skip_attributes: a.skip_attributes,
        run_weapon_set_split: a.weapon_set_split,
        weapon_set_split_options: WeaponSetSplitOptions::default(),
        strict_ws_pool: a.strict_ws_pool,
        allow_unverified: a.allow_unverified,
        out_spec_path: a.out,
    };
    ctx.with_audit_resources(a.request_timeout_secs, |sup, res, _| {
        solve_tree_with_supervisor(sup, res, loaded.source, loaded.format, &loaded.spec, &opts)
    })
}

fn execute_optimize(
    ctx: &mut ToolExecutionContext<'_>,
    target: ResolvedSpecTarget,
    a: OptimizeToolArgs,
) -> Result<crate::optimizer::OptimizeReport> {
    let ms = a.milestone.or(target.default_milestone);
    let loaded = load_buildspec_input(&target.input, ms.as_deref(), Some(ctx.paths))?;
    let opts = OptimizeOptions {
        profile: a.profile.or(target.default_profile),
        milestone: ms,
        seed: a.seed,
        exploration_noise: a.exploration_noise,
        extra_required: a.extra_required,
        blocked_nodes: a.blocked_nodes.into_iter().collect::<BTreeSet<_>>(),
        ascendancy_mode: ascendancy_mode(a.enumerate_ascendancy),
        include_unverified_ascendancy: a.include_unverified_ascendancy,
        max_bundle_cost: a.max_bundle_cost,
        max_candidates_per_step: a.max_candidates,
        max_main_points: a.max_main_points,
        allow_keystones: a.allow_keystones,
        fill_remaining_small_nodes: a.fill_remaining_small_nodes,
        benchmark_jewel: a.benchmark_jewel,
        skip_weapon_set_split: a.skip_weapon_set_split,
        weapon_set_split_options: WeaponSetSplitOptions {
            max_rounds: a.ws_max_rounds,
            max_branch_size: a.ws_max_branch_size,
            strict_ws_pool: a.strict_ws_pool,
            ..Default::default()
        },
        skip_anoint: a.skip_anoint,
        anoint_options: AnointOptions {
            metric: a.anoint_metric,
            top_n: a.anoint_top,
            include_unverified_coverage: a.include_unverified_anoints,
            ..Default::default()
        },
        apply_top_anoint: a.apply_anoint,
        strict_ws_pool: a.strict_ws_pool,
        allow_unverified: a.allow_unverified,
        out_spec_path: a.out,
    };
    ctx.with_audit_resources(a.request_timeout_secs, |sup, res, _| {
        optimize_spec_with_supervisor(sup, res, loaded.source, loaded.format, &loaded.spec, &opts)
    })
}

fn execute_supports(
    ctx: &mut ToolExecutionContext<'_>,
    target: ResolvedSpecTarget,
    a: SupportsToolArgs,
) -> Result<crate::optimizer::SupportsServiceReport> {
    let ms = a.milestone.or(target.default_milestone);
    let loaded = load_buildspec_input(&target.input, ms.as_deref(), Some(ctx.paths))?;
    let opts = SupportRankOptions {
        milestone: ms,
        group_index: a.group,
        replace_gem_index: a.replace_gem,
        stat_set: a.stat_set,
        weapon_set: a.weapon_set,
        metric: a.metric,
        top_n: a.top,
        candidate_support_ids: (!a.candidate_supports.is_empty()).then_some(a.candidate_supports),
        skip_same_family: !a.include_same_family,
        exclude_conditional: a.exclude_conditional,
        exclude_unverified_coverage: a.exclude_unverified,
        level: a.level,
        quality: a.quality,
    };
    ctx.ensure_supervisor()?;
    ctx.ensure_default_db()?;
    ctx.ensure_keys()?;
    let _ = ctx.ensure_milestones()?;
    ctx.run_with_timeout(a.request_timeout_secs, |paths, cache| {
        let sup = cache.supervisor.as_mut().expect("supervisor ensured");
        let db = &cache.default_db.as_ref().expect("default db ensured").value;
        let keys = &cache.keys.as_ref().expect("keys ensured").value;
        let milestones = &cache.milestones.as_ref().expect("milestones ensured").value;
        supports_with_supervisor(
            paths,
            sup,
            db,
            keys,
            milestones,
            ServiceInput {
                source: loaded.source,
                input_format: loaded.format,
                spec: &loaded.spec,
            },
            &opts,
        )
    })
}

fn execute_sensitivity(
    ctx: &mut ToolExecutionContext<'_>,
    target: ResolvedSpecTarget,
    a: SensitivityToolArgs,
) -> Result<crate::optimizer::SensitivityServiceReport> {
    let ms = a.milestone.or(target.default_milestone);
    let loaded = load_buildspec_input(&target.input, ms.as_deref(), Some(ctx.paths))?;
    let opts = SensitivityOptions {
        milestone: ms,
        weapon_set: a.weapon_set,
        main_socket_group: a.group,
        use_full_dps: a.use_full_dps,
        sort_by: a.sort,
        probes: None,
    };
    ctx.ensure_supervisor()?;
    ctx.ensure_keys()?;
    let _ = ctx.ensure_milestones()?;
    ctx.run_with_timeout(a.request_timeout_secs, |paths, cache| {
        let sup = cache.supervisor.as_mut().expect("supervisor ensured");
        let keys = &cache.keys.as_ref().expect("keys ensured").value;
        let milestones = &cache.milestones.as_ref().expect("milestones ensured").value;
        sensitivity_with_supervisor(
            paths,
            sup,
            keys,
            milestones,
            ServiceInput {
                source: loaded.source,
                input_format: loaded.format,
                spec: &loaded.spec,
            },
            &opts,
        )
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::config::WorkspacePaths;
    use crate::mcp::{McpServer, McpServerConfig};

    #[test]
    fn tool_definitions_are_cached_in_once_lock_and_direct_io_matches_handle_line() {
        let first = cached_tool_definitions();
        let second = cached_tool_definitions();
        assert_eq!(first.as_ptr(), second.as_ptr());
        assert_eq!(first.len(), TOOL_NAMES.len());
        let names: Vec<&str> = first.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, TOOL_NAMES);
        assert_eq!(list_tool_definitions().len(), TOOL_NAMES.len());

        let paths = WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
            .expect("workspace paths");
        let req = r#"{"jsonrpc":"2.0","id":7,"method":"tools/list","params":{}}"#;
        let mut server =
            McpServer::new(paths, McpServerConfig::default()).expect("create McpServer");
        let via_handle = server.handle_line(req).expect("handle_line response");
        let via_handle_val = serde_json::to_value(&via_handle).expect("serialize handle_line");

        let mut out_bytes = Vec::new();
        server
            .run_io(Cursor::new(format!("{req}\n")), &mut out_bytes)
            .expect("run_io");
        let via_io_val: JsonValue =
            serde_json::from_slice(&out_bytes).expect("parse run_io output");
        assert_eq!(via_io_val, via_handle_val);
    }

    #[test]
    fn mcp_live_build_target_prefers_live_toml_while_planned_target_uses_spec_toml() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let real_paths = WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
            .expect("workspace paths");
        let profiles_dst = dir.path().join("profiles");
        std::fs::create_dir_all(&profiles_dst).expect("mkdir profiles");
        for entry in std::fs::read_dir(real_paths.root.join("profiles")).expect("read profiles") {
            let entry = entry.expect("dir entry");
            if entry.path().is_file() {
                std::fs::copy(entry.path(), profiles_dst.join(entry.file_name()))
                    .expect("copy profile");
            }
        }
        let temp_paths = WorkspacePaths {
            root: dir.path().to_path_buf(),
        };
        let profile = crate::character::create_character(
            &temp_paths,
            crate::character::CreateCharacterOptions {
                slug: "mcp-live-test".to_string(),
                display_name: Some("MCP Live".to_string()),
                class: Some("Witch".to_string()),
                ascendancy: None,
                league: None,
                current_level: Some(10),
                current_milestone: Some("act1".to_string()),
                guardrail_profile: Some("balanced".to_string()),
                from: None,
                tags: Vec::new(),
                notes: None,
                activate: true,
            },
        )
        .expect("create char");
        let live_spec =
            crate::character::build_fresh_live_spec(&profile, "act1").expect("fresh live");
        let live_path =
            crate::character::write_live_spec_atomic(&temp_paths, &profile.slug, &live_spec)
                .expect("write live");

        let planned = resolve_mcp_target(&temp_paths, None, Some(&profile.slug), "spec", false)
            .expect("planned target");
        assert!(planned.input.ends_with("spec.toml"));

        let live = resolve_mcp_target(&temp_paths, None, Some(&profile.slug), "build", true)
            .expect("live target");
        assert_eq!(PathBuf::from(&live.input), live_path);
    }
}
