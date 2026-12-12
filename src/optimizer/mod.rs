pub mod anoint;
pub mod attrs;
pub mod greedy;
pub mod sensitivity;
pub mod supports;

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml};
use crate::config::WorkspacePaths;
use crate::db::{CoverageOverallStatus, IndexDb, default_db_path, summarize_coverage};
use crate::eval::{InputFormat, UpstreamPins};
use crate::guardrails::{
    AuditOptions, AuditReport, FindingSeverity, GuardrailProfile, GuardrailsFile,
    MilestoneProfile, MilestonesFile, OutputKeyRegistry, Pass1CoverageReport,
    StarterGearProfileFile, SurvivabilityFloors, audit_spec_with_supervisor,
    generate_starter_build, load_buildspec_input, primary_skill_group_for_ws, run_pass1_coverage,
};
use crate::pob::{DeltaNodeAdd, DeltaOverride, HelloFrame, PobSupervisor};
use crate::tree::{
    AscendancyTreeInfo, EngineTreeGrants, PassiveGraph, PassiveNode, SteinerBackbone,
    SteinerOptions, TreeValidationReport, WeaponSetSplitOptions, WeaponSetSplitReport,
    optimize_weapon_set_split, solve_steiner_backbone, validate_tree,
};

pub use anoint::{
    AnointCandidate, AnointMetric, AnointOptions, AnointRecommendation, AnointReport,
    AnointTierCVerification, apply_anoint_line_to_item_raw, load_anointable_notables,
    propose_anoints,
};
pub use attrs::{
    AttributeDeficitSnapshot, AttributeSolverConfig, AttributeSolverResult, JointAttributeSolveResult,
    WeaponSetAttrState, solve_attributes, solve_attributes_joint,
};
pub use greedy::{
    CandidateTargetKind, GreedyFillConfig, GreedyFillResult, GreedyStepRecord, ObjectiveMetrics,
    PathBundle, ScoredBundle, boss_scoring_spec, enumerate_candidate_bundles,
    find_clear_primary_group, greedy_fill, measure_clear_primary_none_dps, score_candidate_bundles,
};
pub use sensitivity::{
    ProbeCategory, ProbeSensitivityResult, RankedStatWeight, SensitivityOptions, SensitivityProbe,
    SensitivityReport, SensitivitySortBy, append_probe_mod_to_item_raw, default_sensitivity_probes,
    run_sensitivity_report,
};
pub use supports::{
    CompatibleSupportsScan, SupportCandidate, SupportEvaluation, SupportRankMetric,
    SupportRankOptions, SupportRankReport, can_support_skill_types, compatible_supports_for_group,
    does_type_expression_match, is_conditional_support_text, rank_supports,
};

const OBJ_EPS: f64 = 1e-9;

/// Per-stage wall-clock timings (milliseconds) for the M5 tree-solver / optimizer pipeline.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineTimingsMs {
    pub worker_boot_ms: u64,
    pub preflight_ms: u64,
    pub ascendancy_ms: u64,
    pub steiner_backbone_ms: u64,
    pub greedy_fill_ms: u64,
    pub attributes_ms: u64,
    pub weapon_set_split_ms: u64,
    pub anoint_ms: u64,
    pub final_audit_ms: u64,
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
    pub weapon_set_split: Option<WeaponSetSplitReport>,
    pub spec: BuildSpec,
    pub tree_legality: TreeValidationReport,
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
    pub weapon_set_split: Option<WeaponSetSplitReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anoint: Option<AnointReport>,
    #[serde(default)]
    pub starter_attribute_reconciled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_audit: Option<AuditReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective: Option<ObjectiveComparison>,
    pub spec: BuildSpec,
    pub tree_legality: TreeValidationReport,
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
    #[serde(flatten)]
    pub report: SensitivityReport,
}

/// Writes a `BuildSpec` to `path` (`.json` -> pretty JSON, otherwise pretty TOML), creating
/// parent directories if needed.
pub fn write_buildspec_file(spec: &BuildSpec, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to create parent directory for {}",
                path.display()
            )
        })?;
    }
    let is_json = path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"));
    let body = if is_json {
        serde_json::to_string_pretty(spec)
            .context("failed to serialize BuildSpec to JSON")?
    } else {
        toml::to_string_pretty(spec).context("failed to serialize BuildSpec to TOML")?
    };
    fs::write(path, body)
        .with_context(|| format!("failed to write BuildSpec to {}", path.display()))
}

// ---------------------------------------------------------------------------
// Stage 1: Ascendancy resolution / enumeration (§6.10 step 1)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct AscCandidate {
    nodes: Vec<u32>,
    variants: BTreeMap<u32, u32>,
    points_used: u32,
}

