use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml};
use crate::guardrails::pass5_resources::{SustainResource, spec_has_claimed_resource_sustain};
use crate::guardrails::{
    BenchmarkJewelTemplate, GuardrailProfile, MilestoneProfile, OutputKeyRegistry,
    StarterGearProfileFile, SurvivabilityFloors, primary_skill_group_for_ws,
};
use crate::pob::{
    AttributeChoice, DeltaNodeAdd, DeltaOverride, DeltaResult, EvalOutput, OutputScalar,
    PobSupervisor,
};
use crate::tree::{EngineTreeGrants, PassiveGraph, TreeValidationReport, validate_tree_inferred};

use super::allocation_order::build_leveling_allocation_order;
use super::greedy_fast::{
    BaseRawScalarSnapshot, InertTargetTracker, committed_bundle_invalidates_inert,
    is_strictly_inert_candidate, node_requires_tier_c_flush, order_bundle_nodes_bfs,
    spec_has_potential_radius_jewel, spec_matches_boss_scoring,
};
pub use super::greedy_frontier::enumerate_candidate_bundles;
use super::greedy_frontier::{
    FrontierBfs, build_frontier_context, collect_bundles_from_bfs, enumerate_adjacent_small_bundles,
};
use super::greedy_refine::{prune_barrier_deadweight, refine_tree_lns};
use super::greedy_search::{
    CliffBridgeCtx, build_cliff_bridge_bundles, build_cluster_union_bundles,
    classify_candidate_tier, cmp_f64_with_eps,
};
use super::greedy_support::{
    JewelProbeEnv, fallback_attribute_for_class_name, select_fixed_benchmark_jewel,
    slot_benchmark_jewel,
};
pub(crate) use super::greedy_support::{
    assign_deficit_attributes, default_attribute_for_class, normalize_generic_attributes,
    set_generic_attribute_choice,
};
pub(crate) use super::objective::{ObjectiveFlags, SCORE_EPS, evaluate_outputs_objective_fast};
pub use super::objective::{
    ObjectiveMetrics, ObjectiveOutputs, evaluate_delta_objective, evaluate_eval_objective,
    evaluate_outputs_objective,
};
use super::output_proj::{
    clear_dps_delta_opts, clear_dps_eval_opts, objective_delta_opts, objective_eval_opts,
    validate_objective_keys,
};

pub(crate) fn extract_minion_dps(
    keys: &OutputKeyRegistry,
    minion_outputs: &BTreeMap<String, OutputScalar>,
) -> Result<f64> {
    for key in ["CombinedDPS", "TotalDPS", "TotalDotDPS", "AverageDamage"] {
        keys.verify_numeric_key(key)?;
        if let Some(v) = minion_outputs.get(key).and_then(OutputScalar::as_f64)
            && v.is_finite()
            && v > 1e-9
        {
            return Ok(v);
        }
    }
    Ok(0.0)
}

fn player_or_minion_dps(
    keys: &OutputKeyRegistry,
    player: f64,
    minion_outputs: Option<&BTreeMap<String, OutputScalar>>,
) -> Result<f64> {
    if player > 1e-9 {
        return Ok(player);
    }
    if let Some(m) = minion_outputs {
        let minion = extract_minion_dps(keys, m)?;
        if minion > 1e-9 {
            return Ok(minion);
        }
    }
    Ok(player)
}

pub(crate) fn eval_combined_or_minion_dps(
    keys: &OutputKeyRegistry,
    eval: &EvalOutput,
) -> Result<f64> {
    let player = keys.optional_f64(eval, "CombinedDPS")?.unwrap_or(0.0);
    player_or_minion_dps(keys, player, eval.minion_outputs.as_ref())
}

pub(crate) fn delta_combined_or_minion_dps(
    keys: &OutputKeyRegistry,
    delta: &DeltaResult,
) -> Result<f64> {
    let player = keys
        .optional_delta_f64(delta, "CombinedDPS")?
        .unwrap_or(0.0);
    player_or_minion_dps(keys, player, delta.minion_outputs.as_ref())
}

pub fn boss_scoring_spec(spec: &BuildSpec) -> BuildSpec {
    let mut scoring = spec.clone();
    let has_boss_role = scoring
        .skills
        .iter()
        .any(|g| g.enabled && g.role.eq_ignore_ascii_case("boss"));
    if has_boss_role {
        for g in &mut scoring.skills {
            g.full_dps = g.enabled && g.role.eq_ignore_ascii_case("boss");
        }
    } else if !scoring.skills.iter().any(|g| g.enabled && g.full_dps)
        && let Some(first_enabled) = scoring.skills.iter_mut().find(|g| g.enabled)
    {
        first_enabled.full_dps = true;
    }
    let primary_ws = scoring.character.weapon_set.clamp(1, 3);
    scoring.character.main_socket_group = primary_skill_group_for_ws(&scoring, primary_ws) as u32;
    scoring
}

pub fn find_clear_primary_group(spec: &BuildSpec) -> Option<(usize, u8)> {
    spec.skills
        .iter()
        .enumerate()
        .find(|(_, g)| g.enabled && g.role.eq_ignore_ascii_case("clear_primary"))
        .map(|(idx, g)| {
            let ws = g
                .sets
                .first()
                .copied()
                .unwrap_or(spec.character.weapon_set)
                .clamp(1, 3);
            (idx + 1, ws)
        })
}

pub(crate) fn spec_has_claimed_mana_sustain(spec: &BuildSpec, profile: &GuardrailProfile) -> bool {
    spec_has_claimed_resource_sustain(spec, profile, SustainResource::Mana, None).unwrap_or(false)
}

pub(crate) fn spec_has_claimed_life_sustain(spec: &BuildSpec, profile: &GuardrailProfile) -> bool {
    spec_has_claimed_resource_sustain(spec, profile, SustainResource::Life, None).unwrap_or(false)
}

/// Measures the exact `CombinedDPS` (falling back to `minion_outputs` for minion skills, H18) of
/// `clear_primary` with `enemyIsBoss = "None"` (§6.10) on the currently loaded worker state via
/// non-mutating Tier A `DeltaOverride.enemy_is_boss`.
pub fn measure_clear_primary_none_dps(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    milestone: &MilestoneContext,
    keys: &OutputKeyRegistry,
) -> Result<Option<(f64, f64)>> {
    measure_clear_primary_none_dps_opt(sup, spec, milestone, keys, true, None)
}

