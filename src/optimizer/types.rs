use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::eval::{InputFormat, UpstreamPins};
use crate::guardrails::{
    AuditReport, BenchmarkJewelTemplate, GuardrailProfile, MilestoneProfile, OutputKeyRegistry,
    Pass1CoverageReport, SurvivabilityFloors,
};
use crate::pob::HelloFrame;
use crate::tree::{
    PassiveGraph, SteinerBackbone, TreeValidationReport, WeaponSetSplitOptions,
    WeaponSetSplitReport,
};

use super::anoint::{AnointOptions, AnointReport};
use super::attr_prune_types::AttrPruneReport;
use super::attrs::AttributeSolverResult;
use super::gear_target_types::GearTarget;
use super::greedy::ObjectiveMetrics;
use super::greedy_report::GreedyFillResult;
use super::provenance::PickProvenance;
use super::sensitivity::SensitivityReport;
use super::slot_priority::{NextUpgrade, SlotStatPriority};
use super::staged_attrs::StagedAttributeFlip;
use super::staged_audit::StagedAudit;
use super::supports::SupportRankReport;

/// Shared read-only graph, milestone, guardrail profile, and output-key registry for
/// single-stage optimizer entry points (`resolve_ascendancy_stage`, `greedy_fill`,
/// `solve_attributes_joint`).
#[derive(Clone, Copy)]
pub struct StageEvalEnv<'a> {
    pub graph: &'a PassiveGraph,
    pub milestone: &'a MilestoneProfile,
    pub profile: &'a GuardrailProfile,
    pub keys: &'a OutputKeyRegistry,
}

/// Source metadata and parsed `BuildSpec` shared by supervisor-backed optimizer services.
#[derive(Clone)]
pub struct ServiceInput<'a> {
    pub source: String,
    pub input_format: InputFormat,
    pub spec: &'a BuildSpec,
}

/// Inputs for Tier A candidate bundle scoring (`score_candidate_bundles`).
#[derive(Clone, Copy)]
pub struct BundleScoreEnv<'a> {
    pub spec: &'a BuildSpec,
    pub profile: &'a GuardrailProfile,
    pub floors: &'a SurvivabilityFloors,
    pub keys: &'a OutputKeyRegistry,
    pub base_metrics: &'a ObjectiveMetrics,
    pub benchmark_jewel: Option<&'a BenchmarkJewelTemplate>,
    pub clear_scaling_ratio: Option<f64>,
    pub need_clear_delta: bool,
}

/// Per-stage wall-clock timings (milliseconds) for the M5 tree-solver / optimizer pipeline.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineTimingsMs {
    pub worker_boot_ms: u64,
    pub preflight_ms: u64,
    pub ascendancy_ms: u64,
    pub steiner_backbone_ms: u64,
    pub greedy_fill_ms: u64,
    pub attributes_ms: u64,
    pub attr_prune_ms: u64,
    pub weapon_set_split_ms: u64,
    pub anoint_ms: u64,
    pub final_audit_ms: u64,
    pub staged_audits_ms: u64,
    pub staged_attrs_ms: u64,
    pub total_ms: u64,
}

/// Strategy for Stage 1 Ascendancy resolution (§6.10 step 1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AscendancyMode {
    /// Preserve the ascendancy allocation declared in the input `BuildSpec` plus any ascendancy
    /// nodes in `spec.tree.required` (default).
    #[default]
    FromSpec,
    /// Enumerate maximal legal connected ascendancy allocations up to the milestone's ascendancy
    /// point cap (containing all required ascendancy nodes), score them via PoB2, and select the
    /// highest-scoring feasible allocation.
    Enumerate,
}

impl AscendancyMode {
    pub fn from_enumerate_flag(enumerate: bool) -> Self {
        if enumerate {
            Self::Enumerate
        } else {
            Self::FromSpec
        }
    }
}

/// Configuration for Stage 1 Ascendancy resolution (§6.10 step 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AscendancyStageOptions {
    pub mode: AscendancyMode,
    /// Allow enumerating ascendancy nodes with partial or unparsed coverage lines (default `false`
    /// per §1 Principle 2: unmodelled mechanics are never ranked by number). Required ascendancy
    /// nodes in `spec.tree.required` are always preserved.
    pub include_unverified_nodes: bool,
    /// Deterministic upper bound on enumerated ascendancy candidates evaluated in PoB2.
    pub max_candidates: usize,
    /// Non-traversable passive node IDs.
    pub blocked_nodes: BTreeSet<u32>,
    /// Enforce §6.4 Rule 3 `strict_ws_pool`.
    pub strict_ws_pool: bool,
}