/// Resolves Stage 1 Ascendancy (§6.10 step 1):
/// - `FromSpec`: validates and preserves the spec's existing ascendancy allocation + any required
///   ascendancy nodes.
/// - `Enumerate`: enumerates maximal legal connected ascendancy subtrees up to `milestone.ascendancy_points`
///   containing all required ascendancy terminals, scores them in PoB2, and updates `spec` with the
///   highest-scoring legal allocation.
#[allow(clippy::too_many_arguments)]
pub fn resolve_ascendancy_stage(
    graph: &PassiveGraph,
    db: &IndexDb,
    spec: &mut BuildSpec,
    milestone: &MilestoneProfile,
    guardrail_profile: &GuardrailProfile,
    keys: &OutputKeyRegistry,
    sup: &mut PobSupervisor,
    opts: &AscendancyStageOptions,
) -> Result<AscendancyStageReport> {
    let started = Instant::now();
    let milestone_ctx = milestone.to_milestone_context();
    let asc_cap = u32::from(milestone.ascendancy_points.min(8));

    if spec.character.ascendancy.trim().is_empty() {
        return Ok(AscendancyStageReport {
            mode: opts.mode,
            ascendancy_id: String::new(),
            ascendancy_name: None,
            points_cap: asc_cap,
            points_used: 0,
            selected_nodes: Vec::new(),
            selected_variants: BTreeMap::new(),
            candidates_enumerated: 0,
            candidates_evaluated: 0,
            skipped_unverified_nodes: 0,
            duration_ms: started.elapsed().as_millis() as u64,
            notes: vec!["character has no ascendancy selected; skipped Stage 1".to_string()],
        });
    }

    let class_info = graph
        .class(&spec.character.class)
        .ok_or_else(|| anyhow::anyhow!("unknown class '{}'", spec.character.class))?;
    let asc_info = graph
        .ascendancy(&spec.character.ascendancy)
        .ok_or_else(|| anyhow::anyhow!("unknown ascendancy '{}'", spec.character.ascendancy))?;
    if asc_info.class_name != class_info.name {
        bail!(
            "ascendancy '{}' belongs to class '{}', not '{}'",
            asc_info.id,
            asc_info.class_name,
            class_info.name
        );
    }

    if opts.mode == AscendancyMode::FromSpec || asc_cap == 0 {
        let mut selected_nodes: Vec<u32> = spec
            .tree
            .nodes
            .iter()
            .copied()
            .filter(|&nid| {
                graph.node(nid).is_some_and(|n| {
                    !n.is_unallocatable()
                        && !n.is_blighted
                        && !n.is_ascendancy_start
                        && graph.node_belongs_to_ascendancy(n, asc_info)
                })
            })
            .collect();
        selected_nodes.sort_unstable();
        selected_nodes.dedup();
        let points_used = ascendancy_point_cost(graph, &selected_nodes);
        let selected_variants: BTreeMap<u32, u32> = spec
            .tree
            .variants
            .iter()
            .filter(|&(&nid, _)| selected_nodes.contains(&nid))
            .map(|(&k, &v)| (k, v))
            .collect();
        let mut notes = Vec::new();
        if opts.mode == AscendancyMode::Enumerate && asc_cap == 0 {
            notes.push(format!(
                "milestone '{}' allows 0 ascendancy points; skipped ascendancy enumeration",
                milestone.name
            ));
        }
        return Ok(AscendancyStageReport {
            mode: opts.mode,
            ascendancy_id: asc_info.id.clone(),
            ascendancy_name: Some(asc_info.name.clone()),
            points_cap: asc_cap,
            points_used,
            selected_nodes,
            selected_variants,
            candidates_enumerated: 0,
            candidates_evaluated: 0,
            skipped_unverified_nodes: 0,
            duration_ms: started.elapsed().as_millis() as u64,
            notes,
        });
    }

    // Enumerate mode: build required ascendancy backbone first (ignoring non-required existing asc nodes).
    let mut req_only_spec = spec.clone();
    req_only_spec.tree.nodes.retain(|&nid| {
        graph
            .node(nid)
            .is_none_or(|n| !graph.node_belongs_to_ascendancy(n, asc_info))
    });
    let req_backbone = solve_steiner_backbone(
        graph,
        &req_only_spec,
        &milestone_ctx,
        &SteinerOptions {
            blocked_nodes: opts.blocked_nodes.clone(),
            preserve_existing_ascendancy: false,
            strict_ws_pool: opts.strict_ws_pool,
            enforce_budget: true,
            ..Default::default()
        },
    )
    .context("failed to solve required ascendancy seed for Stage 1 enumeration")?;

    let req_asc_set: BTreeSet<u32> = req_backbone.ascendancy_nodes.iter().copied().collect();
    let (allowed_asc_nodes, skipped_unverified) = collect_eligible_ascendancy_nodes(
        graph,
        db,
        asc_info,
        &req_asc_set,
        &opts.blocked_nodes,
        opts.include_unverified_nodes,
    )?;

    let mut user_locked_variants: BTreeMap<u32, u32> = spec
        .tree
        .variants
        .iter()
        .filter(|&(&nid, _)| req_asc_set.contains(&nid))
        .map(|(&k, &v)| (k, v))
        .collect();
    // Preserve explicit variant selections on non-required ascendancy nodes only if not overriding.
    let _ = &mut user_locked_variants;
    let initial_variants = user_locked_variants.clone();

    let mut req_seed_variants = initial_variants.clone();
    for &nid in &req_asc_set {
        if let Some(node) = graph.node(nid)
            && node.is_multiple_choice_variant
            && !req_seed_variants.contains_key(&nid)
            && let Some(eff) = node.variant_effects.iter().min_by_key(|e| e.effect_id)
        {
            req_seed_variants.insert(nid, eff.effect_id);
        }
    }

    let candidates = enumerate_ascendancy_candidates_with_locks(
        graph,
        asc_info,
        &req_asc_set,
        &initial_variants,
        &req_seed_variants,
        &allowed_asc_nodes,
        asc_cap,
        opts.max_candidates.max(1),
    );

    let candidates_enumerated = candidates.len();
    let mut notes = Vec::new();
    if candidates.is_empty() {
        notes.push(
            "no legal fully-parsed ascendancy candidates found; kept existing spec ascendancy"
                .to_string(),
        );
        return Ok(AscendancyStageReport {
            mode: opts.mode,
            ascendancy_id: asc_info.id.clone(),
            ascendancy_name: Some(asc_info.name.clone()),
            points_cap: asc_cap,
            points_used: req_backbone.ascendancy_point_cost,
            selected_nodes: req_backbone.ascendancy_nodes,
            selected_variants: req_seed_variants,
            candidates_enumerated: 0,
            candidates_evaluated: 0,
            skipped_unverified_nodes: skipped_unverified,
            duration_ms: started.elapsed().as_millis() as u64,
            notes,
        });
    }

    // Score candidates on the main-tree backbone (all legal, deterministic tie-break on node IDs).
    let base_backbone_spec = req_backbone.apply_to_spec(&req_only_spec, graph);
    let base_grants = EngineTreeGrants::infer_from_tree_with_strict(
        graph,
        &base_backbone_spec,
        opts.strict_ws_pool,
    );
    let needs_additional_ws_for_items = base_backbone_spec.items.iter().any(|it| {
        matches!(it.slot.as_deref(), Some("Weapon 1 Set 3" | "Weapon 2 Set 3"))
    });
    let floors = guardrail_profile.survivability_for_milestone(&milestone.name)?;
    let has_claimed_mana = greedy::spec_has_claimed_mana_sustain(&base_backbone_spec, guardrail_profile);

    let mut best_cand: Option<(&AscCandidate, ObjectiveMetrics)> = None;
    let mut candidates_evaluated = 0usize;

    // Partition candidates into Tier-A-eligible (same variants as base and no special tree grants)
    // vs Tier-C-required (variant choices or ExtraPoints/AdditionalWeaponSet/AlternateClassStart).
    let mut tier_a_cands: Vec<&AscCandidate> = Vec::new();
    let mut tier_c_cands: Vec<&AscCandidate> = Vec::new();
    for cand in &candidates {
        if needs_additional_ws_for_items
            && !base_grants.additional_weapon_set
            && !cand
                .nodes
                .iter()
                .any(|&nid| graph.node(nid).is_some_and(|n| n.grants_additional_weapon_set))
        {
            continue;
        }
        let needs_tier_c = cand.variants != req_seed_variants
            || cand.nodes.iter().any(|&nid| {
                graph.node(nid).is_some_and(|n| {
                    n.is_multiple_choice_variant
                        || n.granted_passive_points > 0
                        || n.weapon_passive_points_granted > 0
                        || n.grants_additional_weapon_set
                        || !n.alternate_class_starts.is_empty()
                })
            });
        if needs_tier_c {
            tier_c_cands.push(cand);
        } else {
            tier_a_cands.push(cand);
        }
    }

    if !tier_a_cands.is_empty() {
        let boss_base = boss_scoring_spec(&base_backbone_spec);
        let base_xml = buildspec_to_xml(&boss_base, &milestone_ctx)
            .context("failed to render base backbone XML for Stage 1 ascendancy scoring")?;
        sup.load_xml(&base_xml)
            .context("failed to load base backbone into PoB2 for Stage 1 ascendancy scoring")?;

        let primary_ws = boss_base.character.weapon_set.clamp(1, 3);
        let primary_group = primary_skill_group_for_ws(&boss_base, primary_ws);
        let clear_info = greedy::find_clear_primary_group(&boss_base);

        let overrides: Vec<DeltaOverride> = tier_a_cands
            .iter()
            .map(|c| {
                let added: Vec<DeltaNodeAdd> = c
                    .nodes
                    .iter()
                    .copied()
                    .filter(|nid| !req_asc_set.contains(nid))
                    .map(DeltaNodeAdd::global)
                    .collect();
                DeltaOverride {
                    add_nodes: if added.is_empty() { None } else { Some(added) },
                    weapon_set: Some(primary_ws),
                    main_socket_group: Some(primary_group),
                    use_full_dps: Some(true),
                    ..Default::default()
                }
            })
            .collect();

        let results = sup
            .delta(&overrides)
            .context("Stage 1 ascendancy Tier A delta batch failed")?;

        // Evaluate `clear_primary`'s own weapon set / socket group with true `enemyIsBoss = "None"`
        // instead of scaling boss DPS by `clear_ratio` (M13, H18).
        let clear_dps_per_cand: Vec<Option<f64>> = if boss_base.objective.clear_dps_floor > 0.0
            && let Some((clear_group, clear_ws)) = clear_info
        {
            let clear_overrides: Vec<DeltaOverride> = tier_a_cands
                .iter()
                .map(|c| {
                    let added: Vec<DeltaNodeAdd> = c
                        .nodes
                        .iter()
                        .copied()
                        .filter(|nid| !req_asc_set.contains(nid))
                        .map(DeltaNodeAdd::global)
                        .collect();
                    DeltaOverride {
                        add_nodes: if added.is_empty() { None } else { Some(added) },
                        weapon_set: Some(clear_ws),
                        main_socket_group: Some(clear_group),
                        use_full_dps: Some(false),
                        skip_ehp: Some(true),
                        ..Default::default()
                    }
                })
                .collect();
            let restore_needed = !milestone_ctx.enemy_is_boss.eq_ignore_ascii_case("None");
            if restore_needed {
                sup.mutate(crate::pob::MutateOp::SetConfig {
                    name: "enemyIsBoss".to_string(),
                    value: Some(crate::pob::ConfigValue::String("None".to_string())),
                })
                .context("failed to set enemyIsBoss='None' for Stage 1 Tier A clear scoring")?;
            }
            let clear_res = sup.delta(&clear_overrides);
            let restore_res = if restore_needed {
                sup.mutate(crate::pob::MutateOp::SetConfig {
                    name: "enemyIsBoss".to_string(),
                    value: Some(crate::pob::ConfigValue::String(
                        milestone_ctx.enemy_is_boss.clone(),
                    )),
                })
                .map(|_| ())
            } else {
                Ok(())
            };
            let clear_results =
                clear_res.context("Stage 1 ascendancy Tier A clear_primary batch failed")?;
            restore_res
                .context("failed to restore enemyIsBoss after Stage 1 Tier A clear scoring")?;
            let mut vals = Vec::with_capacity(clear_results.len());
            for cr in &clear_results {
                vals.push(Some(greedy::delta_combined_or_minion_dps(keys, cr)?));
            }
            vals
        } else {
            vec![None; tier_a_cands.len()]
        };

        for ((cand, res), clear_est) in tier_a_cands
            .into_iter()
            .zip(results.iter())
            .zip(clear_dps_per_cand)
        {
            candidates_evaluated += 1;
            let metrics = greedy::evaluate_delta_objective(
                &boss_base,
                guardrail_profile,
                floors,
                keys,
                res,
                clear_est,
                has_claimed_mana,
            )?;
            update_best_asc_candidate(&mut best_cand, cand, metrics);
        }
    }

    for cand in tier_c_cands {
        let mut trial = base_backbone_spec.clone();
        apply_ascendancy_candidate_to_spec(graph, asc_info, &mut trial, cand);
        let grants =
            EngineTreeGrants::infer_from_tree_with_strict(graph, &trial, opts.strict_ws_pool);
        if !validate_tree(graph, &trial, &milestone_ctx, &grants).legal {
            continue;
        }
        let boss_trial = boss_scoring_spec(&trial);
        let xml = buildspec_to_xml(&boss_trial, &milestone_ctx)?;
        if sup.load_xml(&xml).is_err() {
            continue;
        }
        candidates_evaluated += 1;
        let primary_ws = boss_trial.character.weapon_set.clamp(1, 3);
        let primary_group = primary_skill_group_for_ws(&boss_trial, primary_ws);
        let eval_out = sup.eval(Some(primary_ws), Some(primary_group))?;
        let clear_none = if boss_trial.objective.clear_dps_floor > 0.0 {
            measure_clear_primary_none_dps(sup, &boss_trial, &milestone_ctx, keys)?
                .map(|(n, _)| n)
        } else {
            None
        };
        let metrics = greedy::evaluate_eval_objective(
            &boss_trial,
            guardrail_profile,
            floors,
            keys,
            &eval_out,
            clear_none,
            has_claimed_mana,
        )?;
        update_best_asc_candidate(&mut best_cand, cand, metrics);
    }

    let (winner, _) = best_cand.ok_or_else(|| {
        anyhow::anyhow!(
            "Stage 1 ascendancy enumeration failed to evaluate any legal candidate for '{}'",
            asc_info.id
        )
    })?;

    // Apply winning ascendancy allocation onto `spec` (preserving main-tree nodes intact).
    apply_ascendancy_candidate_to_spec(graph, asc_info, spec, winner);

    if skipped_unverified > 0 {
        notes.push(format!(
            "excluded {skipped_unverified} ascendancy node(s) with partial/unparsed PoB2 coverage from enumeration"
        ));
    }

    Ok(AscendancyStageReport {
        mode: opts.mode,
        ascendancy_id: asc_info.id.clone(),
        ascendancy_name: Some(asc_info.name.clone()),
        points_cap: asc_cap,
        points_used: winner.points_used,
        selected_nodes: winner.nodes.clone(),
        selected_variants: winner.variants.clone(),
        candidates_enumerated,
        candidates_evaluated,
        skipped_unverified_nodes: skipped_unverified,
        duration_ms: started.elapsed().as_millis() as u64,
        notes,
    })
}

fn ascendancy_point_cost(graph: &PassiveGraph, nodes: &[u32]) -> u32 {
    nodes
        .iter()
        .filter(|&&nid| {
            graph
                .node(nid)
                .is_some_and(|n| !n.is_free && !n.is_multiple_choice_option && !n.is_start_node())
        })
        .count() as u32
}

fn collect_eligible_ascendancy_nodes(
    graph: &PassiveGraph,
    db: &IndexDb,
    asc: &AscendancyTreeInfo,
    required: &BTreeSet<u32>,
    blocked: &BTreeSet<u32>,
    include_unverified: bool,
) -> Result<(BTreeSet<u32>, usize)> {
    let mut allowed = BTreeSet::new();
    let mut skipped_unverified = 0usize;
    allowed.insert(asc.start_node_id);

    for (&nid, node) in graph.nodes() {
        if nid == asc.start_node_id || !graph.node_belongs_to_ascendancy(node, asc) {
            continue;
        }
        if node.is_unallocatable() || node.is_blighted || blocked.contains(&nid) {
            continue;
        }
        if required.contains(&nid) {
            allowed.insert(nid);
            continue;
        }
        if !include_unverified {
            let id_str = nid.to_string();
            let mut cov = db.entity_coverage("passive", &id_str, &asc.id)?;
            if cov.is_empty() {
                cov = db.entity_coverage("passive", &id_str, "")?;
            }
            let (status, _) = summarize_coverage(&cov);
            if !matches!(
                status,
                CoverageOverallStatus::Full | CoverageOverallStatus::NoLines
            ) {
                skipped_unverified += 1;
                continue;
            }
        }
        allowed.insert(nid);
    }

    Ok((allowed, skipped_unverified))
}

fn is_duelist_weapon_mastery(graph: &PassiveGraph, nid: u32) -> bool {
    graph.node(nid).is_some_and(|n| {
        n.ascendancy_id.as_deref() == Some("Duelist1") && n.name.starts_with("Weapon Mastery:")
    })
}

fn max_duelist_weapon_masteries(graph: &PassiveGraph, nodes: &BTreeSet<u32>) -> usize {
    if nodes
        .iter()
        .any(|&nid| graph.node(nid).is_some_and(|n| n.grants_additional_weapon_set))
    {
        3
    } else {
        2
    }
}

#[allow(dead_code)]
fn enumerate_ascendancy_candidates(
    graph: &PassiveGraph,
    asc: &AscendancyTreeInfo,
    required: &BTreeSet<u32>,
    initial_variants: &BTreeMap<u32, u32>,
    allowed: &BTreeSet<u32>,
    asc_cap: u32,
    max_candidates: usize,
) -> Vec<AscCandidate> {
    enumerate_ascendancy_candidates_with_locks(
        graph,
        asc,
        required,
        initial_variants,
        initial_variants,
        allowed,
        asc_cap,
        max_candidates,
    )
}