pub(crate) fn measure_clear_primary_none_dps_opt(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    milestone: &MilestoneContext,
    keys: &OutputKeyRegistry,
    need_boss_dps: bool,
    primary_eval_hint: Option<&EvalOutput>,
) -> Result<Option<(f64, f64)>> {
    let Some((clear_group, clear_ws)) = find_clear_primary_group(spec) else {
        return Ok(None);
    };
    let hint_matches = primary_eval_hint
        .filter(|ev| ev.weapon_set == clear_ws && ev.main_socket_group == clear_group);
    let include_minion = hint_matches.is_none_or(|ev| ev.minion_outputs.is_some());

    if milestone.enemy_is_boss.eq_ignore_ascii_case("None") {
        let dps = if let Some(ev) = hint_matches {
            eval_combined_or_minion_dps(keys, ev)?
        } else {
            let ev = sup
                .eval_with_options(
                    Some(clear_ws),
                    Some(clear_group),
                    &clear_dps_eval_opts(include_minion),
                )
                .context("failed to evaluate clear_primary with enemyIsBoss='None'")?;
            eval_combined_or_minion_dps(keys, &ev)?
        };
        return Ok(Some((dps, dps)));
    }

    let make_ov = |enemy_is_boss: Option<String>| DeltaOverride {
        weapon_set: Some(clear_ws),
        main_socket_group: Some(clear_group),
        use_full_dps: Some(false),
        skip_ehp: Some(true),
        enemy_is_boss,
        ..Default::default()
    };
    let delta_opts = clear_dps_delta_opts(include_minion);

    if !need_boss_dps {
        let results = sup
            .delta_with_options(&[make_ov(Some("None".to_string()))], &delta_opts)
            .context("failed to evaluate clear_primary with enemyIsBoss='None'")?;
        let none_dps = delta_combined_or_minion_dps(keys, &results[0])?;
        return Ok(Some((none_dps, none_dps)));
    }

    if let Some(ev) = hint_matches {
        let boss_dps = eval_combined_or_minion_dps(keys, ev)?;
        let results = sup
            .delta_with_options(&[make_ov(Some("None".to_string()))], &delta_opts)
            .context("failed to evaluate clear_primary with enemyIsBoss='None'")?;
        let none_dps = delta_combined_or_minion_dps(keys, &results[0])?;
        return Ok(Some((none_dps, boss_dps)));
    }

    let results = sup
        .delta_with_options(
            &[make_ov(None), make_ov(Some("None".to_string()))],
            &delta_opts,
        )
        .context("failed to evaluate clear_primary boss and none DPS")?;
    let boss_dps = delta_combined_or_minion_dps(keys, &results[0])?;
    let none_dps = delta_combined_or_minion_dps(keys, &results[1])?;
    Ok(Some((none_dps, boss_dps)))
}

pub(crate) fn finite_delta(cand: f64, base: f64) -> f64 {
    if cand.is_nan() || base.is_nan() || (cand.is_infinite() && base.is_infinite()) {
        0.0
    } else if cand.is_infinite() {
        1e12
    } else if base.is_infinite() {
        -1e12
    } else {
        cand - base
    }
}

/// Kind of terminal passive targeted by a greedy fill path bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateTargetKind {
    Notable,
    Keystone,
    JewelSocket,
    SmallPassive,
}

/// A candidate path bundle from the current Weapon Set 0 tree to a target notable, keystone,
/// jewel socket, or leftover small passive (§6.10 step 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathBundle {
    pub target_node_id: u32,
    pub target_name: String,
    pub target_kind: CandidateTargetKind,
    /// Newly added passive node IDs (sorted ascending, including `target_node_id`).
    pub nodes: Vec<u32>,
    /// Unallocated generic attribute travel nodes (`isGenericAttribute`) included in `nodes`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generic_attribute_nodes: Vec<u32>,
    /// Passive point cost of adding this bundle (excludes `isFree` and start nodes).
    pub point_cost: u32,
    /// When this bundle targets or traverses an empty jewel socket, records that socket's node ID
    /// so Tier A scoring jointly slots the fixed benchmark rare jewel from `starter_gear.toml`.
    pub benchmark_socket_id: Option<u32>,
}

/// Engine-evaluated candidate path bundle with per-point scores.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoredBundle {
    pub bundle: PathBundle,
    pub metrics: ObjectiveMetrics,
    pub priority_tier: u8,
    pub barrier_reduction_per_point: f64,
    pub dps_gain_per_point: f64,
    pub ehp_gain_per_point: f64,
    pub joint_benchmark_jewel: Option<String>,
    /// Generic attribute choices applied when evaluating and committing this bundle (H19).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub chosen_attributes: BTreeMap<u32, AttributeChoice>,
}

/// Configuration for [`greedy_fill`].
#[derive(Debug, Clone, PartialEq)]
pub struct GreedyFillConfig {
    /// Deterministic RNG seed (used when `exploration_noise > 0.0`, recorded on output).
    pub seed: u64,
    /// Optional relative perturbation in `[0.0, 0.25]` drawn from `StdRng::seed_from_u64(seed)`
    /// for multi-start exploration; `0.0` (default) is pure deterministic greedy with strict
    /// node-ID tie-breaking.
    pub exploration_noise: f64,
    /// Maximum hop-cost per path bundle (automatically expands up to remaining budget if 0
    /// notables/keystones/sockets lie within `max_bundle_cost`).
    pub max_bundle_cost: u32,
    /// Optional cap on candidates scored per iteration (ordered deterministically by distance,
    /// jewel sockets prioritized, then node ID). `None` scores every candidate within radius.
    pub max_candidates_per_step: Option<usize>,
    /// Optional cap on Weapon Set 0 main-tree passive points (clamped to the milestone's legal
    /// cap). Useful for equal-point benchmarks and staged prefix fills.
    pub max_main_points: Option<u32>,
    /// Include reachable Keystones as candidate targets (default `true`).
    pub allow_keystones: bool,
    /// When no notable/keystone/socket fits in remaining points, spend leftover points on the
    /// best adjacent 1-hop small passives (default `true`).
    pub fill_remaining_small_nodes: bool,
    /// Enforce §6.4 Rule 3 `strict_ws_pool` when computing Set-0 budget (default `false`, aligned with F4).
    pub strict_ws_pool: bool,
    /// Optional explicit benchmark rare jewel base/key from `profiles/starter_gear.toml`
    /// (`"ruby"`, `"emerald"`, `"sapphire"`). When `None`, probes all benchmark jewels once in
    /// PoB2 and locks the highest-gain benchmark jewel for the run.
    pub benchmark_jewel: Option<String>,
    /// Additional non-traversable passive node IDs.
    pub blocked_nodes: BTreeSet<u32>,
}

impl Default for GreedyFillConfig {
    fn default() -> Self {
        Self {
            seed: 0,
            exploration_noise: 0.0,
            max_bundle_cost: 10,
            max_candidates_per_step: None,
            max_main_points: None,
            allow_keystones: true,
            fill_remaining_small_nodes: true,
            strict_ws_pool: false,
            benchmark_jewel: None,
            blocked_nodes: BTreeSet::new(),
        }
    }
}

/// Trace entry for one committed greedy fill step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GreedyStepRecord {
    pub step: usize,
    pub target_node_id: u32,
    pub target_name: String,
    pub target_kind: CandidateTargetKind,
    pub added_nodes: Vec<u32>,
    pub point_cost: u32,
    pub benchmark_socket_id: Option<u32>,
    pub priority_tier: u8,
    pub barrier_reduction_per_point: f64,
    pub dps_gain_per_point: f64,
    pub ehp_gain_per_point: f64,
    pub cumulative_main_points: u32,
    pub metrics: ObjectiveMetrics,
}

/// Result of Step 3 greedy path-bundle fill (§6.10 step 3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GreedyFillResult {
    /// Final optimized, 100% legal, Tier-C-verified `BuildSpec`.
    pub spec: BuildSpec,
    pub seed: u64,
    pub benchmark_jewel_used: String,
    pub benchmark_jewel_sockets: Vec<u32>,
    pub initial_points_used: u32,
    pub final_points_used: u32,
    pub point_budget_cap: u32,
    pub initial_metrics: ObjectiveMetrics,
    pub final_metrics: ObjectiveMetrics,
    pub steps: Vec<GreedyStepRecord>,
    pub allocation_order: Vec<u32>,
    pub tier_a_evaluations: usize,
    pub tier_c_verifications: usize,
    pub tree_validation: TreeValidationReport,
}