impl Default for AscendancyStageOptions {
    fn default() -> Self {
        Self {
            mode: AscendancyMode::FromSpec,
            include_unverified_nodes: false,
            max_candidates: 64,
            blocked_nodes: BTreeSet::new(),
            strict_ws_pool: false,
        }
    }
}

/// Summary report emitted by Stage 1 Ascendancy resolution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AscendancyStageReport {
    pub mode: AscendancyMode,
    pub ascendancy_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy_name: Option<String>,
    pub points_cap: u32,
    pub points_used: u32,
    pub selected_nodes: Vec<u32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub selected_variants: BTreeMap<u32, u32>,
    pub candidates_enumerated: usize,
    pub candidates_evaluated: usize,
    pub skipped_unverified_nodes: usize,
    pub duration_ms: u64,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Comparison between the Stage 2 Steiner backbone and the final optimized build on the §6.10
/// objective (verified via Tier C `load_xml` + `eval`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObjectiveComparison {
    pub backbone_points: u32,
    pub final_points: u32,
    pub backbone_metrics: ObjectiveMetrics,
    pub final_metrics: ObjectiveMetrics,
    pub boss_dps_delta: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boss_dps_gain_pct: Option<f64>,
    pub barrier_delta: f64,
    pub clear_dps_floor_met: bool,
    pub beats_backbone: bool,
    pub passed_target_audit: bool,
    pub passed_starter_audit: bool,
    pub passed_full_audit: bool,
}

/// Options for `poe2lab solve-tree` (Stages 1–4 + optional Stage 5 weapon-set split).
#[derive(Debug, Clone)]
pub struct SolveTreeOptions {
    pub profile: Option<String>,
    pub milestone: Option<String>,
    pub seed: u64,
    pub exploration_noise: f64,
    /// Additional required passive node IDs merged with `spec.tree.required`.
    pub extra_required: Vec<u32>,
    /// Non-traversable passive node IDs.
    pub blocked_nodes: BTreeSet<u32>,
    pub ascendancy_mode: AscendancyMode,
    pub include_unverified_ascendancy: bool,
    /// Stop after Stage 2 KMB Steiner backbone (with Tier C verification) without running greedy fill.
    pub backbone_only: bool,
    pub max_bundle_cost: u32,
    pub max_candidates_per_step: Option<usize>,
    pub max_main_points: Option<u32>,
    pub allow_keystones: bool,
    pub fill_remaining_small_nodes: bool,
    pub benchmark_jewel: Option<String>,
    pub skip_attributes: bool,
    pub run_weapon_set_split: bool,
    pub weapon_set_split_options: WeaponSetSplitOptions,
    pub strict_ws_pool: bool,
    /// Allow optimizing builds flagged `engine_unverified` by Pass 1 (default `false` per §6.6).
    pub allow_unverified: bool,
    /// Optional output path to write the solved `BuildSpec` (`.toml` or `.json`).
    pub out_spec_path: Option<PathBuf>,
}

impl Default for SolveTreeOptions {
    fn default() -> Self {
        Self {
            profile: None,
            milestone: None,
            seed: 0,
            exploration_noise: 0.0,
            extra_required: Vec::new(),
            blocked_nodes: BTreeSet::new(),
            ascendancy_mode: AscendancyMode::FromSpec,
            include_unverified_ascendancy: false,
            backbone_only: false,
            max_bundle_cost: 10,
            max_candidates_per_step: None,
            max_main_points: None,
            allow_keystones: true,
            fill_remaining_small_nodes: true,
            benchmark_jewel: None,
            skip_attributes: false,
            run_weapon_set_split: false,
            weapon_set_split_options: WeaponSetSplitOptions::default(),
            strict_ws_pool: false,
            allow_unverified: false,
            out_spec_path: None,
        }
    }
}

/// Complete report returned by `poe2lab solve-tree`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SolveTreeReport {
    pub solved: bool,
    pub engine_unverified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aborted_reason: Option<String>,
    pub input: String,
    pub input_format: InputFormat,
    pub profile: String,
    pub milestone: String,
    pub seed: u64,
    pub upstream: UpstreamPins,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<HelloFrame>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preflight_pass1: Option<Pass1CoverageReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy: Option<AscendancyStageReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backbone: Option<SteinerBackbone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub greedy_fill: Option<GreedyFillResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attributes: Option<AttributeSolverResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attr_prune: Option<AttrPruneReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_set_split: Option<WeaponSetSplitReport>,
    pub spec: BuildSpec,
    pub tree_legality: TreeValidationReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<PickProvenance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written_spec_path: Option<String>,
    pub timings_ms: PipelineTimingsMs,
}