#[allow(clippy::too_many_arguments)]
fn enumerate_ascendancy_candidates_with_locks(
    graph: &PassiveGraph,
    asc: &AscendancyTreeInfo,
    required: &BTreeSet<u32>,
    locked_variants: &BTreeMap<u32, u32>,
    seed_variants: &BTreeMap<u32, u32>,
    allowed: &BTreeSet<u32>,
    asc_cap: u32,
    max_candidates: usize,
) -> Vec<AscCandidate> {
    // Identify `(parent_node_id, effect_id)` pairs that unlock downstream children via
    // `variant_requirement` (e.g. Duelist1 Lessons in War 635). Non-gating variant effects are
    // collapsed during core notable skeleton enumeration and fanned out round-robin in Phase B (C13).
    let mut gating_variants: BTreeSet<(u32, u32)> = BTreeSet::new();
    for &nid in allowed {
        if let Some(node) = graph.node(nid)
            && let Some(vr) = node.variant_requirement
        {
            gating_variants.insert((vr.parent_node_id, vr.effect_id));
        }
    }

    let core_cap = max_candidates.saturating_mul(4).max(128);
    let mut visited_states: BTreeSet<(Vec<u32>, BTreeMap<u32, u32>)> = BTreeSet::new();
    let mut core_skeletons: Vec<AscCandidate> = Vec::new();

    #[allow(clippy::too_many_arguments)]
    fn dfs_core(
        graph: &PassiveGraph,
        asc: &AscendancyTreeInfo,
        allowed: &BTreeSet<u32>,
        gating_variants: &BTreeSet<(u32, u32)>,
        locked_variants: &BTreeMap<u32, u32>,
        asc_cap: u32,
        core_cap: usize,
        alloc: &BTreeSet<u32>,
        variants: &BTreeMap<u32, u32>,
        visited: &mut BTreeSet<(Vec<u32>, BTreeMap<u32, u32>)>,
        core_skeletons: &mut Vec<AscCandidate>,
    ) {
        if core_skeletons.len() >= core_cap {
            return;
        }
        let sorted_nodes: Vec<u32> = alloc.iter().copied().collect();
        let state_key = (sorted_nodes.clone(), variants.clone());
        if !visited.insert(state_key) {
            return;
        }

        let spent = ascendancy_point_cost(graph, &sorted_nodes);
        let remaining = asc_cap.saturating_sub(spent);

        let expansions = enumerate_next_ascendancy_branches_impl(
            graph,
            asc,
            allowed,
            alloc,
            variants,
            remaining,
            true,
            Some(gating_variants),
            Some(locked_variants),
        );

        if expansions.is_empty() {
            core_skeletons.push(AscCandidate {
                nodes: sorted_nodes,
                variants: variants.clone(),
                points_used: spent,
            });
            return;
        }

        for (added_nodes, added_variants) in expansions {
            if core_skeletons.len() >= core_cap {
                break;
            }
            let mut next_alloc = alloc.clone();
            next_alloc.extend(added_nodes);
            let mut next_variants = variants.clone();
            next_variants.extend(added_variants);
            dfs_core(
                graph,
                asc,
                allowed,
                gating_variants,
                locked_variants,
                asc_cap,
                core_cap,
                &next_alloc,
                &next_variants,
                visited,
                core_skeletons,
            );
        }
    }

    dfs_core(
        graph,
        asc,
        allowed,
        &gating_variants,
        locked_variants,
        asc_cap,
        core_cap,
        required,
        seed_variants,
        &mut visited_states,
        &mut core_skeletons,
    );

    core_skeletons.sort();
    core_skeletons.dedup();
    if core_skeletons.is_empty() {
        return Vec::new();
    }

    // Build per-skeleton Phase B fan-out queues (base complete representative first, then
    // stratified variant / MC-option / free Weapon Mastery alternatives).
    let per_skel_cap = max_candidates.clamp(8, 32);
    let mut queues: Vec<VecDeque<AscCandidate>> = core_skeletons
        .iter()
        .map(|skel| {
            expand_skeleton_phase_b(graph, asc, allowed, locked_variants, skel, per_skel_cap)
        })
        .collect();

    let mut emitted: Vec<AscCandidate> = Vec::new();
    let mut seen: BTreeSet<(Vec<u32>, BTreeMap<u32, u32>)> = BTreeSet::new();

    // Pass B1: guarantee one complete representative for every core notable skeleton first.
    for q in &mut queues {
        if emitted.len() >= max_candidates {
            break;
        }
        while let Some(cand) = q.pop_front() {
            let key = (cand.nodes.clone(), cand.variants.clone());
            if seen.insert(key) {
                emitted.push(cand);
                break;
            }
        }
    }

    // Pass B2: round-robin fan-out across skeletons up to `max_candidates`.
    while emitted.len() < max_candidates {
        let mut progressed = false;
        for q in &mut queues {
            if emitted.len() >= max_candidates {
                break;
            }
            while let Some(cand) = q.pop_front() {
                let key = (cand.nodes.clone(), cand.variants.clone());
                if seen.insert(key) {
                    emitted.push(cand);
                    progressed = true;
                    break;
                }
            }
        }
        if !progressed {
            break;
        }
    }

    emitted.sort();
    emitted.dedup();
    emitted.truncate(max_candidates);
    emitted
}

fn expand_skeleton_phase_b(
    graph: &PassiveGraph,
    asc: &AscendancyTreeInfo,
    allowed: &BTreeSet<u32>,
    locked_variants: &BTreeMap<u32, u32>,
    skel: &AscCandidate,
    per_skel_cap: usize,
) -> VecDeque<AscCandidate> {
    let base_alloc: BTreeSet<u32> = skel.nodes.iter().copied().collect();

    // 1. Identify unfilled `isMultipleChoice` parents and their eligible MC options in `allowed`.
    let mut existing_mc_parents: BTreeSet<u32> = BTreeSet::new();
    for &nid in &base_alloc {
        if let Some(node) = graph.node(nid)
            && let Some(p) = node.multiple_choice_parent
        {
            existing_mc_parents.insert(p);
        }
    }
    let mut mc_option_groups: Vec<Vec<u32>> = Vec::new();
    for &pid in &base_alloc {
        let Some(pnode) = graph.node(pid) else {
            continue;
        };
        if !pnode.is_multiple_choice || existing_mc_parents.contains(&pid) {
            continue;
        }
        let mut opts: Vec<u32> = graph
            .neighbors(pid)
            .iter()
            .copied()
            .filter(|&oid| {
                allowed.contains(&oid)
                    && graph.node(oid).is_some_and(|on| {
                        on.is_multiple_choice_option
                            && on.multiple_choice_parent == Some(pid)
                            && on.variant_requirement.is_none_or(|vr| {
                                base_alloc.contains(&vr.parent_node_id)
                                    && skel.variants.get(&vr.parent_node_id).copied()
                                        == Some(vr.effect_id)
                            })
                            && on
                                .unlock_constraint_nodes
                                .iter()
                                .all(|req| *req == asc.start_node_id || base_alloc.contains(req))
                    })
            })
            .collect();
        opts.sort_unstable();
        opts.dedup();
        if !opts.is_empty() {
            mc_option_groups.push(opts);
        }
    }

    // 2. Identify eligible free Duelist1 `Weapon Mastery:*` leaf options within Rule 5b cap.
    let existing_masteries: usize = base_alloc
        .iter()
        .filter(|&&nid| is_duelist_weapon_mastery(graph, nid))
        .count();
    let cap_masteries = max_duelist_weapon_masteries(graph, &base_alloc);
    let extra_mastery_slots = cap_masteries.saturating_sub(existing_masteries);
    let mut eligible_masteries: Vec<u32> = Vec::new();
    if extra_mastery_slots > 0 {
        for &nid in allowed {
            if base_alloc.contains(&nid) || !is_duelist_weapon_mastery(graph, nid) {
                continue;
            }
            let Some(node) = graph.node(nid) else {
                continue;
            };
            let connected = graph
                .neighbors(nid)
                .iter()
                .any(|nbr| *nbr == asc.start_node_id || base_alloc.contains(nbr));
            let constraints_ok = node
                .unlock_constraint_nodes
                .iter()
                .all(|req| *req == asc.start_node_id || base_alloc.contains(req));
            let variant_ok = node.variant_requirement.is_none_or(|vr| {
                base_alloc.contains(&vr.parent_node_id)
                    && skel.variants.get(&vr.parent_node_id).copied() == Some(vr.effect_id)
            });
            if connected && constraints_ok && variant_ok {
                eligible_masteries.push(nid);
            }
        }
        eligible_masteries.sort_unstable();
    }
    let mastery_k = extra_mastery_slots.min(eligible_masteries.len());
    let mastery_combos = combinations_k(&eligible_masteries, mastery_k, per_skel_cap);
    let default_masteries = mastery_combos.first().cloned().unwrap_or_default();

    // 3. Collect legal effect alternatives for `isMultipleChoiceVariant` nodes in `base_alloc`.
    let mut variant_choices: Vec<(u32, Vec<u32>)> = Vec::new();
    for &nid in &base_alloc {
        if locked_variants.contains_key(&nid) {
            continue;
        }
        let Some(node) = graph.node(nid) else {
            continue;
        };
        if !node.is_multiple_choice_variant {
            continue;
        }
        let mut effects: Vec<u32> = node
            .variant_effects
            .iter()
            .map(|e| e.effect_id)
            .filter(|&eff_id| {
                !base_alloc.iter().any(|&cid| {
                    graph
                        .node(cid)
                        .and_then(|cn| cn.variant_requirement)
                        .is_some_and(|vr| vr.parent_node_id == nid && vr.effect_id != eff_id)
                })
            })
            .collect();
        effects.sort_unstable();
        effects.dedup();
        if effects.len() > 1 {
            variant_choices.push((nid, effects));
        }
    }

    let make_candidate = |mc_picks: &[u32], masteries: &[u32], vmap: BTreeMap<u32, u32>| {
        let mut nodes_set = base_alloc.clone();
        nodes_set.extend(mc_picks.iter().copied());
        nodes_set.extend(masteries.iter().copied());
        let nodes: Vec<u32> = nodes_set.into_iter().collect();
        let points_used = ascendancy_point_cost(graph, &nodes);
        AscCandidate {
            nodes,
            variants: vmap,
            points_used,
        }
    };

    let default_mc: Vec<u32> = mc_option_groups.iter().map(|g| g[0]).collect();
    let mut out = VecDeque::new();
    // Canonical default representative first.
    out.push_back(make_candidate(&default_mc, &default_masteries, skel.variants.clone()));

    // Variant alternatives (preserving default MC + default masteries).
    for (nid, effs) in &variant_choices {
        if out.len() >= per_skel_cap {
            break;
        }
        let cur = skel.variants.get(nid).copied();
        for &eff_id in effs {
            if Some(eff_id) == cur {
                continue;
            }
            let mut vmap = skel.variants.clone();
            vmap.insert(*nid, eff_id);
            out.push_back(make_candidate(&default_mc, &default_masteries, vmap));
            if out.len() >= per_skel_cap {
                break;
            }
        }
    }

    // Alternate MC options.
    for (g_idx, group) in mc_option_groups.iter().enumerate() {
        if out.len() >= per_skel_cap {
            break;
        }
        for &opt_id in group.iter().skip(1) {
            let mut mc = default_mc.clone();
            mc[g_idx] = opt_id;
            out.push_back(make_candidate(&mc, &default_masteries, skel.variants.clone()));
            if out.len() >= per_skel_cap {
                break;
            }
        }
    }

    // Alternate free Weapon Mastery combinations.
    for combo in mastery_combos.iter().skip(1) {
        if out.len() >= per_skel_cap {
            break;
        }
        out.push_back(make_candidate(&default_mc, combo, skel.variants.clone()));
    }

    out
}