fn bundle_add_nodes_and_attrs(
    bundle: &PathBundle,
    base_metrics: &ObjectiveMetrics,
    fallback: AttributeChoice,
) -> (Vec<DeltaNodeAdd>, BTreeMap<u32, AttributeChoice>) {
    let chosen_attrs = assign_deficit_attributes(
        &bundle.generic_attribute_nodes,
        base_metrics.str_deficit,
        base_metrics.dex_deficit,
        base_metrics.int_deficit,
        fallback,
    );
    let add_nodes = bundle
        .nodes
        .iter()
        .copied()
        .map(|nid| match chosen_attrs.get(&nid) {
            Some(&choice) => DeltaNodeAdd::with_attribute(nid, 0, choice.as_str()),
            None => DeltaNodeAdd::global(nid),
        })
        .collect();
    (add_nodes, chosen_attrs)
}

/// Scores a slice of candidate [`PathBundle`]s against the currently loaded boss-scoring build
/// state in `sup` using batched Tier A `delta` calls.
///
/// Whenever a bundle has `benchmark_socket_id = Some(socket_id)`, the Tier A override jointly
/// passes `add_nodes` AND `rep_slot_name = "Jewel <socket_id>"` / `rep_item_raw = benchmark.raw`
/// so empty jewel sockets (including Jewel-behind-Notable sockets) receive full credit (§6.10).
#[allow(clippy::too_many_arguments)]
pub fn score_candidate_bundles(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    keys: &OutputKeyRegistry,
    base_metrics: &ObjectiveMetrics,
    bundles: &[PathBundle],
    benchmark_jewel: Option<&BenchmarkJewelTemplate>,
    clear_scaling_ratio: Option<f64>,
    need_clear_delta: bool,
) -> Result<(Vec<ScoredBundle>, usize)> {
    score_candidate_bundles_with_context(
        sup,
        spec,
        profile,
        floors,
        keys,
        base_metrics,
        bundles,
        benchmark_jewel,
        clear_scaling_ratio,
        need_clear_delta,
        None,
        None,
    )
}

struct BundleScoreRequest<'a> {
    spec: &'a BuildSpec,
    profile: &'a GuardrailProfile,
    floors: &'a SurvivabilityFloors,
    keys: &'a OutputKeyRegistry,
    base_metrics: &'a ObjectiveMetrics,
    benchmark_jewel: Option<&'a BenchmarkJewelTemplate>,
    clear_scaling_ratio: Option<f64>,
    need_clear_delta: bool,
    graph: Option<&'a PassiveGraph>,
    milestone_ctx: Option<&'a MilestoneContext>,
    pending_adds: &'a [DeltaNodeAdd],
    include_minion: bool,
    has_claimed_mana: bool,
    has_claimed_life: bool,
    base_raw: Option<&'a BaseRawScalarSnapshot>,
}

struct GreedyScoringContext<'a> {
    req: BundleScoreRequest<'a>,
    max_candidates_per_step: Option<usize>,
    exploration_noise: f64,
}

struct GreedySearchState<'a> {
    rng: &'a mut StdRng,
    zero_score_targets: &'a mut BTreeSet<u32>,
    inert_tracker: &'a mut InertTargetTracker,
    tried_targets: &'a mut BTreeSet<u32>,
    tier_a_evaluations: &'a mut usize,
    collect_lookahead: bool,
    collected_scored: Vec<ScoredBundle>,
    collected_raws: Vec<BaseRawScalarSnapshot>,
}

#[derive(Clone, Copy)]
pub(crate) struct GreedyFillEnv<'a> {
    pub(crate) graph: &'a PassiveGraph,
    pub(crate) boss_ctx: &'a BossViewContext<'a>,
    pub(crate) config: &'a GreedyFillConfig,
    pub(crate) initial_user_jewels: &'a BTreeSet<u32>,
}

pub(crate) struct GreedyLoopState {
    pub(crate) spec: BuildSpec,
    pub(crate) engine_grants: EngineTreeGrants,
    pub(crate) validation: TreeValidationReport,
    pub(crate) base_metrics: ObjectiveMetrics,
    pub(crate) base_raw: BaseRawScalarSnapshot,
    pub(crate) include_minion: bool,
    pub(crate) benchmark_jewel_sockets: Vec<u32>,
    pub(crate) steps: Vec<GreedyStepRecord>,
    pub(crate) allocation_order: Vec<u32>,
    pub(crate) tier_a_evaluations: usize,
    pub(crate) tier_c_verifications: usize,
    pub(crate) zero_score_targets: BTreeSet<u32>,
    pub(crate) inert_tracker: InertTargetTracker,
    pub(crate) pending_adds: Vec<DeltaNodeAdd>,
}

/// Context-aware Tier A candidate scorer that passes deficit-targeted attributes on generic
/// attribute travel nodes (H19) and evaluates `clear_primary` with true `enemyIsBoss = "None"`
/// (M13, H18) when `milestone_ctx` is provided.
#[allow(clippy::too_many_arguments)]
pub(crate) fn score_candidate_bundles_with_context(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    keys: &OutputKeyRegistry,
    base_metrics: &ObjectiveMetrics,
    bundles: &[PathBundle],
    benchmark_jewel: Option<&BenchmarkJewelTemplate>,
    clear_scaling_ratio: Option<f64>,
    need_clear_delta: bool,
    graph: Option<&PassiveGraph>,
    milestone_ctx: Option<&MilestoneContext>,
) -> Result<(Vec<ScoredBundle>, usize)> {
    validate_objective_keys(keys)?;
    let has_claimed_mana = spec_has_claimed_mana_sustain(spec, profile);
    let has_claimed_life = spec_has_claimed_life_sustain(spec, profile);
    let req = BundleScoreRequest {
        spec,
        profile,
        floors,
        keys,
        base_metrics,
        benchmark_jewel,
        clear_scaling_ratio,
        need_clear_delta,
        graph,
        milestone_ctx,
        pending_adds: &[],
        include_minion: true,
        has_claimed_mana,
        has_claimed_life,
        base_raw: None,
    };
    let (scored, _, evals) = score_candidate_bundles_internal(sup, &req, bundles, None)?;
    Ok((scored, evals))
}