/// Options for the full M5 optimization pipeline (`poe2lab optimize`).
#[derive(Debug, Clone)]
pub struct OptimizeOptions {
    pub profile: Option<String>,
    pub milestone: Option<String>,
    pub seed: u64,
    pub exploration_noise: f64,
    /// Additional required passive node IDs merged with `spec.tree.required`.
    pub extra_required: Vec<u32>,
    /// Non-traversable passive node IDs.
    pub blocked_nodes: BTreeSet<u32>,
    pub ascendancy_mode: AscendancyMode,
    pub include_unverified_ascendancy: bool,
    pub max_bundle_cost: u32,
    pub max_candidates_per_step: Option<usize>,
    pub max_main_points: Option<u32>,
    pub allow_keystones: bool,
    pub fill_remaining_small_nodes: bool,
    pub benchmark_jewel: Option<String>,
    pub skip_weapon_set_split: bool,
    pub weapon_set_split_options: WeaponSetSplitOptions,
    pub skip_anoint: bool,
    pub anoint_options: AnointOptions,
    /// When `true` and the #1 proposed anoint passes Tier C Amulet verification, apply
    /// `Allocates <Notable>` directly to the equipped Amulet before the final audit.
    pub apply_top_anoint: bool,
    pub strict_ws_pool: bool,
    /// Allow optimizing builds flagged `engine_unverified` by Pass 1 (default `false` per §6.6).
    pub allow_unverified: bool,
    /// Optional output path to write the optimized `BuildSpec` (`.toml` or `.json`).
    pub out_spec_path: Option<PathBuf>,
}

impl Default for OptimizeOptions {
    fn default() -> Self {
        Self {
            profile: None,
            milestone: None,
            seed: 0,
            exploration_noise: 0.0,
            extra_required: Vec::new(),
            blocked_nodes: BTreeSet::new(),
            ascendancy_mode: AscendancyMode::FromSpec,
            include_unverified_ascendancy: false,
            max_bundle_cost: 10,
            max_candidates_per_step: None,
            max_main_points: None,
            allow_keystones: true,
            fill_remaining_small_nodes: true,
            benchmark_jewel: None,
            skip_weapon_set_split: false,
            weapon_set_split_options: WeaponSetSplitOptions::default(),
            skip_anoint: false,
            anoint_options: AnointOptions::default(),
            apply_top_anoint: false,
            strict_ws_pool: false,
            allow_unverified: false,
            out_spec_path: None,
        }
    }
}

/// Complete report returned by the full M5 pipeline (`poe2lab optimize`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OptimizeReport {
    /// True when the pipeline completed (not aborted), the Tier C full audit passed in BOTH
    /// starter and target gear, and `objective.clear_dps_floor` was met.
    pub passed: bool,
    pub audit_passed: bool,
    pub clear_dps_floor_met: bool,
    pub engine_unverified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aborted_reason: Option<String>,
    pub input: String,
    pub input_format: InputFormat,
    pub profile: String,
    pub milestone: String,
    pub seed: u64,
    pub upstream: UpstreamPins,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<HelloFrame>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preflight_pass1: Option<Pass1CoverageReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy: Option<AscendancyStageReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backbone: Option<SteinerBackbone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub greedy_fill: Option<GreedyFillResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attributes: Option<AttributeSolverResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attr_prune: Option<AttrPruneReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_set_split: Option<WeaponSetSplitReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anoint: Option<AnointReport>,
    #[serde(default)]
    pub starter_attribute_reconciled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_audit: Option<AuditReport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub staged_audits: Vec<StagedAudit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub staged_attribute_flips: Vec<StagedAttributeFlip>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective: Option<ObjectiveComparison>,
    pub spec: BuildSpec,
    pub tree_legality: TreeValidationReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<PickProvenance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written_spec_path: Option<String>,
    pub timings_ms: PipelineTimingsMs,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Top-level CLI/MCP report emitted by `poe2lab supports`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupportsServiceReport {
    pub input: String,
    pub input_format: InputFormat,
    pub upstream: UpstreamPins,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<HelloFrame>,
    pub duration_ms: u64,
    #[serde(flatten)]
    pub report: SupportRankReport,
}

/// Top-level CLI/MCP report emitted by `poe2lab sensitivity`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SensitivityServiceReport {
    pub input: String,
    pub input_format: InputFormat,
    pub upstream: UpstreamPins,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<HelloFrame>,
    pub duration_ms: u64,
    /// Top single-affix change per equipped, unlocked slot, ordered by score.
    #[serde(default)]
    pub next_upgrades: Vec<NextUpgrade>,
    #[serde(flatten)]
    pub report: SensitivityReport,
    /// Per-slot affixes to chase, ranked by PoB2 on the build's own items.
    #[serde(default)]
    pub slots: Vec<SlotStatPriority>,
    /// The base and affixes to look for in each slot, whatever is worn there now.
    #[serde(default)]
    pub gear_targets: Vec<GearTarget>,
}