fn combinations_k(items: &[u32], k: usize, cap: usize) -> Vec<Vec<u32>> {
    if k == 0 {
        return vec![Vec::new()];
    }
    if items.len() < k {
        return vec![items.to_vec()];
    }
    fn rec(
        items: &[u32],
        start: usize,
        k: usize,
        cap: usize,
        cur: &mut Vec<u32>,
        out: &mut Vec<Vec<u32>>,
    ) {
        if out.len() >= cap {
            return;
        }
        if cur.len() == k {
            out.push(cur.clone());
            return;
        }
        let need = k - cur.len();
        for idx in start..=(items.len() - need) {
            cur.push(items[idx]);
            rec(items, idx + 1, k, cap, cur, out);
            cur.pop();
            if out.len() >= cap {
                break;
            }
        }
    }
    let mut out = Vec::new();
    let mut cur = Vec::with_capacity(k);
    rec(items, 0, k, cap, &mut cur, &mut out);
    out
}

#[allow(dead_code)]
fn enumerate_next_ascendancy_branches(
    graph: &PassiveGraph,
    asc: &AscendancyTreeInfo,
    allowed: &BTreeSet<u32>,
    alloc: &BTreeSet<u32>,
    variants: &BTreeMap<u32, u32>,
    remaining: u32,
) -> Vec<(Vec<u32>, BTreeMap<u32, u32>)> {
    enumerate_next_ascendancy_branches_impl(
        graph,
        asc,
        allowed,
        alloc,
        variants,
        remaining,
        false,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn enumerate_next_ascendancy_branches_impl(
    graph: &PassiveGraph,
    asc: &AscendancyTreeInfo,
    allowed: &BTreeSet<u32>,
    alloc: &BTreeSet<u32>,
    variants: &BTreeMap<u32, u32>,
    remaining: u32,
    core_only: bool,
    gating_variants: Option<&BTreeSet<(u32, u32)>>,
    locked_variants: Option<&BTreeMap<u32, u32>>,
) -> Vec<(Vec<u32>, BTreeMap<u32, u32>)> {
    // Track which `isMultipleChoice` parents already have an allocated option.
    let mut used_mc_parents: BTreeSet<u32> = BTreeSet::new();
    for &nid in alloc {
        if let Some(node) = graph.node(nid)
            && let Some(parent) = node.multiple_choice_parent
        {
            used_mc_parents.insert(parent);
        }
    }
    let used_masteries: usize = alloc
        .iter()
        .filter(|&&nid| is_duelist_weapon_mastery(graph, nid))
        .count();

    // Multi-source BFS from `{asc.start_node_id} ∪ alloc` over `allowed`.
    let mut dist: BTreeMap<u32, u32> = BTreeMap::new();
    let mut parent: BTreeMap<u32, u32> = BTreeMap::new();
    let mut queue: VecDeque<u32> = VecDeque::new();

    dist.insert(asc.start_node_id, 0);
    queue.push_back(asc.start_node_id);
    for &nid in alloc {
        dist.insert(nid, 0);
        queue.push_back(nid);
    }

    while let Some(u) = queue.pop_front() {
        let d = dist[&u];
        for &v in graph.neighbors(u) {
            if dist.contains_key(&v) || !allowed.contains(&v) {
                continue;
            }
            let Some(node) = graph.node(v) else {
                continue;
            };
            if core_only && (node.is_multiple_choice_option || is_duelist_weapon_mastery(graph, v)) {
                continue;
            }
            if let Some(mc_parent) = node.multiple_choice_parent
                && (used_mc_parents.contains(&mc_parent)
                    || (!alloc.contains(&mc_parent) && mc_parent != asc.start_node_id))
            {
                continue;
            }
            if let Some(vr) = node.variant_requirement
                && (!alloc.contains(&vr.parent_node_id)
                    || variants.get(&vr.parent_node_id).copied() != Some(vr.effect_id))
            {
                continue;
            }
            if !node
                .unlock_constraint_nodes
                .iter()
                .all(|req| *req == asc.start_node_id || alloc.contains(req))
            {
                continue;
            }
            let step_cost = if node.is_free || node.is_multiple_choice_option {
                0
            } else {
                1
            };
            if d + step_cost > remaining {
                continue;
            }
            dist.insert(v, d + step_cost);
            parent.insert(v, u);
            // Don't traverse past a notable, multiple-choice option, or Weapon Mastery leaf.
            if !node.is_notable
                && !node.is_multiple_choice_option
                && !is_duelist_weapon_mastery(graph, v)
            {
                queue.push_back(v);
            }
        }
    }

    let mut out: Vec<(Vec<u32>, BTreeMap<u32, u32>)> = Vec::new();
    for (&nid, &cost) in &dist {
        if alloc.contains(&nid) || nid == asc.start_node_id || cost > remaining {
            continue;
        }
        let Some(node) = graph.node(nid) else {
            continue;
        };
        if !node.is_notable && !node.is_multiple_choice_option && !node.is_free {
            continue;
        }
        if core_only && (node.is_multiple_choice_option || is_duelist_weapon_mastery(graph, nid)) {
            continue;
        }

        // Reconstruct path back to existing tree.
        let mut path = Vec::new();
        let mut cur = nid;
        let mut valid = true;
        while cur != asc.start_node_id && !alloc.contains(&cur) {
            path.push(cur);
            if let Some(&p) = parent.get(&cur) {
                cur = p;
            } else {
                valid = false;
                break;
            }
        }
        if !valid || path.is_empty() {
            continue;
        }
        path.sort_unstable();
        if ascendancy_point_cost(graph, &path) > remaining {
            continue;
        }

        // Enforce Rule 5b WeaponMasteryLimit inside branch enumeration (C13).
        let added_masteries = path
            .iter()
            .filter(|&&pid| is_duelist_weapon_mastery(graph, pid))
            .count();
        if added_masteries > 0 {
            let mut combined = alloc.clone();
            combined.extend(path.iter().copied());
            let mastery_cap = max_duelist_weapon_masteries(graph, &combined);
            if used_masteries + added_masteries > mastery_cap {
                continue;
            }
        }

        // Expand variant choices for any `isMultipleChoiceVariant` node in `path`.
        let variant_nodes: Vec<&PassiveNode> = path
            .iter()
            .filter_map(|&pid| graph.node(pid))
            .filter(|n| n.is_multiple_choice_variant && !variants.contains_key(&n.skill_id))
            .collect();

        if variant_nodes.is_empty() {
            out.push((path, BTreeMap::new()));
        } else {
            let mut combos: Vec<BTreeMap<u32, u32>> = vec![BTreeMap::new()];
            for vn in variant_nodes {
                let mut effects: Vec<u32> =
                    vn.variant_effects.iter().map(|e| e.effect_id).collect();
                effects.sort_unstable();
                if core_only {
                    let gating = gating_variants.map(|gv| {
                        effects
                            .iter()
                            .copied()
                            .filter(|eff| gv.contains(&(vn.skill_id, *eff)))
                            .collect::<Vec<u32>>()
                    });
                    if let Some(g) = gating
                        && !g.is_empty()
                    {
                        effects = g;
                    } else if let Some(&locked) =
                        locked_variants.and_then(|lv| lv.get(&vn.skill_id))
                        && effects.contains(&locked)
                    {
                        effects = vec![locked];
                    } else if let Some(&first) = effects.first() {
                        effects = vec![first];
                    }
                }
                let mut next = Vec::new();
                for base_map in &combos {
                    for &eff_id in &effects {
                        let mut m = base_map.clone();
                        m.insert(vn.skill_id, eff_id);
                        next.push(m);
                    }
                }
                combos = next;
            }
            for vmap in combos {
                out.push((path.clone(), vmap));
            }
        }
    }

    out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    out
}

fn apply_ascendancy_candidate_to_spec(
    graph: &PassiveGraph,
    asc: &AscendancyTreeInfo,
    spec: &mut BuildSpec,
    cand: &AscCandidate,
) {
    spec.tree.nodes.retain(|&nid| {
        graph
            .node(nid)
            .is_none_or(|n| !graph.node_belongs_to_ascendancy(n, asc))
    });
    spec.tree.nodes.extend(cand.nodes.iter().copied());
    spec.tree.nodes.sort_unstable();
    spec.tree.nodes.dedup();

    spec.tree.variants.retain(|&nid, _| {
        graph
            .node(nid)
            .is_none_or(|n| !graph.node_belongs_to_ascendancy(n, asc))
    });
    spec.tree.variants.extend(cand.variants.iter().map(|(&k, &v)| (k, v)));
}

fn update_best_asc_candidate<'a>(
    best: &mut Option<(&'a AscCandidate, ObjectiveMetrics)>,
    cand: &'a AscCandidate,
    metrics: ObjectiveMetrics,
) {
    let better = match best {
        None => true,
        Some((prev_cand, prev_m)) => {
            compare_objective_with_tiebreak(&metrics, &cand.nodes, prev_m, &prev_cand.nodes)
                == Ordering::Greater
        }
    };
    if better {
        *best = Some((cand, metrics));
    }
}

fn compare_objective_with_tiebreak(
    a: &ObjectiveMetrics,
    a_nodes: &[u32],
    b: &ObjectiveMetrics,
    b_nodes: &[u32],
) -> Ordering {
    // 1. Feasible beats infeasible.
    a.feasible
        .cmp(&b.feasible)
        // 2. Lower barrier violation wins when infeasible.
        .then_with(|| {
            if !a.feasible && (a.barrier_violation - b.barrier_violation).abs() > OBJ_EPS {
                b.barrier_violation.total_cmp(&a.barrier_violation)
            } else {
                Ordering::Equal
            }
        })
        // 3. Higher Boss FullDPS wins.
        .then_with(|| {
            if (a.boss_full_dps - b.boss_full_dps).abs() > 1e-3 {
                a.boss_full_dps.total_cmp(&b.boss_full_dps)
            } else {
                Ordering::Equal
            }
        })
        // 4. Higher TotalEHP wins.
        .then_with(|| {
            if (a.total_ehp - b.total_ehp).abs() > 1e-3 {
                a.total_ehp.total_cmp(&b.total_ehp)
            } else {
                Ordering::Equal
            }
        })
        // 5. Deterministic tie-break: lexicographically smaller node list wins.
        .then_with(|| b_nodes.cmp(a_nodes))
}

// ---------------------------------------------------------------------------
// Tree Solver Service (`poe2lab solve-tree`)
// ---------------------------------------------------------------------------

/// Runs the tree-solver pipeline (Ascendancy -> Steiner backbone -> Greedy fill -> Attributes
/// -> optional Weapon-Set Split) using an existing [`PobSupervisor`].
#[allow(clippy::too_many_arguments)]
pub fn solve_tree_with_supervisor(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    graph: &PassiveGraph,
    db: &IndexDb,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    guardrails: &GuardrailsFile,
    starter_profiles: &StarterGearProfileFile,
    source: String,
    input_format: InputFormat,
    base_spec: &BuildSpec,
    opts: &SolveTreeOptions,
) -> Result<SolveTreeReport> {
    validate_exploration_noise(opts.exploration_noise)?;
    let total_started = Instant::now();
    let mut timings = PipelineTimingsMs::default();
    if let Some(b) = sup.boot_info() {
        timings.worker_boot_ms = b.boot_ms;
    }

    let lock = paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);
    let worker_hello = sup.boot_info().map(|b| b.hello.clone());

    milestones.verify_against_db(db)?;

    let effective_milestone = resolve_milestone_name(
        opts.milestone.as_deref(),
        base_spec,
        &milestones.default_milestone,
    );
    let milestone_profile = milestones.get(effective_milestone)?;
    let milestone_ctx = milestone_profile.to_milestone_context();

    let effective_profile_name = resolve_profile_name(
        opts.profile.as_deref(),
        base_spec,
        &guardrails.default_profile,
    );
    let guardrail_profile = guardrails.get(effective_profile_name)?;

    let mut working_spec = base_spec.clone();
    merge_extra_required(&mut working_spec, &opts.extra_required);

    // Preflight Tier C load + Pass 1 `engine_unverified` gate BEFORE Stage 1 (§6.6, H20)
    // so unverified builds fail fast without wasting Stage 1 ascendancy evaluations.
    let t_pre = Instant::now();
    let preflight_spec = build_preflight_spec_for_pass1(
        graph,
        &working_spec,
        &milestone_ctx,
        opts.ascendancy_mode,
        &opts.blocked_nodes,
        opts.strict_ws_pool,
    )
    .context("Stage 0 preflight backbone preparation failed")?;
    let preflight_pass1 =
        run_preflight_pass1_check(sup, graph, db, &preflight_spec, &milestone_ctx)?;
    timings.preflight_ms = t_pre.elapsed().as_millis() as u64;

    if !opts.backbone_only && preflight_pass1.engine_unverified && !opts.allow_unverified {
        let grants = EngineTreeGrants::infer_from_tree_with_strict(
            graph,
            &preflight_spec,
            opts.strict_ws_pool,
        );
        let legality = validate_tree(graph, &preflight_spec, &milestone_ctx, &grants);
        timings.total_ms = total_started.elapsed().as_millis() as u64;
        return Ok(SolveTreeReport {
            solved: false,
            engine_unverified: true,
            aborted_reason: Some(format_unverified_abort_reason(&preflight_pass1)),
            input: source,
            input_format,
            profile: effective_profile_name.to_string(),
            milestone: effective_milestone.to_string(),
            seed: opts.seed,
            upstream,
            worker: worker_hello,
            preflight_pass1: Some(preflight_pass1),
            ascendancy: None,
            backbone: None,
            greedy_fill: None,
            attributes: None,
            weapon_set_split: None,
            spec: preflight_spec,
            tree_legality: legality,
            written_spec_path: None,
            timings_ms: timings,
        });
    }

    // Stage 1 — Ascendancy
    let asc_opts = AscendancyStageOptions {
        mode: opts.ascendancy_mode,
        include_unverified_nodes: opts.include_unverified_ascendancy,
        blocked_nodes: opts.blocked_nodes.clone(),
        strict_ws_pool: opts.strict_ws_pool,
        ..Default::default()
    };
    let asc_report = resolve_ascendancy_stage(
        graph,
        db,
        &mut working_spec,
        milestone_profile,
        guardrail_profile,
        keys,
        sup,
        &asc_opts,
    )?;
    timings.ascendancy_ms = asc_report.duration_ms;

    // Stage 2 — KMB Steiner backbone
    let t_steiner = Instant::now();
    let steiner_opts = SteinerOptions {
        blocked_nodes: opts.blocked_nodes.clone(),
        preserve_existing_ascendancy: true,
        strict_ws_pool: opts.strict_ws_pool,
        enforce_budget: true,
        ..Default::default()
    };
    let backbone = solve_steiner_backbone(graph, &working_spec, &milestone_ctx, &steiner_opts)
        .context("Stage 2 KMB Steiner backbone failed")?;
    let mut current_spec = backbone.apply_to_spec(&working_spec, graph);
    timings.steiner_backbone_ms = t_steiner.elapsed().as_millis() as u64;

    let mut greedy_res: Option<GreedyFillResult> = None;
    let mut attr_res: Option<AttributeSolverResult> = None;
    let mut ws_res: Option<WeaponSetSplitReport> = None;

    if !opts.backbone_only {
        // Stage 3 — Greedy path-bundle fill
        let t_greedy = Instant::now();
        let greedy_cfg = GreedyFillConfig {
            seed: opts.seed,
            exploration_noise: opts.exploration_noise,
            max_bundle_cost: opts.max_bundle_cost,
            max_candidates_per_step: opts.max_candidates_per_step,
            max_main_points: opts.max_main_points,
            allow_keystones: opts.allow_keystones,
            fill_remaining_small_nodes: opts.fill_remaining_small_nodes,
            strict_ws_pool: opts.strict_ws_pool,
            benchmark_jewel: opts.benchmark_jewel.clone(),
            blocked_nodes: opts.blocked_nodes.clone(),
        };
        let fill = greedy_fill(
            graph,
            &current_spec,
            milestone_profile,
            guardrail_profile,
            starter_profiles,
            keys,
            sup,
            &greedy_cfg,
        )
        .context("Stage 3 greedy path-bundle fill failed")?;
        current_spec = fill.spec.clone();
        greedy_res = Some(fill);
        timings.greedy_fill_ms = t_greedy.elapsed().as_millis() as u64;

        // Stage 4 — Generic attribute assignment
        if !opts.skip_attributes {
            let t_attr = Instant::now();
            let attr_cfg = AttributeSolverConfig {
                strict_ws_pool: opts.strict_ws_pool,
                ..Default::default()
            };
            let solved_attrs = solve_attributes(
                graph,
                &current_spec,
                milestone_profile,
                guardrail_profile,
                keys,
                sup,
                &attr_cfg,
            )
            .context("Stage 4 attribute assignment failed")?;
            current_spec = solved_attrs.spec.clone();
            attr_res = Some(solved_attrs);
            timings.attributes_ms = t_attr.elapsed().as_millis() as u64;
        }

        // Stage 5 — Optional weapon-set split
        if opts.run_weapon_set_split {
            let t_ws = Instant::now();
            let mut ws_opts = opts.weapon_set_split_options.clone();
            ws_opts.profile = Some(effective_profile_name.to_string());
            ws_opts.milestone = Some(effective_milestone.to_string());
            ws_opts.strict_ws_pool = opts.strict_ws_pool;
            let split = optimize_weapon_set_split(
                paths,
                sup,
                graph,
                keys,
                milestones,
                guardrails,
                &current_spec,
                &ws_opts,
            )
            .context("Stage 5 weapon-set split failed")?;
            let added_generic_attr = split.applied
                && split.moves.iter().any(|m| {
                    m.added_nodes
                        .iter()
                        .any(|&nid| graph.node(nid).is_some_and(|n| n.is_generic_attribute))
                });
            current_spec = split.spec.clone();
            ws_res = Some(split);
            timings.weapon_set_split_ms = t_ws.elapsed().as_millis() as u64;

            // Re-run Stage 4 attribute solver if Stage 5 allocated new generic attribute nodes (M14).
            if added_generic_attr && !opts.skip_attributes {
                let t_attr2 = Instant::now();
                let attr_cfg = AttributeSolverConfig {
                    strict_ws_pool: opts.strict_ws_pool,
                    ..Default::default()
                };
                let solved_attrs = solve_attributes(
                    graph,
                    &current_spec,
                    milestone_profile,
                    guardrail_profile,
                    keys,
                    sup,
                    &attr_cfg,
                )
                .context("post-Stage-5 attribute assignment failed")?;
                current_spec = solved_attrs.spec.clone();
                attr_res = Some(solved_attrs);
                timings.attributes_ms += t_attr2.elapsed().as_millis() as u64;
            }
        }
    }

    // Persist connected allocation order for milestone prefix staging (M15).
    finalize_allocation_order(
        graph,
        &mut current_spec,
        Some(&backbone),
        greedy_res.as_ref(),
        opts.strict_ws_pool,
    );

    // Mandatory final §6.4 legality check + Tier C verification
    let final_grants =
        EngineTreeGrants::infer_from_tree_with_strict(graph, &current_spec, opts.strict_ws_pool);
    let tree_legality = validate_tree(graph, &current_spec, &milestone_ctx, &final_grants);
    if !tree_legality.legal {
        let codes: Vec<&str> = tree_legality
            .violations
            .iter()
            .map(|v| v.code.as_str())
            .collect();
        bail!(
            "solve_tree invariant violated: final tree failed §6.4 legality: {:?}",
            codes
        );
    }
    let final_xml = buildspec_to_xml(&current_spec, &milestone_ctx)
        .context("failed to render final solved tree XML")?;
    sup.load_xml(&final_xml)
        .context("final Tier C verification failed for solved tree")?;

    let written_spec_path = if let Some(ref out_path) = opts.out_spec_path {
        write_buildspec_file(&current_spec, out_path)?;
        Some(out_path.display().to_string())
    } else {
        None
    };

    timings.total_ms = total_started.elapsed().as_millis() as u64;

    Ok(SolveTreeReport {
        solved: true,
        engine_unverified: preflight_pass1.engine_unverified,
        aborted_reason: None,
        input: source,
        input_format,
        profile: effective_profile_name.to_string(),
        milestone: effective_milestone.to_string(),
        seed: opts.seed,
        upstream,
        worker: worker_hello,
        preflight_pass1: Some(preflight_pass1),
        ascendancy: Some(asc_report),
        backbone: Some(backbone),
        greedy_fill: greedy_res,
        attributes: attr_res,
        weapon_set_split: ws_res,
        spec: current_spec,
        tree_legality,
        written_spec_path,
        timings_ms: timings,
    })
}

/// Top-level convenience entry point for `poe2lab solve-tree`: spawns a single persistent
/// [`PobSupervisor`], loads workspace assets, runs tree solving, and shuts down cleanly.
pub fn run_solve_tree(
    paths: &WorkspacePaths,
    input: &str,
    opts: &SolveTreeOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<SolveTreeReport> {
    validate_exploration_noise(opts.exploration_noise)?;
    let (source, input_format, spec) = load_buildspec_input(input, opts.milestone.as_deref())?;
    let graph = PassiveGraph::load_from_workspace(paths)?;
    let db = open_index_db(paths)?;
    let keys = OutputKeyRegistry::load_from_workspace(paths)?;
    let milestones = MilestonesFile::load_from_workspace(paths)?;
    let guardrails = GuardrailsFile::load_from_workspace(paths)?;
    let starter_profiles = StarterGearProfileFile::load_from_workspace(paths)?;

    let mut sup = PobSupervisor::new(paths.clone(), boot_timeout, request_timeout)?;
    let res = solve_tree_with_supervisor(
        paths,
        &mut sup,
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
        source,
        input_format,
        &spec,
        opts,
    );
    let _ = sup.shutdown();
    res
}

// ---------------------------------------------------------------------------
// Full M5 Optimizer Pipeline (`poe2lab optimize`)
// ---------------------------------------------------------------------------

/// Runs the complete Milestone 5 pipeline using an existing [`PobSupervisor`]:
/// Ascendancy -> Steiner backbone -> Greedy fill -> Attribute assignment -> Weapon-set split
/// -> Anoint proposal -> Tier C full audit (starter + target gear) & objective verification.
#[allow(clippy::too_many_arguments)]
pub fn optimize_spec_with_supervisor(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    graph: &PassiveGraph,
    db: &IndexDb,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    guardrails: &GuardrailsFile,
    starter_profiles: &StarterGearProfileFile,
    source: String,
    input_format: InputFormat,
    base_spec: &BuildSpec,
    opts: &OptimizeOptions,
) -> Result<OptimizeReport> {
    validate_exploration_noise(opts.exploration_noise)?;
    let total_started = Instant::now();
    let mut timings = PipelineTimingsMs::default();
    if let Some(b) = sup.boot_info() {
        timings.worker_boot_ms = b.boot_ms;
    }

    let lock = paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);
    let worker_hello = sup.boot_info().map(|b| b.hello.clone());

    milestones.verify_against_db(db)?;

    let effective_milestone = resolve_milestone_name(
        opts.milestone.as_deref(),
        base_spec,
        &milestones.default_milestone,
    );
    let milestone_profile = milestones.get(effective_milestone)?;
    let milestone_ctx = milestone_profile.to_milestone_context();

    let effective_profile_name = resolve_profile_name(
        opts.profile.as_deref(),
        base_spec,
        &guardrails.default_profile,
    );
    let guardrail_profile = guardrails.get(effective_profile_name)?;
    let floors = guardrail_profile.survivability_for_milestone(effective_milestone)?;

    let mut working_spec = base_spec.clone();
    merge_extra_required(&mut working_spec, &opts.extra_required);
    let mut notes: Vec<String> = Vec::new();

    // -----------------------------------------------------------------------
    // Stage 0 — Preflight Tier C load + Pass 1 `engine_unverified` gate BEFORE Stage 1 (H20)
    // -----------------------------------------------------------------------
    let t_pre = Instant::now();
    let preflight_spec = build_preflight_spec_for_pass1(
        graph,
        &working_spec,
        &milestone_ctx,
        opts.ascendancy_mode,
        &opts.blocked_nodes,
        opts.strict_ws_pool,
    )
    .context("Stage 0 preflight backbone preparation failed")?;
    let preflight_pass1 =
        run_preflight_pass1_check(sup, graph, db, &preflight_spec, &milestone_ctx)?;
    timings.preflight_ms = t_pre.elapsed().as_millis() as u64;

    if preflight_pass1.engine_unverified && !opts.allow_unverified {
        let grants = EngineTreeGrants::infer_from_tree_with_strict(
            graph,
            &preflight_spec,
            opts.strict_ws_pool,
        );
        let legality = validate_tree(graph, &preflight_spec, &milestone_ctx, &grants);
        timings.total_ms = total_started.elapsed().as_millis() as u64;
        return Ok(OptimizeReport {
            passed: false,
            audit_passed: false,
            clear_dps_floor_met: false,
            engine_unverified: true,
            aborted_reason: Some(format_unverified_abort_reason(&preflight_pass1)),
            input: source,
            input_format,
            profile: effective_profile_name.to_string(),
            milestone: effective_milestone.to_string(),
            seed: opts.seed,
            upstream,
            worker: worker_hello,
            preflight_pass1: Some(preflight_pass1),
            ascendancy: None,
            backbone: None,
            greedy_fill: None,
            attributes: None,
            weapon_set_split: None,
            anoint: None,
            starter_attribute_reconciled: false,
            final_audit: None,
            objective: None,
            spec: preflight_spec,
            tree_legality: legality,
            written_spec_path: None,
            timings_ms: timings,
            notes,
        });
    }
    if preflight_pass1.engine_unverified && opts.allow_unverified {
        notes.push(
            "proceeding with --allow-unverified despite Pass 1 engine_unverified flag; results are exploratory and will fail final audit"
                .to_string(),
        );
    }

    // -----------------------------------------------------------------------
    // Stage 1 — Ascendancy (§6.10 step 1)
    // -----------------------------------------------------------------------
    let asc_opts = AscendancyStageOptions {
        mode: opts.ascendancy_mode,
        include_unverified_nodes: opts.include_unverified_ascendancy,
        blocked_nodes: opts.blocked_nodes.clone(),
        strict_ws_pool: opts.strict_ws_pool,
        ..Default::default()
    };
    let asc_report = resolve_ascendancy_stage(
        graph,
        db,
        &mut working_spec,
        milestone_profile,
        guardrail_profile,
        keys,
        sup,
        &asc_opts,
    )?;
    timings.ascendancy_ms = asc_report.duration_ms;

    // -----------------------------------------------------------------------
    // Stage 2 — KMB Steiner backbone (§6.10 step 2)
    // -----------------------------------------------------------------------
    let t_steiner = Instant::now();
    let steiner_opts = SteinerOptions {
        blocked_nodes: opts.blocked_nodes.clone(),
        preserve_existing_ascendancy: true,
        strict_ws_pool: opts.strict_ws_pool,
        enforce_budget: true,
        ..Default::default()
    };
    let backbone = solve_steiner_backbone(graph, &working_spec, &milestone_ctx, &steiner_opts)
        .context("Stage 2 KMB Steiner backbone failed")?;
    let backbone_spec = backbone.apply_to_spec(&working_spec, graph);
    timings.steiner_backbone_ms = t_steiner.elapsed().as_millis() as u64;
    if !backbone.omitted_jewel_sockets.is_empty() {
        notes.push(format!(
            "omitted non-required user jewel socket(s) {:?} during Stage 2 backbone due to insufficient passive point budget",
            backbone.omitted_jewel_sockets
        ));
    }

    // -----------------------------------------------------------------------
    // Stage 3 — Greedy path-bundle fill (§6.10 step 3)
    // -----------------------------------------------------------------------
    let t_greedy = Instant::now();
    let greedy_cfg = GreedyFillConfig {
        seed: opts.seed,
        exploration_noise: opts.exploration_noise,
        max_bundle_cost: opts.max_bundle_cost,
        max_candidates_per_step: opts.max_candidates_per_step,
        max_main_points: opts.max_main_points,
        allow_keystones: opts.allow_keystones,
        fill_remaining_small_nodes: opts.fill_remaining_small_nodes,
        strict_ws_pool: opts.strict_ws_pool,
        benchmark_jewel: opts.benchmark_jewel.clone(),
        blocked_nodes: opts.blocked_nodes.clone(),
    };
    let fill = greedy_fill(
        graph,
        &backbone_spec,
        milestone_profile,
        guardrail_profile,
        starter_profiles,
        keys,
        sup,
        &greedy_cfg,
    )
    .context("Stage 3 greedy path-bundle fill failed")?;
    let backbone_metrics = fill.initial_metrics.clone();
    let mut current_spec = fill.spec.clone();
    timings.greedy_fill_ms = t_greedy.elapsed().as_millis() as u64;

    // -----------------------------------------------------------------------
    // Stage 4 — Generic attribute assignment (§6.10 step 4)
    // -----------------------------------------------------------------------
    let t_attr = Instant::now();
    let attr_cfg = AttributeSolverConfig {
        strict_ws_pool: opts.strict_ws_pool,
        ..Default::default()
    };
    let mut attr_res = solve_attributes(
        graph,
        &current_spec,
        milestone_profile,
        guardrail_profile,
        keys,
        sup,
        &attr_cfg,
    )
    .context("Stage 4 attribute assignment failed")?;
    current_spec = attr_res.spec.clone();
    timings.attributes_ms = t_attr.elapsed().as_millis() as u64;

    // -----------------------------------------------------------------------
    // Stage 5 — Weapon-set split (§6.10 step 5)
    // -----------------------------------------------------------------------
    let ws_res = if opts.skip_weapon_set_split {
        notes.push("skipped Stage 5 weapon-set split by request".to_string());
        None
    } else {
        let t_ws = Instant::now();
        let mut ws_opts = opts.weapon_set_split_options.clone();
        ws_opts.profile = Some(effective_profile_name.to_string());
        ws_opts.milestone = Some(effective_milestone.to_string());
        ws_opts.strict_ws_pool = opts.strict_ws_pool;
        let split = optimize_weapon_set_split(
            paths,
            sup,
            graph,
            keys,
            milestones,
            guardrails,
            &current_spec,
            &ws_opts,
        )
        .context("Stage 5 weapon-set split failed")?;
        let added_generic_attr = split.applied
            && split.moves.iter().any(|m| {
                m.added_nodes
                    .iter()
                    .any(|&nid| graph.node(nid).is_some_and(|n| n.is_generic_attribute))
            });
        current_spec = split.spec.clone();
        timings.weapon_set_split_ms = t_ws.elapsed().as_millis() as u64;

        // Re-run Stage 4 attribute solver if Stage 5 added new generic attribute nodes (M14).
        if added_generic_attr {
            let t_attr2 = Instant::now();
            attr_res = solve_attributes(
                graph,
                &current_spec,
                milestone_profile,
                guardrail_profile,
                keys,
                sup,
                &attr_cfg,
            )
            .context("post-Stage-5 attribute assignment failed")?;
            current_spec = attr_res.spec.clone();
            timings.attributes_ms += t_attr2.elapsed().as_millis() as u64;
        }
        Some(split)
    };

    // Persist connected allocation order for milestone prefix staging (M15).
    finalize_allocation_order(
        graph,
        &mut current_spec,
        Some(&backbone),
        Some(&fill),
        opts.strict_ws_pool,
    );

    // -----------------------------------------------------------------------
    // Stage 6 — Anoint proposal (§6.10 step 6)
    // -----------------------------------------------------------------------
    let anoint_res = if opts.skip_anoint {
        notes.push("skipped Stage 6 anoint proposal by request".to_string());
        None
    } else {
        let t_anoint = Instant::now();
        let mut a_opts = opts.anoint_options.clone();
        a_opts.milestone = Some(effective_milestone.to_string());
        let report = propose_anoints(sup, db, keys, milestones, &current_spec, &a_opts)
            .context("Stage 6 anoint proposal failed")?;
        if opts.apply_top_anoint
            && let Some(top) = report.recommendations.first()
            && report
                .top_tier_c_verification
                .as_ref()
                .is_some_and(|v| v.verified)
            && let Some(amulet) = current_spec
                .items
                .iter_mut()
                .find(|it| it.slot.as_deref() == Some("Amulet"))
        {
            amulet.raw = apply_anoint_line_to_item_raw(&amulet.raw, &top.name);
            notes.push(format!(
                "applied Tier-C-verified #1 anoint '{}' ({}) to equipped Amulet",
                top.name, top.node_id
            ));
        }
        timings.anoint_ms = t_anoint.elapsed().as_millis() as u64;
        Some(report)
    };

    // -----------------------------------------------------------------------
    // Stage 7 — Tier C full 6-pass audit (starter + target gear) & objective verification
    // -----------------------------------------------------------------------
    let t_audit = Instant::now();
    let audit_opts = AuditOptions {
        profile: Some(effective_profile_name.to_string()),
        milestone: Some(effective_milestone.to_string()),
        strict_ws_pool: opts.strict_ws_pool,
        skip_starter_gear: false,
    };
    let mut final_audit = audit_spec_with_supervisor(
        paths,
        sup,
        graph,
        db,
        keys,
        milestones,
        guardrails,
        starter_profiles,
        source.clone(),
        input_format,
        &current_spec,
        &audit_opts,
    )
    .context("Stage 7 final Tier C audit failed")?;

    // Starter-gear attribute reconciliation (M14): if target gear passed Pass 4/5/6 and only Pass 3
    // starter gear failed on attribute requirements, run joint target+starter reconciliation so
    // fixing starter gear never introduces target-gear deficits or breaks target passes.
    let mut starter_attribute_reconciled = false;
    if !final_audit.passed
        && attr_res.generic_nodes_count > 0
        && starter_failed_on_attributes_only(&final_audit)
    {
        let starter_gen = generate_starter_build(
            &current_spec,
            milestone_profile,
            guardrail_profile,
            starter_profiles,
            db,
        )?;
        if let Ok(joint) = solve_attributes_joint(
            graph,
            &current_spec,
            &starter_gen.starter_spec,
            milestone_profile,
            guardrail_profile,
            keys,
            sup,
            &attr_cfg,
        ) && joint.accepted
            && let Ok(re_audit) = audit_spec_with_supervisor(
                paths,
                sup,
                graph,
                db,
                keys,
                milestones,
                guardrails,
                starter_profiles,
                source.clone(),
                input_format,
                &joint.spec,
                &audit_opts,
            )
        {
            let target_ok_before = audit_target_passes_ok(&final_audit);
            let target_ok_after = audit_target_passes_ok(&re_audit);
            let prev_errors = count_audit_errors(&final_audit);
            let new_errors = count_audit_errors(&re_audit);
            if re_audit.tree_legality.legal
                && (!target_ok_before || target_ok_after)
                && ((re_audit.passed && !final_audit.passed) || new_errors < prev_errors)
            {
                current_spec = joint.spec;
                final_audit = re_audit;
                starter_attribute_reconciled = true;
                notes.push(
                    "jointly reconciled generic attribute assignments so both starter gear (Pass 3) and target gear satisfy requirements"
                        .to_string(),
                );
            }
        }
    }

    // Measure exact Tier C §6.10 objective metrics on the finalized spec.
    let final_metrics = evaluate_spec_tier_c_objective(
        sup,
        &current_spec,
        &milestone_ctx,
        guardrail_profile,
        floors,
        keys,
    )
    .context("failed to measure final Tier C objective metrics")?;
    timings.final_audit_ms = t_audit.elapsed().as_millis() as u64;

    let tree_legality = final_audit.tree_legality.clone();
    let final_points = tree_legality.budget.total_points_used;
    let backbone_points = backbone.main_point_cost;

    let boss_dps_delta = greedy::finite_delta(
        final_metrics.boss_full_dps,
        backbone_metrics.boss_full_dps,
    );
    let boss_dps_gain_pct = if backbone_metrics.boss_full_dps.abs() > 1e-9
        && boss_dps_delta.is_finite()
    {
        Some((boss_dps_delta / backbone_metrics.boss_full_dps) * 100.0)
    } else {
        None
    };
    let barrier_delta = final_metrics.barrier_violation - backbone_metrics.barrier_violation;
    let clear_dps_floor_met = current_spec.objective.clear_dps_floor <= 0.0
        || final_metrics.clear_primary_dps + 1e-6 >= current_spec.objective.clear_dps_floor;
    let beats_backbone = compare_objective_with_tiebreak(
        &final_metrics,
        &current_spec.tree.nodes,
        &backbone_metrics,
        &backbone_spec.tree.nodes,
    ) == Ordering::Greater;

    let passed_target_audit = final_audit.tree_legality.legal
        && !final_audit.engine_unverified
        && final_audit.pass1_coverage.as_ref().is_some_and(|p| p.passed)
        && final_audit.pass2_config.as_ref().is_some_and(|p| p.passed)
        && final_audit
            .pass4_survivability
            .as_ref()
            .is_some_and(|p| p.passed)
        && final_audit
            .pass5_resources
            .as_ref()
            .is_some_and(|p| p.passed)
        && final_audit
            .pass6_playability
            .as_ref()
            .is_some_and(|p| p.passed);
    let passed_starter_audit = final_audit
        .pass3_starter_gear
        .as_ref()
        .is_some_and(|p| p.passed);
    let audit_passed = final_audit.passed;
    let passed = audit_passed && clear_dps_floor_met;

    let objective = ObjectiveComparison {
        backbone_points,
        final_points,
        backbone_metrics,
        final_metrics,
        boss_dps_delta,
        boss_dps_gain_pct,
        barrier_delta,
        clear_dps_floor_met,
        beats_backbone,
        passed_target_audit,
        passed_starter_audit,
        passed_full_audit: audit_passed,
    };

    let written_spec_path = if let Some(ref out_path) = opts.out_spec_path {
        write_buildspec_file(&current_spec, out_path)?;
        Some(out_path.display().to_string())
    } else {
        None
    };

    timings.total_ms = total_started.elapsed().as_millis() as u64;

    Ok(OptimizeReport {
        passed,
        audit_passed,
        clear_dps_floor_met,
        engine_unverified: final_audit.engine_unverified,
        aborted_reason: None,
        input: source,
        input_format,
        profile: effective_profile_name.to_string(),
        milestone: effective_milestone.to_string(),
        seed: opts.seed,
        upstream,
        worker: worker_hello,
        preflight_pass1: Some(preflight_pass1),
        ascendancy: Some(asc_report),
        backbone: Some(backbone),
        greedy_fill: Some(fill),
        attributes: Some(attr_res),
        weapon_set_split: ws_res,
        anoint: anoint_res,
        starter_attribute_reconciled,
        final_audit: Some(final_audit),
        objective: Some(objective),
        spec: current_spec,
        tree_legality,
        written_spec_path,
        timings_ms: timings,
        notes,
    })
}

/// Top-level convenience entry point for `poe2lab optimize`: spawns one persistent
/// [`PobSupervisor`], loads workspace assets, runs the complete M5 pipeline, and shuts down.
pub fn run_optimize(
    paths: &WorkspacePaths,
    input: &str,
    opts: &OptimizeOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<OptimizeReport> {
    validate_exploration_noise(opts.exploration_noise)?;
    let (source, input_format, spec) = load_buildspec_input(input, opts.milestone.as_deref())?;
    let graph = PassiveGraph::load_from_workspace(paths)?;
    let db = open_index_db(paths)?;
    let keys = OutputKeyRegistry::load_from_workspace(paths)?;
    let milestones = MilestonesFile::load_from_workspace(paths)?;
    let guardrails = GuardrailsFile::load_from_workspace(paths)?;
    let starter_profiles = StarterGearProfileFile::load_from_workspace(paths)?;

    let mut sup = PobSupervisor::new(paths.clone(), boot_timeout, request_timeout)?;
    let res = optimize_spec_with_supervisor(
        paths,
        &mut sup,
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
        source,
        input_format,
        &spec,
        opts,
    );
    let _ = sup.shutdown();
    res
}

// ---------------------------------------------------------------------------
// Support Ranker & Sensitivity Report top-level services (`supports`, `sensitivity`)
// ---------------------------------------------------------------------------

/// Runs the support ranker on an existing [`PobSupervisor`] and wraps the result with upstream
/// pins, input metadata, and wall-clock duration.
#[allow(clippy::too_many_arguments)]
pub fn supports_with_supervisor(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    db: &IndexDb,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    source: String,
    input_format: InputFormat,
    spec: &BuildSpec,
    opts: &SupportRankOptions,
) -> Result<SupportsServiceReport> {
    let started = Instant::now();
    let lock = paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);
    let worker = sup.boot_info().map(|b| b.hello.clone());
    let report = rank_supports(sup, db, keys, milestones, spec, opts)?;
    Ok(SupportsServiceReport {
        input: source,
        input_format,
        upstream,
        worker,
        duration_ms: started.elapsed().as_millis() as u64,
        report,
    })
}

/// Top-level convenience entry point for `poe2lab supports`.
pub fn run_supports_service(
    paths: &WorkspacePaths,
    input: &str,
    opts: &SupportRankOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<SupportsServiceReport> {
    let (source, input_format, spec) = load_buildspec_input(input, opts.milestone.as_deref())?;
    let db = open_index_db(paths)?;
    let keys = OutputKeyRegistry::load_from_workspace(paths)?;
    let milestones = MilestonesFile::load_from_workspace(paths)?;

    let mut sup = PobSupervisor::new(paths.clone(), boot_timeout, request_timeout)?;
    let res = supports_with_supervisor(
        paths,
        &mut sup,
        &db,
        &keys,
        &milestones,
        source,
        input_format,
        &spec,
        opts,
    );
    let _ = sup.shutdown();
    res
}

/// Runs the affix sensitivity report on an existing [`PobSupervisor`] and wraps the result with
/// upstream pins, input metadata, and wall-clock duration.
#[allow(clippy::too_many_arguments)]
pub fn sensitivity_with_supervisor(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    source: String,
    input_format: InputFormat,
    spec: &BuildSpec,
    opts: &SensitivityOptions,
) -> Result<SensitivityServiceReport> {
    let started = Instant::now();
    let lock = paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);
    let worker = sup.boot_info().map(|b| b.hello.clone());
    let report = run_sensitivity_report(sup, keys, milestones, spec, opts)?;
    Ok(SensitivityServiceReport {
        input: source,
        input_format,
        upstream,
        worker,
        duration_ms: started.elapsed().as_millis() as u64,
        report,
    })
}

/// Top-level convenience entry point for `poe2lab sensitivity`.
pub fn run_sensitivity_service(
    paths: &WorkspacePaths,
    input: &str,
    opts: &SensitivityOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<SensitivityServiceReport> {
    let (source, input_format, spec) = load_buildspec_input(input, opts.milestone.as_deref())?;
    let keys = OutputKeyRegistry::load_from_workspace(paths)?;
    let milestones = MilestonesFile::load_from_workspace(paths)?;

    let mut sup = PobSupervisor::new(paths.clone(), boot_timeout, request_timeout)?;
    let res = sensitivity_with_supervisor(
        paths,
        &mut sup,
        &keys,
        &milestones,
        source,
        input_format,
        &spec,
        opts,
    );
    let _ = sup.shutdown();
    res
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn validate_exploration_noise(noise: f64) -> Result<()> {
    if !noise.is_finite() || !(0.0..=0.25).contains(&noise) {
        bail!("invalid exploration_noise {noise}: must be finite and within 0.0..=0.25");
    }
    Ok(())
}

fn build_preflight_spec_for_pass1(
    graph: &PassiveGraph,
    working_spec: &BuildSpec,
    milestone_ctx: &MilestoneContext,
    ascendancy_mode: AscendancyMode,
    blocked_nodes: &BTreeSet<u32>,
    strict_ws_pool: bool,
) -> Result<BuildSpec> {
    let mut pre = working_spec.clone();
    if ascendancy_mode == AscendancyMode::Enumerate
        && !pre.character.ascendancy.trim().is_empty()
        && let Some(asc_info) = graph.ascendancy(&pre.character.ascendancy)
    {
        let req_set: BTreeSet<u32> = pre.tree.required.iter().copied().collect();
        pre.tree.nodes.retain(|&nid| {
            req_set.contains(&nid)
                || graph
                    .node(nid)
                    .is_none_or(|n| !graph.node_belongs_to_ascendancy(n, asc_info))
        });
    }

    let alloc_set: BTreeSet<u32> = pre
        .tree
        .nodes
        .iter()
        .chain(pre.tree.weapon_set_1.iter())
        .chain(pre.tree.weapon_set_2.iter())
        .chain(pre.tree.weapon_set_3.iter())
        .copied()
        .collect();
    let has_all_required = pre.tree.required.iter().all(|id| alloc_set.contains(id));
    let mut result_spec = if has_all_required
        && validate_tree(
            graph,
            &pre,
            milestone_ctx,
            &EngineTreeGrants::infer_from_tree_with_strict(graph, &pre, strict_ws_pool),
        )
        .legal
    {
        pre
    } else {
        let steiner_opts = SteinerOptions {
            blocked_nodes: blocked_nodes.clone(),
            preserve_existing_ascendancy: ascendancy_mode == AscendancyMode::FromSpec,
            strict_ws_pool,
            enforce_budget: true,
            ..Default::default()
        };
        let backbone = solve_steiner_backbone(graph, &pre, milestone_ctx, &steiner_opts)?;
        backbone.apply_to_spec(&pre, graph)
    };

    let result_grants =
        EngineTreeGrants::infer_from_tree_with_strict(graph, &result_spec, strict_ws_pool);
    if ascendancy_mode == AscendancyMode::Enumerate && !result_grants.additional_weapon_set {
        // When `Enumerate` temporarily strips non-required ascendancy nodes (e.g. `Manifold Master`
        // `50042`), defer Weapon Set 3 slot validation to Stage 1 enumeration instead of failing
        // Stage 0 PoB2 XML load.
        result_spec.items.retain(|it| {
            !matches!(it.slot.as_deref(), Some("Weapon 1 Set 3" | "Weapon 2 Set 3"))
        });
        result_spec.tree.weapon_set_3.clear();
    }
    Ok(result_spec)
}

fn run_preflight_pass1_check(
    sup: &mut PobSupervisor,
    graph: &PassiveGraph,
    db: &IndexDb,
    preflight_spec: &BuildSpec,
    milestone_ctx: &MilestoneContext,
) -> Result<Pass1CoverageReport> {
    if let Some(msg) = crate::guardrails::pass1_coverage::check_charm_limit_violation(preflight_spec) {
        let total_passives = preflight_spec.tree.nodes.len()
            + preflight_spec.tree.weapon_set_1.len()
            + preflight_spec.tree.weapon_set_2.len()
            + preflight_spec.tree.weapon_set_3.len();
        let total_items = preflight_spec
            .items
            .iter()
            .filter(|it| {
                it.slot.as_deref().is_some_and(|s| !s.is_empty())
                    || preflight_spec.tree.jewels.values().any(|k| k == &it.key)
            })
            .count();
        let total_gems = preflight_spec
            .skills
            .iter()
            .filter(|g| g.enabled)
            .map(|g| g.gems.iter().filter(|gem| gem.enabled).count())
            .sum();
        let finding = crate::guardrails::AuditFinding::error(
            1,
            "ENGINE_LIMIT_CHARMS_OVER_3",
            msg,
        );
        return Ok(Pass1CoverageReport {
            passed: false,
            engine_unverified: true,
            total_passives,
            total_items,
            total_gems,
            passive_issues: Vec::new(),
            item_issues: Vec::new(),
            gem_issues: Vec::new(),
            core_mechanics: Vec::new(),
            engine_limits_hit: vec![finding.message.clone()],
            findings: vec![finding],
        });
    }

    let preflight_xml = buildspec_to_xml(preflight_spec, milestone_ctx)
        .context("failed to render Stage 0 preflight BuildSpec XML")?;
    let preflight_load = sup
        .load_xml(&preflight_xml)
        .context("Stage 0 preflight failed Tier C load (APPLIED_STATE_MISMATCH)")?;
    run_pass1_coverage(
        preflight_spec,
        &preflight_load.applied_state.coverage,
        graph,
        db,
    )
}

fn finalize_allocation_order(
    graph: &PassiveGraph,
    spec: &mut BuildSpec,
    backbone: Option<&SteinerBackbone>,
    fill: Option<&GreedyFillResult>,
    strict_ws_pool: bool,
) {
    let grants = EngineTreeGrants::infer_from_tree_with_strict(graph, spec, strict_ws_pool);
    let mut main_roots: BTreeSet<u32> = BTreeSet::new();
    if let Some(cls) = graph.class(&spec.character.class) {
        main_roots.insert(cls.start_node_id);
    }
    for &alt in &grants.alternate_class_start_nodes {
        if graph.node(alt).is_some_and(PassiveNode::is_class_start) {
            main_roots.insert(alt);
        }
    }
    let ws_non_zero: BTreeSet<u32> = spec
        .tree
        .weapon_set_1
        .iter()
        .chain(spec.tree.weapon_set_2.iter())
        .chain(spec.tree.weapon_set_3.iter())
        .copied()
        .collect();
    let set0_main_nodes: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&nid| {
            !ws_non_zero.contains(&nid)
                && graph
                    .node(nid)
                    .is_some_and(|n| n.ascendancy_id.is_none() && !n.is_start_node() && !n.is_blighted)
        })
        .collect();

    if set0_main_nodes.is_empty() {
        spec.tree.allocation_order.clear();
        return;
    }

    // Build preference order: backbone BFS -> greedy fill order -> remaining Set 0 BFS.
    let mut preferred: Vec<u32> = Vec::with_capacity(set0_main_nodes.len());
    let mut pref_seen: BTreeSet<u32> = BTreeSet::new();

    let bfs_order_from_roots = |subset: &BTreeSet<u32>| -> Vec<u32> {
        let mut out = Vec::new();
        let mut vis = BTreeSet::new();
        let mut q: VecDeque<u32> = main_roots.iter().copied().collect();
        while let Some(u) = q.pop_front() {
            let mut nbrs = graph.neighbors(u).to_vec();
            nbrs.sort_unstable();
            for v in nbrs {
                if subset.contains(&v) && vis.insert(v) {
                    out.push(v);
                    q.push_back(v);
                }
            }
        }
        out
    };

    if let Some(bb) = backbone {
        let bb_subset: BTreeSet<u32> = bb
            .main_nodes
            .iter()
            .copied()
            .filter(|id| set0_main_nodes.contains(id))
            .collect();
        for id in bfs_order_from_roots(&bb_subset) {
            if pref_seen.insert(id) {
                preferred.push(id);
            }
        }
    }
    if let Some(f) = fill {
        for &id in &f.allocation_order {
            if set0_main_nodes.contains(&id) && pref_seen.insert(id) {
                preferred.push(id);
            }
        }
    }
    for id in bfs_order_from_roots(&set0_main_nodes) {
        if pref_seen.insert(id) {
            preferred.push(id);
        }
    }

    // Emit nodes while guaranteeing every prefix is connected to `main_roots`.
    let mut frontier: BTreeSet<u32> = main_roots;
    let mut remaining = preferred;
    let mut ordered: Vec<u32> = Vec::with_capacity(set0_main_nodes.len());
    while !remaining.is_empty() {
        let mut picked_idx: Option<usize> = None;
        for (idx, &nid) in remaining.iter().enumerate() {
            if graph.neighbors(nid).iter().any(|nbr| frontier.contains(nbr)) {
                picked_idx = Some(idx);
                break;
            }
        }
        let idx = picked_idx.unwrap_or(0);
        let nid = remaining.remove(idx);
        frontier.insert(nid);
        ordered.push(nid);
    }

    spec.tree.allocation_order = ordered;
}

fn audit_target_passes_ok(audit: &AuditReport) -> bool {
    !audit.engine_unverified
        && audit.tree_legality.legal
        && audit.pass1_coverage.as_ref().is_some_and(|p| p.passed)
        && audit.pass2_config.as_ref().is_some_and(|p| p.passed)
        && audit.pass4_survivability.as_ref().is_some_and(|p| p.passed)
        && audit.pass5_resources.as_ref().is_some_and(|p| p.passed)
        && audit.pass6_playability.as_ref().is_some_and(|p| p.passed)
}

fn open_index_db(paths: &WorkspacePaths) -> Result<IndexDb> {
    IndexDb::open_readonly(&default_db_path(paths)).with_context(|| {
        "failed to open data/poe2.db (run `poe2lab ingest` first to build the mechanics index)"
    })
}

fn resolve_milestone_name<'a>(
    override_name: Option<&'a str>,
    spec: &'a BuildSpec,
    default_name: &'a str,
) -> &'a str {
    override_name
        .or_else(|| {
            let m = spec.meta.milestone.trim();
            if m.is_empty() { None } else { Some(m) }
        })
        .unwrap_or(default_name)
}