fn score_candidate_bundles_internal(
    sup: &mut PobSupervisor,
    req: &BundleScoreRequest<'_>,
    bundles: &[PathBundle],
    mut inert_tracker: Option<&mut InertTargetTracker>,
) -> Result<(Vec<ScoredBundle>, Vec<BaseRawScalarSnapshot>, usize)> {
    if bundles.is_empty() {
        return Ok((Vec::new(), Vec::new(), 0));
    }

    let primary_ws = req.spec.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(req.spec, primary_ws);
    let clear_info = find_clear_primary_group(req.spec);
    let fallback_attr = fallback_attribute_for_class_name(req.graph, &req.spec.character.class);

    let mut overrides: Vec<DeltaOverride> = Vec::with_capacity(bundles.len());
    let mut clear_overrides: Vec<DeltaOverride> = Vec::new();
    let mut clear_bundle_map: Vec<Option<usize>> = Vec::with_capacity(bundles.len());
    let mut chosen_attrs_per_bundle: Vec<BTreeMap<u32, AttributeChoice>> =
        Vec::with_capacity(bundles.len());

    let use_true_none_clear = req
        .milestone_ctx
        .is_some_and(|ctx| !ctx.enemy_is_boss.eq_ignore_ascii_case("None"));

    for bundle in bundles {
        let (bundle_adds, chosen_attrs) =
            bundle_add_nodes_and_attrs(bundle, req.base_metrics, fallback_attr);
        chosen_attrs_per_bundle.push(chosen_attrs);

        let add_nodes = if req.pending_adds.is_empty() {
            bundle_adds
        } else {
            let mut merged = Vec::with_capacity(req.pending_adds.len() + bundle_adds.len());
            merged.extend_from_slice(req.pending_adds);
            merged.extend(bundle_adds);
            merged
        };

        let (rep_slot_name, rep_item_raw) = match (bundle.benchmark_socket_id, req.benchmark_jewel)
        {
            (Some(socket_id), Some(jewel)) => (
                Some(format!("Jewel {socket_id}")),
                Some(jewel.raw.trim().to_string()),
            ),
            _ => (None, None),
        };

        let should_eval_clear = clear_info.is_some()
            && req.spec.objective.clear_dps_floor > 0.0
            && (req.need_clear_delta || bundle.target_kind == CandidateTargetKind::Keystone);

        if should_eval_clear && let Some((clear_group, clear_ws)) = clear_info {
            let c_idx = clear_overrides.len();
            clear_overrides.push(DeltaOverride {
                add_nodes: Some(add_nodes.clone()),
                rep_slot_name: rep_slot_name.clone(),
                rep_item_raw: rep_item_raw.clone(),
                weapon_set: Some(clear_ws),
                main_socket_group: Some(clear_group),
                use_full_dps: Some(false),
                skip_ehp: Some(true),
                enemy_is_boss: if use_true_none_clear {
                    Some("None".to_string())
                } else {
                    None
                },
                ..Default::default()
            });
            clear_bundle_map.push(Some(c_idx));
        } else {
            clear_bundle_map.push(None);
        }

        overrides.push(DeltaOverride {
            add_nodes: Some(add_nodes),
            rep_slot_name,
            rep_item_raw,
            weapon_set: Some(primary_ws),
            main_socket_group: Some(primary_group),
            use_full_dps: Some(true),
            ..Default::default()
        });
    }

    let main_len = overrides.len();
    overrides.extend(clear_overrides);
    let total_evals = overrides.len();

    let delta_opts = objective_delta_opts(req.include_minion, false);
    let all_results = sup
        .delta_with_options(&overrides, &delta_opts)
        .context("Tier A delta batch failed during greedy candidate scoring")?;
    if all_results.len() != total_evals {
        bail!(
            "PoB2 worker returned {} delta results for {} overrides",
            all_results.len(),
            total_evals
        );
    }
    let (main_results, clear_results) = all_results.split_at(main_len);

    let mut scored: Vec<ScoredBundle> = Vec::with_capacity(bundles.len());
    let mut raw_snaps: Vec<BaseRawScalarSnapshot> = Vec::with_capacity(bundles.len());
    for (idx, ((bundle, clear_idx_opt), chosen_attrs)) in bundles
        .iter()
        .zip(clear_bundle_map.iter())
        .zip(chosen_attrs_per_bundle)
        .enumerate()
    {
        let main_res = &main_results[idx];
        let clear_dps_none = if let Some(c_idx) = *clear_idx_opt {
            let raw_clear = delta_combined_or_minion_dps(req.keys, &clear_results[c_idx])?;
            if use_true_none_clear || req.milestone_ctx.is_some() {
                Some(raw_clear)
            } else {
                Some(raw_clear * req.clear_scaling_ratio.unwrap_or(1.0))
            }
        } else if req.spec.objective.clear_dps_floor > 0.0 {
            Some(req.base_metrics.clear_primary_dps)
        } else {
            None
        };

        let metrics = evaluate_outputs_objective_fast(
            req.spec,
            req.profile,
            req.floors,
            req.keys,
            ObjectiveOutputs {
                outputs: &main_res.outputs,
                non_finite: &main_res.non_finite_outputs,
                minion_outputs: main_res.minion_outputs.as_ref(),
            },
            ObjectiveFlags {
                clear_primary_dps_none: clear_dps_none,
                has_claimed_mana_sustain: req.has_claimed_mana,
                has_claimed_life_sustain: req.has_claimed_life,
                keys_validated: true,
            },
        )?;

        let cost = bundle.point_cost.max(1) as f64;
        let barrier_reduction_per_point =
            (req.base_metrics.barrier_violation - metrics.barrier_violation) / cost;
        let dps_gain_per_point =
            finite_delta(metrics.boss_full_dps, req.base_metrics.boss_full_dps) / cost;
        let ehp_gain_per_point = finite_delta(metrics.total_ehp, req.base_metrics.total_ehp) / cost;

        let priority_tier = classify_candidate_tier(
            req.base_metrics,
            &metrics,
            barrier_reduction_per_point,
            dps_gain_per_point,
            ehp_gain_per_point,
        );

        if let Some(tracker) = inert_tracker.as_deref_mut() {
            if priority_tier == 0
                && is_strictly_inert_candidate(req.base_metrics, &metrics, req.base_raw, main_res)
            {
                tracker.mark_inert(bundle.target_node_id, bundle.point_cost);
            } else {
                tracker.mark_active(bundle.target_node_id);
            }
        }

        let joint_benchmark_jewel = match (bundle.benchmark_socket_id, req.benchmark_jewel) {
            (Some(_), Some(j)) => Some(j.base_name.clone()),
            _ => None,
        };

        raw_snaps.push(BaseRawScalarSnapshot::from_maps(&main_res.outputs));
        scored.push(ScoredBundle {
            bundle: bundle.clone(),
            metrics,
            priority_tier,
            barrier_reduction_per_point,
            dps_gain_per_point,
            ehp_gain_per_point,
            joint_benchmark_jewel,
            chosen_attributes: chosen_attrs,
        });
    }

    Ok((scored, raw_snaps, total_evals))
}