fn resolve_profile_name<'a>(
    override_name: Option<&'a str>,
    spec: &'a BuildSpec,
    default_name: &'a str,
) -> &'a str {
    override_name
        .or_else(|| {
            let p = spec.meta.profile.trim();
            if p.is_empty() { None } else { Some(p) }
        })
        .unwrap_or(default_name)
}

fn merge_extra_required(spec: &mut BuildSpec, extra_required: &[u32]) {
    if extra_required.is_empty() {
        return;
    }
    let mut merged: BTreeSet<u32> = spec.tree.required.iter().copied().collect();
    merged.extend(extra_required.iter().copied());
    spec.tree.required = merged.into_iter().collect();
}

fn format_unverified_abort_reason(pass1: &Pass1CoverageReport) -> String {
    let reasons: Vec<String> = pass1
        .findings
        .iter()
        .filter(|f| f.severity == FindingSeverity::Error)
        .map(|f| format!("[{}] {}", f.code, f.message))
        .collect();
    if reasons.is_empty() {
        "build is marked engine_unverified by Pass 1 and cannot be ranked/optimized (§6.6); pass --allow-unverified to override for exploratory runs".to_string()
    } else {
        format!(
            "refused to optimize engine_unverified build (§6.6): {} (pass --allow-unverified to override for exploratory runs)",
            reasons.join("; ")
        )
    }
}