/// Runs Step 3 greedy path-bundle fill (§6.10 step 3) from a legal starting `BuildSpec` (typically
/// the Step 2 Steiner backbone).
///
/// - Enumerates candidate path bundles targeting notables, keystones, and jewel sockets within the
///   remaining Weapon Set 0 passive point budget.
/// - Jointly evaluates empty jewel sockets with a fixed benchmark rare jewel from
///   `profiles/starter_gear.toml` via Tier A `repSlotName`/`repItem` so Jewel-behind-Notable
///   sockets do not score zero.
/// - Maximizes feasibility first via guardrail barrier, then Boss `FullDPS` gain per point subject
///   to `clear_primary` meeting `objective.clear_dps_floor` with `enemyIsBoss = "None"`.
/// - Deterministic tie-breaking on node ID; re-verifies final incumbent via Tier C `load_xml` and
///   §6.4 `validate_tree`.
#[allow(clippy::too_many_arguments)]
pub fn greedy_fill(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    milestone: &MilestoneProfile,
    guardrail_profile: &GuardrailProfile,
    starter_profiles: &StarterGearProfileFile,
    keys: &OutputKeyRegistry,
    sup: &mut PobSupervisor,
    config: &GreedyFillConfig,
) -> Result<GreedyFillResult> {
    if !config.exploration_noise.is_finite() || !(0.0..=0.25).contains(&config.exploration_noise) {
        bail!(
            "invalid exploration_noise {}: must be a finite value in 0.0..=0.25",
            config.exploration_noise
        );
    }
    validate_objective_keys(keys)?;
    let milestone_ctx = milestone.to_milestone_context();
    let floors = guardrail_profile.survivability_for_milestone(&milestone.name)?;

    let mut current_spec = spec.clone();
    normalize_generic_attributes(graph, &mut current_spec);

    let (engine_grants, initial_validation) =
        validate_tree_inferred(graph, &current_spec, &milestone_ctx, config.strict_ws_pool);
    if !initial_validation.legal {
        let msgs: Vec<String> = initial_validation
            .violations
            .iter()
            .map(|v| format!("[Rule {} {}] {}", v.rule, v.code.as_str(), v.message))
            .collect();
        bail!(
            "greedy_fill precondition failed: starting tree is illegal: {}",
            msgs.join("; ")
        );
    }

    let initial_points_used = initial_validation.budget.main_set0_used;
    let initial_budget_cap = compute_set0_budget_cap(&initial_validation, config.max_main_points);
    let initial_user_jewels: BTreeSet<u32> = current_spec.tree.jewels.keys().copied().collect();
    let initial_nodes: BTreeSet<u32> = current_spec.tree.nodes.iter().copied().collect();

    let mut tier_a_evaluations = 0usize;
    let mut tier_c_verifications = 0usize;
    let has_claimed_mana = spec_has_claimed_mana_sustain(&current_spec, guardrail_profile);
    let has_claimed_life = spec_has_claimed_life_sustain(&current_spec, guardrail_profile);

    let boss_view_ctx = BossViewContext {
        milestone_ctx: &milestone_ctx,
        profile: guardrail_profile,
        floors,
        keys,
        has_claimed_mana,
        has_claimed_life,
    };
    let (base_metrics, base_raw, include_minion) = load_and_eval_boss_view(
        sup,
        &current_spec,
        &boss_view_ctx,
        &mut tier_c_verifications,
    )?;
    let initial_metrics = base_metrics.clone();

    let (bench_jewel, probe_evals) = select_fixed_benchmark_jewel(
        &JewelProbeEnv {
            graph,
            spec: &current_spec,
            engine_grants: &engine_grants,
            boss_ctx: &boss_view_ctx,
            starter_profiles,
            base_metrics: &base_metrics,
            include_minion,
            config,
        },
        sup,
    )?;
    tier_a_evaluations += probe_evals;

    let env = GreedyFillEnv {
        graph,
        boss_ctx: &boss_view_ctx,
        config,
        initial_user_jewels: &initial_user_jewels,
    };
    let mut state = GreedyLoopState {
        spec: current_spec,
        engine_grants,
        validation: initial_validation,
        base_metrics,
        base_raw,
        include_minion,
        benchmark_jewel_sockets: Vec::new(),
        steps: Vec::new(),
        allocation_order: Vec::new(),
        tier_a_evaluations,
        tier_c_verifications,
        zero_score_targets: BTreeSet::new(),
        inert_tracker: InertTargetTracker::new(),
        pending_adds: Vec::new(),
    };

    run_greedy_fill_loop(&env, sup, &bench_jewel, &mut state, None, true)?;

    let post_fill_cap = compute_set0_budget_cap(&state.validation, config.max_main_points);
    if post_fill_cap.saturating_sub(initial_points_used) >= 16 {
        refine_tree_lns(&env, sup, &bench_jewel, &mut state)?;
    }
    state.allocation_order = build_leveling_allocation_order(
        graph,
        &state.spec,
        &state.engine_grants,
        &initial_nodes,
        &state.spec.tree.allocation_order,
        &state.allocation_order,
    );
    state.spec.tree.allocation_order = state.allocation_order.clone();

    let final_xml = buildspec_to_xml(&state.spec, &milestone_ctx)
        .context("failed to render final greedy_fill BuildSpec to XML")?;
    let final_load = sup
        .ensure_loaded_xml(&final_xml)
        .context("final Tier C verification load failed (APPLIED_STATE_MISMATCH)")?;
    state.tier_c_verifications += 1;

    for warn in &final_load.applied_state.warnings {
        let lower = warn.to_ascii_lowercase();
        if lower.contains("passive")
            && (lower.contains("exceed") || lower.contains("too many") || lower.contains("point"))
        {
            bail!("final Tier C verification reported PoB2 passive point warning: {warn}");
        }
    }

    let final_metrics = if state.pending_adds.is_empty() {
        state.base_metrics.clone()
    } else if spec_matches_boss_scoring(&state.spec) {
        eval_loaded_boss_view(sup, &state.spec, &boss_view_ctx)?.0
    } else {
        load_and_eval_boss_view(
            sup,
            &state.spec,
            &boss_view_ctx,
            &mut state.tier_c_verifications,
        )?
        .0
    };

    let final_points_used = state.validation.budget.main_set0_used;
    let final_budget_cap =
        compute_set0_budget_cap(&state.validation, config.max_main_points).max(initial_budget_cap);

    Ok(GreedyFillResult {
        spec: state.spec,
        seed: config.seed,
        benchmark_jewel_used: bench_jewel.base_name,
        benchmark_jewel_sockets: state.benchmark_jewel_sockets,
        initial_points_used,
        final_points_used,
        point_budget_cap: final_budget_cap,
        initial_metrics,
        final_metrics,
        steps: state.steps,
        allocation_order: state.allocation_order,
        tier_a_evaluations: state.tier_a_evaluations,
        tier_c_verifications: state.tier_c_verifications,
        tree_validation: state.validation,
    })
}