fn starter_failed_on_attributes_only(audit: &AuditReport) -> bool {
    if audit.engine_unverified || !audit.tree_legality.legal {
        return false;
    }
    let target_passes_ok = audit.pass1_coverage.as_ref().is_some_and(|p| p.passed)
        && audit.pass2_config.as_ref().is_some_and(|p| p.passed)
        && audit.pass4_survivability.as_ref().is_some_and(|p| p.passed)
        && audit.pass5_resources.as_ref().is_some_and(|p| p.passed)
        && audit.pass6_playability.as_ref().is_some_and(|p| p.passed);
    if !target_passes_ok {
        return false;
    }
    let Some(p3) = audit.pass3_starter_gear.as_ref() else {
        return false;
    };
    if p3.passed {
        return false;
    }
    p3.resources.as_ref().is_some_and(|r| {
        r.findings.iter().any(|f| {
            f.severity == FindingSeverity::Error
                && (f.code == "UNMET_ATTRIBUTE_REQUIREMENT"
                    || f.code == "POB_REQUIREMENT_WARNING")
        })
    })
}

fn count_audit_errors(audit: &AuditReport) -> usize {
    audit
        .findings
        .iter()
        .filter(|f| f.severity == FindingSeverity::Error)
        .count()
}

fn evaluate_spec_tier_c_objective(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    milestone_ctx: &MilestoneContext,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    keys: &OutputKeyRegistry,
) -> Result<ObjectiveMetrics> {
    let boss_spec = boss_scoring_spec(spec);
    let xml = buildspec_to_xml(&boss_spec, milestone_ctx)
        .context("failed to render boss-scoring XML for Tier C objective evaluation")?;
    sup.load_xml(&xml)
        .context("failed to load boss-scoring XML for Tier C objective evaluation")?;

    let primary_ws = boss_spec.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(&boss_spec, primary_ws);
    let eval_out = sup
        .eval(Some(primary_ws), Some(primary_group))
        .context("failed to evaluate boss-scoring view in PoB2")?;

    let clear_none_dps = if spec.objective.clear_dps_floor > 0.0 {
        measure_clear_primary_none_dps(sup, &boss_spec, milestone_ctx, keys)?
            .map(|(none_dps, _)| none_dps)
    } else {
        None
    };

    let has_claimed_mana = greedy::spec_has_claimed_mana_sustain(&boss_spec, profile);
    greedy::evaluate_eval_objective(
        &boss_spec,
        profile,
        floors,
        keys,
        &eval_out,
        clear_none_dps,
        has_claimed_mana,
    )
}