pub(crate) fn run_greedy_fill_loop(
    env: &GreedyFillEnv<'_>,
    sup: &mut PobSupervisor,
    bench_jewel: &BenchmarkJewelTemplate,
    state: &mut GreedyLoopState,
    first_step_block: Option<u32>,
    enable_post_barrier_prune: bool,
) -> Result<()> {
    let mut rng = StdRng::seed_from_u64(env.config.seed);
    let mut has_radius_jewels = spec_has_potential_radius_jewel(&state.spec);
    let fallback_attr = default_attribute_for_class(env.graph, &state.spec.character.class);
    let asc_id_owned: Option<String> = (!state.spec.character.ascendancy.is_empty())
        .then(|| {
            env.graph
                .ascendancy(&state.spec.character.ascendancy)
                .map(|a| a.id.clone())
        })
        .flatten();
    let mut loop_iter = 0usize;
    let mut barrier_points_spent = 0u32;
    let mut did_barrier_prune = false;

    loop {
        let budget_cap = compute_set0_budget_cap(&state.validation, env.config.max_main_points);
        let used = state.validation.budget.main_set0_used;
        let remaining = budget_cap.saturating_sub(used);
        if remaining == 0 {
            break;
        }
        let was_feasible = state.base_metrics.feasible;
        let step_blocked_owned = if loop_iter == 0
            && let Some(block_id) = first_step_block
        {
            let mut b = env.config.blocked_nodes.clone();
            b.insert(block_id);
            Some(b)
        } else {
            None
        };
        let step_blocked = step_blocked_owned
            .as_ref()
            .unwrap_or(&env.config.blocked_nodes);

        let need_clear_delta = state.spec.objective.clear_dps_floor > 0.0
            && state.base_metrics.clear_primary_dps < state.spec.objective.clear_dps_floor * 1.25;

        let mut tried_targets: BTreeSet<u32> = BTreeSet::new();
        let mut chosen: Option<(ScoredBundle, BaseRawScalarSnapshot)> = None;

        let mut scoring_ctx = GreedyScoringContext {
            req: BundleScoreRequest {
                spec: &state.spec,
                profile: env.boss_ctx.profile,
                floors: env.boss_ctx.floors,
                keys: env.boss_ctx.keys,
                base_metrics: &state.base_metrics,
                benchmark_jewel: Some(bench_jewel),
                clear_scaling_ratio: None,
                need_clear_delta,
                graph: Some(env.graph),
                milestone_ctx: Some(env.boss_ctx.milestone_ctx),
                pending_adds: &state.pending_adds,
                include_minion: state.include_minion,
                has_claimed_mana: env.boss_ctx.has_claimed_mana,
                has_claimed_life: env.boss_ctx.has_claimed_life,
                base_raw: Some(&state.base_raw),
            },
            max_candidates_per_step: env.config.max_candidates_per_step,
            exploration_noise: env.config.exploration_noise,
        };
        let mut search_state = GreedySearchState {
            rng: &mut rng,
            zero_score_targets: &mut state.zero_score_targets,
            inert_tracker: &mut state.inert_tracker,
            tried_targets: &mut tried_targets,
            tier_a_evaluations: &mut state.tier_a_evaluations,
            collect_lookahead: true,
            collected_scored: Vec::new(),
            collected_raws: Vec::new(),
        };

        if let Some(ctx) =
            build_frontier_context(env.graph, &state.spec, &state.engine_grants, step_blocked)
        {
            let adaptive_limit = if env.config.max_candidates_per_step.is_none()
                && env.config.max_bundle_cost >= 10
                && used < 36
            {
                env.config.max_bundle_cost.max(16)
            } else if env.config.max_candidates_per_step.is_none()
                && !enable_post_barrier_prune
                && loop_iter == 0
                && remaining >= 12
            {
                env.config.max_bundle_cost.max(14)
            } else {
                env.config.max_bundle_cost
            };
            let primary_limit = adaptive_limit.min(remaining);
            let mut bfs = FrontierBfs::new(&ctx);
            bfs.expand_to(env.graph, &ctx, primary_limit, env.config.allow_keystones);
            let primary_candidates = collect_bundles_from_bfs(
                env.graph,
                &state.spec,
                &ctx,
                &bfs,
                remaining,
                env.config.allow_keystones,
                0,
            );

            chosen = score_with_inert_fallback(
                sup,
                &scoring_ctx,
                primary_candidates,
                &mut search_state,
            )?;

            search_state.collect_lookahead = false;
            if !search_state.collected_scored.is_empty() {
                let mut extra_bundles: Vec<PathBundle> = Vec::new();
                if env.config.max_candidates_per_step.is_none() {
                    extra_bundles.extend(build_cluster_union_bundles(
                        env.graph,
                        &state.spec,
                        &state.base_metrics,
                        &search_state.collected_scored,
                        chosen.as_ref().map(|(s, _)| s),
                        remaining,
                    ));
                }
                extra_bundles.extend(build_cliff_bridge_bundles(&CliffBridgeCtx {
                    graph: env.graph,
                    spec: &state.spec,
                    base: &state.base_metrics,
                    base_raw: &state.base_raw,
                    scored: &search_state.collected_scored,
                    raw_snaps: &search_state.collected_raws,
                    best_single: chosen.as_ref().map(|(s, _)| s),
                    remaining,
                }));
                let mut seen_extra: BTreeSet<Vec<u32>> = BTreeSet::new();
                extra_bundles.retain(|b| seen_extra.insert(b.nodes.clone()));
                if !extra_bundles.is_empty() {
                    let (ex_scored, ex_raws, ex_evals) = score_candidate_bundles_internal(
                        sup,
                        &scoring_ctx.req,
                        &extra_bundles,
                        None,
                    )?;
                    *search_state.tier_a_evaluations += ex_evals;
                    let mut pool: Vec<ScoredBundle> = Vec::with_capacity(ex_scored.len() + 1);
                    let mut pool_raws: Vec<BaseRawScalarSnapshot> =
                        Vec::with_capacity(ex_raws.len() + 1);
                    if let Some((ref cur_s, cur_r)) = chosen {
                        pool.push(cur_s.clone());
                        pool_raws.push(cur_r);
                    }
                    pool.extend(ex_scored);
                    pool_raws.extend(ex_raws);
                    let mut zero_rng = StdRng::seed_from_u64(0);
                    if let Some(best_i) = pick_best_scored_bundle_idx(&pool, 0.0, &mut zero_rng) {
                        chosen = Some((pool[best_i].clone(), pool_raws[best_i]));
                    }
                }
            }

            if chosen.is_none() && primary_limit < remaining {
                bfs.expand_to(env.graph, &ctx, remaining, env.config.allow_keystones);
                let expanded_candidates: Vec<PathBundle> = collect_bundles_from_bfs(
                    env.graph,
                    &state.spec,
                    &ctx,
                    &bfs,
                    remaining,
                    env.config.allow_keystones,
                    primary_limit,
                )
                .into_iter()
                .filter(|b| !search_state.tried_targets.contains(&b.target_node_id))
                .collect();

                if !expanded_candidates.is_empty() {
                    chosen = score_with_inert_fallback(
                        sup,
                        &scoring_ctx,
                        expanded_candidates,
                        &mut search_state,
                    )?;
                }
            }
        }

        if chosen.is_none() && env.config.fill_remaining_small_nodes {
            let small_cands = enumerate_adjacent_small_bundles(
                env.graph,
                &state.spec,
                &state.engine_grants,
                remaining,
                step_blocked,
            );
            if !small_cands.is_empty() {
                search_state.collect_lookahead = false;
                chosen =
                    score_with_inert_fallback(sup, &scoring_ctx, small_cands, &mut search_state)?;
            }
        }

        if let Some((ref mut w, _)) = chosen
            && state.spec.objective.clear_dps_floor > 0.0
            && !need_clear_delta
            && w.bundle.target_kind != CandidateTargetKind::Keystone
            && let Some((clear_group, clear_ws)) = find_clear_primary_group(&state.spec)
        {
            let clear_res = eval_single_bundle_clear_none(
                sup,
                &ClearCheckCtx {
                    graph: env.graph,
                    spec: &state.spec,
                    milestone_ctx: env.boss_ctx.milestone_ctx,
                    keys: env.boss_ctx.keys,
                    pending_adds: &state.pending_adds,
                    bench_jewel: Some(bench_jewel),
                    clear_group,
                    clear_ws,
                },
                &w.bundle,
                &w.chosen_attributes,
            )?;
            state.tier_a_evaluations += 1;
            if let Some(true_clear) = clear_res {
                if true_clear + 1e-6 < state.spec.objective.clear_dps_floor
                    && state.base_metrics.clear_primary_dps + 1e-6
                        >= state.spec.objective.clear_dps_floor
                {
                    let failed_id = w.bundle.target_node_id;
                    let retry_cost = env.config.max_bundle_cost.max(w.bundle.point_cost);
                    let mut retry_candidates = enumerate_candidate_bundles(
                        env.graph,
                        &state.spec,
                        &state.engine_grants,
                        retry_cost,
                        remaining,
                        env.config.allow_keystones,
                        step_blocked,
                    );
                    retry_candidates.retain(|b| b.target_node_id != failed_id);
                    let mut retry_tried = BTreeSet::new();
                    retry_tried.insert(failed_id);
                    state.zero_score_targets.insert(failed_id);
                    scoring_ctx.req.need_clear_delta = true;
                    let mut retry_state = GreedySearchState {
                        rng: &mut rng,
                        zero_score_targets: &mut state.zero_score_targets,
                        inert_tracker: &mut state.inert_tracker,
                        tried_targets: &mut retry_tried,
                        tier_a_evaluations: &mut state.tier_a_evaluations,
                        collect_lookahead: false,
                        collected_scored: Vec::new(),
                        collected_raws: Vec::new(),
                    };
                    chosen = score_with_inert_fallback(
                        sup,
                        &scoring_ctx,
                        retry_candidates,
                        &mut retry_state,
                    )?;
                } else {
                    w.metrics.clear_primary_dps = true_clear;
                }
            }
        }

        let Some((winner, winner_raw)) = chosen else {
            break;
        };

        let ordered_bundle = order_bundle_nodes_bfs(
            env.graph,
            &state.spec,
            &state.engine_grants,
            &winner.bundle.nodes,
        );
        let mut node_set: BTreeSet<u32> = state.spec.tree.nodes.iter().copied().collect();
        for nid in ordered_bundle {
            if node_set.insert(nid) {
                state.allocation_order.push(nid);
            }
        }
        state.spec.tree.nodes = node_set.into_iter().collect();

        for (&nid, &choice) in &winner.chosen_attributes {
            set_generic_attribute_choice(&mut state.spec.tree.attributes, nid, choice);
        }
        normalize_generic_attributes(env.graph, &mut state.spec);

        if let Some(socket_id) = winner.bundle.benchmark_socket_id
            && !state.spec.tree.jewels.contains_key(&socket_id)
        {
            slot_benchmark_jewel(&mut state.spec, socket_id, bench_jewel);
            state.benchmark_jewel_sockets.push(socket_id);
        }

        let (new_grants, new_validation) = validate_tree_inferred(
            env.graph,
            &state.spec,
            env.boss_ctx.milestone_ctx,
            env.config.strict_ws_pool,
        );
        state.engine_grants = new_grants;
        state.validation = new_validation;
        if !state.validation.legal {
            let msgs: Vec<String> = state
                .validation
                .violations
                .iter()
                .map(|v| format!("[Rule {} {}] {}", v.rule, v.code.as_str(), v.message))
                .collect();
            bail!(
                "internal invariant violated: committing bundle target {} produced illegal tree: {}",
                winner.bundle.target_node_id,
                msgs.join("; ")
            );
        }

        if committed_bundle_invalidates_inert(
            env.graph,
            Some(&state.spec.character.class),
            asc_id_owned.as_deref(),
            &winner.bundle,
        ) {
            state.inert_tracker.clear();
        }

        let can_defer_reload = !has_radius_jewels
            && winner.bundle.benchmark_socket_id.is_none()
            && !winner.bundle.nodes.iter().any(|&nid| {
                env.graph
                    .resolve_node_ref(
                        nid,
                        Some(&state.spec.character.class),
                        asc_id_owned.as_deref(),
                    )
                    .is_some_and(node_requires_tier_c_flush)
            })
            && state.pending_adds.len() + winner.bundle.nodes.len() <= 8;

        if can_defer_reload {
            for &nid in &winner.bundle.nodes {
                if env.graph.node(nid).is_some_and(|n| n.is_generic_attribute) {
                    let choice = winner
                        .chosen_attributes
                        .get(&nid)
                        .copied()
                        .unwrap_or(fallback_attr);
                    state
                        .pending_adds
                        .push(DeltaNodeAdd::with_attribute(nid, 0, choice.as_str()));
                } else {
                    state.pending_adds.push(DeltaNodeAdd::global(nid));
                }
            }
            state.base_metrics = winner.metrics.clone();
            state.base_raw = winner_raw;
        } else {
            state.pending_adds.clear();
            has_radius_jewels = spec_has_potential_radius_jewel(&state.spec);
            let (new_metrics, new_raw, new_minion) = load_and_eval_boss_view(
                sup,
                &state.spec,
                env.boss_ctx,
                &mut state.tier_c_verifications,
            )?;
            state.base_metrics = new_metrics;
            state.base_raw = new_raw;
            state.include_minion = new_minion;
        }

        state.steps.push(GreedyStepRecord {
            step: state.steps.len() + 1,
            target_node_id: winner.bundle.target_node_id,
            target_name: winner.bundle.target_name.clone(),
            target_kind: winner.bundle.target_kind,
            added_nodes: winner.bundle.nodes.clone(),
            point_cost: winner.bundle.point_cost,
            benchmark_socket_id: winner.bundle.benchmark_socket_id,
            priority_tier: winner.priority_tier,
            barrier_reduction_per_point: winner.barrier_reduction_per_point,
            dps_gain_per_point: winner.dps_gain_per_point,
            ehp_gain_per_point: winner.ehp_gain_per_point,
            cumulative_main_points: state.validation.budget.main_set0_used,
            metrics: state.base_metrics.clone(),
        });

        if !was_feasible {
            barrier_points_spent += winner.bundle.point_cost;
            let rem_after = compute_set0_budget_cap(&state.validation, env.config.max_main_points)
                .saturating_sub(state.validation.budget.main_set0_used);
            if enable_post_barrier_prune
                && !did_barrier_prune
                && state.base_metrics.feasible
                && barrier_points_spent >= 10
                && rem_after > 0
            {
                did_barrier_prune = true;
                prune_barrier_deadweight(env, sup, state)?;
            }
        }
        loop_iter += 1;
    }
    Ok(())
}

pub(crate) fn compute_set0_budget_cap(
    validation: &TreeValidationReport,
    custom_max_main: Option<u32>,
) -> u32 {
    let b = &validation.budget;
    let legal_cap = if b.strict_ws_pool {
        b.total_points_cap
            .saturating_sub(b.max_weapon_set_used)
            .min(b.strict_main_set0_cap)
    } else {
        b.total_points_cap.saturating_sub(b.max_weapon_set_used)
    };
    match custom_max_main {
        Some(custom) => legal_cap.min(custom),
        None => legal_cap,
    }
}

fn score_with_inert_fallback(
    sup: &mut PobSupervisor,
    ctx: &GreedyScoringContext<'_>,
    candidates: Vec<PathBundle>,
    state: &mut GreedySearchState<'_>,
) -> Result<Option<(ScoredBundle, BaseRawScalarSnapshot)>> {
    let (active, skipped) = state.inert_tracker.partition_candidates(candidates);
    if let Some(win) = score_candidates_in_chunks(sup, ctx, active, state)? {
        return Ok(Some(win));
    }
    if skipped.is_empty() {
        return Ok(None);
    }
    score_candidates_in_chunks(sup, ctx, skipped, state)
}

fn score_candidates_in_chunks(
    sup: &mut PobSupervisor,
    ctx: &GreedyScoringContext<'_>,
    mut candidates: Vec<PathBundle>,
    state: &mut GreedySearchState<'_>,
) -> Result<Option<(ScoredBundle, BaseRawScalarSnapshot)>> {
    if candidates.is_empty() {
        return Ok(None);
    }

    candidates.sort_by(|a, b| {
        state
            .zero_score_targets
            .contains(&a.target_node_id)
            .cmp(&state.zero_score_targets.contains(&b.target_node_id))
            .then_with(|| a.point_cost.cmp(&b.point_cost))
            .then_with(|| {
                (b.target_kind == CandidateTargetKind::JewelSocket)
                    .cmp(&(a.target_kind == CandidateTargetKind::JewelSocket))
            })
            .then_with(|| a.target_node_id.cmp(&b.target_node_id))
    });

    let chunk_size = ctx
        .max_candidates_per_step
        .map(|c| c.max(1))
        .unwrap_or(candidates.len())
        .max(1);

    for raw_chunk in candidates.chunks(chunk_size) {
        let mut chunk: Vec<PathBundle> = raw_chunk.to_vec();
        chunk.sort_by_key(|b| b.target_node_id);
        for b in &chunk {
            state.tried_targets.insert(b.target_node_id);
        }

        let (scored, raw_snaps, evals) =
            score_candidate_bundles_internal(sup, &ctx.req, &chunk, Some(state.inert_tracker))?;
        *state.tier_a_evaluations += evals;

        for s in &scored {
            if s.priority_tier == 0 {
                state.zero_score_targets.insert(s.bundle.target_node_id);
            } else {
                state.zero_score_targets.remove(&s.bundle.target_node_id);
            }
        }
        if state.collect_lookahead {
            state.collected_scored.extend(scored.iter().cloned());
            state.collected_raws.extend(raw_snaps.iter().copied());
        }

        if let Some(win_idx) =
            pick_best_scored_bundle_idx(&scored, ctx.exploration_noise, state.rng)
        {
            return Ok(Some((scored[win_idx].clone(), raw_snaps[win_idx])));
        }
    }

    Ok(None)
}

struct ClearCheckCtx<'a> {
    graph: &'a PassiveGraph,
    spec: &'a BuildSpec,
    milestone_ctx: &'a MilestoneContext,
    keys: &'a OutputKeyRegistry,
    pending_adds: &'a [DeltaNodeAdd],
    bench_jewel: Option<&'a BenchmarkJewelTemplate>,
    clear_group: usize,
    clear_ws: u8,
}

fn eval_single_bundle_clear_none(
    sup: &mut PobSupervisor,
    ctx: &ClearCheckCtx<'_>,
    bundle: &PathBundle,
    chosen_attributes: &BTreeMap<u32, AttributeChoice>,
) -> Result<Option<f64>> {
    let fallback = default_attribute_for_class(ctx.graph, &ctx.spec.character.class);
    let mut add_nodes: Vec<DeltaNodeAdd> =
        Vec::with_capacity(ctx.pending_adds.len() + bundle.nodes.len());
    add_nodes.extend_from_slice(ctx.pending_adds);
    for &nid in &bundle.nodes {
        if ctx.graph.node(nid).is_some_and(|n| n.is_generic_attribute) {
            let attr = chosen_attributes.get(&nid).copied().unwrap_or(fallback);
            add_nodes.push(DeltaNodeAdd::with_attribute(nid, 0, attr.as_str()));
        } else {
            add_nodes.push(DeltaNodeAdd::global(nid));
        }
    }
    let (rep_slot_name, rep_item_raw) = match (bundle.benchmark_socket_id, ctx.bench_jewel) {
        (Some(socket_id), Some(jewel)) => (
            Some(format!("Jewel {socket_id}")),
            Some(jewel.raw.trim().to_string()),
        ),
        _ => (None, None),
    };

    let need_none = !ctx.milestone_ctx.enemy_is_boss.eq_ignore_ascii_case("None");
    let results = sup
        .delta_with_options(
            &[DeltaOverride {
                add_nodes: Some(add_nodes),
                rep_slot_name,
                rep_item_raw,
                weapon_set: Some(ctx.clear_ws),
                main_socket_group: Some(ctx.clear_group),
                use_full_dps: Some(false),
                skip_ehp: Some(true),
                enemy_is_boss: if need_none {
                    Some("None".to_string())
                } else {
                    None
                },
                ..Default::default()
            }],
            &clear_dps_delta_opts(true),
        )
        .context("failed single clear_primary delta guard check")?;
    let Some(first) = results.first() else {
        return Ok(None);
    };
    Ok(Some(delta_combined_or_minion_dps(ctx.keys, first)?))
}

pub(crate) struct BossViewContext<'a> {
    pub(crate) milestone_ctx: &'a MilestoneContext,
    pub(crate) profile: &'a GuardrailProfile,
    pub(crate) floors: &'a SurvivabilityFloors,
    pub(crate) keys: &'a OutputKeyRegistry,
    pub(crate) has_claimed_mana: bool,
    pub(crate) has_claimed_life: bool,
}

pub(crate) fn load_and_eval_boss_view(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    ctx: &BossViewContext<'_>,
    tier_c_counter: &mut usize,
) -> Result<(ObjectiveMetrics, BaseRawScalarSnapshot, bool)> {
    let boss_spec = boss_scoring_spec(spec);
    let xml = buildspec_to_xml(&boss_spec, ctx.milestone_ctx)
        .context("failed to render boss-scoring BuildSpec XML")?;
    sup.ensure_loaded_xml(&xml)
        .context("failed to load boss-scoring BuildSpec XML into PoB2")?;
    *tier_c_counter += 1;
    eval_loaded_boss_view(sup, &boss_spec, ctx)
}

fn eval_loaded_boss_view(
    sup: &mut PobSupervisor,
    boss_spec: &BuildSpec,
    ctx: &BossViewContext<'_>,
) -> Result<(ObjectiveMetrics, BaseRawScalarSnapshot, bool)> {
    let primary_ws = boss_spec.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(boss_spec, primary_ws);
    let eval_out = sup
        .eval_with_options(
            Some(primary_ws),
            Some(primary_group),
            &objective_eval_opts(false, true),
        )
        .context("failed to evaluate boss-scoring view in PoB2")?;

    let clear_none_dps = if boss_spec.objective.clear_dps_floor > 0.0 {
        measure_clear_primary_none_dps_opt(
            sup,
            boss_spec,
            ctx.milestone_ctx,
            ctx.keys,
            false,
            Some(&eval_out),
        )?
        .map(|(none_dps, _)| none_dps)
    } else {
        None
    };

    let include_minion = eval_out.minion_outputs.is_some();
    let base_raw = BaseRawScalarSnapshot::from_maps(&eval_out.outputs);
    let metrics = evaluate_outputs_objective_fast(
        boss_spec,
        ctx.profile,
        ctx.floors,
        ctx.keys,
        ObjectiveOutputs {
            outputs: &eval_out.outputs,
            non_finite: &eval_out.non_finite_outputs,
            minion_outputs: eval_out.minion_outputs.as_ref(),
        },
        ObjectiveFlags {
            clear_primary_dps_none: clear_none_dps,
            has_claimed_mana_sustain: ctx.has_claimed_mana,
            has_claimed_life_sustain: ctx.has_claimed_life,
            keys_validated: true,
        },
    )?;

    Ok((metrics, base_raw, include_minion))
}

fn pick_best_scored_bundle_idx(
    scored: &[ScoredBundle],
    exploration_noise: f64,
    rng: &mut StdRng,
) -> Option<usize> {
    let noise = exploration_noise.clamp(0.0, 0.25);

    let mut best: Option<(usize, &ScoredBundle, u8, f64, f64, f64)> = None;
    for (idx, cand) in scored.iter().enumerate() {
        if cand.priority_tier == 0 {
            continue;
        }
        let perturb = |v: f64, r: &mut StdRng| -> f64 {
            if noise > 0.0 {
                v + v.abs() * r.random_range(-noise..=noise)
            } else {
                v
            }
        };

        let (primary, secondary, tertiary) = match cand.priority_tier {
            5 => (
                perturb(cand.dps_gain_per_point, rng),
                cand.barrier_reduction_per_point,
                cand.ehp_gain_per_point,
            ),
            4 if cand.barrier_reduction_per_point > SCORE_EPS => (
                perturb(cand.barrier_reduction_per_point, rng),
                cand.dps_gain_per_point,
                cand.ehp_gain_per_point,
            ),
            4 | 3 => (
                perturb(cand.dps_gain_per_point, rng),
                cand.ehp_gain_per_point,
                cand.barrier_reduction_per_point,
            ),
            _ => (
                perturb(cand.ehp_gain_per_point, rng),
                cand.dps_gain_per_point,
                cand.barrier_reduction_per_point,
            ),
        };

        let is_better = match best {
            None => true,
            Some((_, prev, prev_tier, p1, p2, p3)) => match cand.priority_tier.cmp(&prev_tier) {
                Ordering::Greater => true,
                Ordering::Less => false,
                Ordering::Equal => match cmp_f64_with_eps(primary, p1, SCORE_EPS) {
                    Ordering::Greater => true,
                    Ordering::Less => false,
                    Ordering::Equal => match cmp_f64_with_eps(secondary, p2, SCORE_EPS) {
                        Ordering::Greater => true,
                        Ordering::Less => false,
                        Ordering::Equal => match cmp_f64_with_eps(tertiary, p3, SCORE_EPS) {
                            Ordering::Greater => true,
                            Ordering::Less => false,
                            Ordering::Equal => {
                                cand.bundle.target_node_id < prev.bundle.target_node_id
                            }
                        },
                    },
                },
            },
        };

        if is_better {
            best = Some((idx, cand, cand.priority_tier, primary, secondary, tertiary));
        }
    }

    best.map(|(idx, _, _, _, _, _)| idx)
}
