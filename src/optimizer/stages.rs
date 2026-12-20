use std::collections::BTreeSet;
use std::time::Instant;

use anyhow::{Context, Result};

use crate::buildspec::BuildSpec;
use crate::eval::UpstreamPins;
use crate::guardrails::{
    AuditResources, DEFAULT_RANGED_ENEMY_DISTANCE, Pass1CoverageReport,
    apply_default_ranged_enemy_distance,
};
use crate::pob::{HelloFrame, PobSupervisor};
use crate::tree::{
    SteinerBackbone, SteinerOptions, TreeValidationReport, WeaponSetSplitOptions,
    WeaponSetSplitReport, WeaponSetSplitResources, optimize_weapon_set_split,
    solve_steiner_backbone, validate_tree_inferred,
};

use super::ascendancy::resolve_ascendancy_stage;
use super::attr_prune::{attribute_pick_candidates, prune_attribute_only_picks};
use super::attr_prune_types::{AttrPruneConfig, AttrPruneReport};
use super::attrs::{
    AttributeSolverConfig, AttributeSolverResult, kept_required_attribute_nodes, solve_attributes,
};
use super::greedy::{GreedyFillConfig, greedy_fill};
use super::greedy_report::GreedyFillResult;
use super::helpers::{
    build_preflight_spec_for_pass1, finalize_allocation_order, format_unverified_abort_reason,
    merge_extra_required, resolve_milestone_name, resolve_profile_name, run_preflight_pass1_check,
    validate_exploration_noise,
};
use super::types::{
    AscendancyMode, AscendancyStageOptions, AscendancyStageReport, OptimizeOptions,
    PipelineTimingsMs, SolveTreeOptions, StageEvalEnv,
};

pub(super) struct TreeStagesConfig<'a> {
    pub(super) profile: Option<&'a str>,
    pub(super) milestone: Option<&'a str>,
    pub(super) seed: u64,
    pub(super) exploration_noise: f64,
    pub(super) extra_required: &'a [u32],
    pub(super) blocked_nodes: &'a BTreeSet<u32>,
    pub(super) ascendancy_mode: AscendancyMode,
    pub(super) include_unverified_ascendancy: bool,
    pub(super) max_bundle_cost: u32,
    pub(super) max_candidates_per_step: Option<usize>,
    pub(super) max_main_points: Option<u32>,
    pub(super) allow_keystones: bool,
    pub(super) fill_remaining_small_nodes: bool,
    pub(super) benchmark_jewel: Option<&'a str>,
    pub(super) strict_ws_pool: bool,
    pub(super) allow_unverified: bool,
    pub(super) run_greedy_and_beyond: bool,
    pub(super) run_attributes: bool,
    pub(super) run_weapon_set_split: bool,
    pub(super) weapon_set_split_options: &'a WeaponSetSplitOptions,
    pub(super) record_optimize_notes: bool,
}

impl<'a> TreeStagesConfig<'a> {
    pub(super) fn from_solve_options(opts: &'a SolveTreeOptions) -> Self {
        Self {
            profile: opts.profile.as_deref(),
            milestone: opts.milestone.as_deref(),
            seed: opts.seed,
            exploration_noise: opts.exploration_noise,
            extra_required: &opts.extra_required,
            blocked_nodes: &opts.blocked_nodes,
            ascendancy_mode: opts.ascendancy_mode,
            include_unverified_ascendancy: opts.include_unverified_ascendancy,
            max_bundle_cost: opts.max_bundle_cost,
            max_candidates_per_step: opts.max_candidates_per_step,
            max_main_points: opts.max_main_points,
            allow_keystones: opts.allow_keystones,
            fill_remaining_small_nodes: opts.fill_remaining_small_nodes,
            benchmark_jewel: opts.benchmark_jewel.as_deref(),
            strict_ws_pool: opts.strict_ws_pool,
            allow_unverified: opts.allow_unverified,
            run_greedy_and_beyond: !opts.backbone_only,
            run_attributes: !opts.skip_attributes,
            run_weapon_set_split: opts.run_weapon_set_split,
            weapon_set_split_options: &opts.weapon_set_split_options,
            record_optimize_notes: false,
        }
    }

    pub(super) fn from_optimize_options(opts: &'a OptimizeOptions) -> Self {
        Self {
            profile: opts.profile.as_deref(),
            milestone: opts.milestone.as_deref(),
            seed: opts.seed,
            exploration_noise: opts.exploration_noise,
            extra_required: &opts.extra_required,
            blocked_nodes: &opts.blocked_nodes,
            ascendancy_mode: opts.ascendancy_mode,
            include_unverified_ascendancy: opts.include_unverified_ascendancy,
            max_bundle_cost: opts.max_bundle_cost,
            max_candidates_per_step: opts.max_candidates_per_step,
            max_main_points: opts.max_main_points,
            allow_keystones: opts.allow_keystones,
            fill_remaining_small_nodes: opts.fill_remaining_small_nodes,
            benchmark_jewel: opts.benchmark_jewel.as_deref(),
            strict_ws_pool: opts.strict_ws_pool,
            allow_unverified: opts.allow_unverified,
            run_greedy_and_beyond: true,
            run_attributes: true,
            run_weapon_set_split: !opts.skip_weapon_set_split,
            weapon_set_split_options: &opts.weapon_set_split_options,
            record_optimize_notes: true,
        }
    }
}

pub(super) struct TreeStagesHeader {
    pub(super) total_started: Instant,
    pub(super) effective_profile_name: String,
    pub(super) effective_milestone: String,
    pub(super) upstream: UpstreamPins,
    pub(super) worker_hello: Option<HelloFrame>,
    pub(super) preflight_pass1: Pass1CoverageReport,
    pub(super) timings: PipelineTimingsMs,
    pub(super) notes: Vec<String>,
}

pub(super) struct TreeStagesCompleted {
    pub(super) header: TreeStagesHeader,
    pub(super) ascendancy: AscendancyStageReport,
    pub(super) backbone: SteinerBackbone,
    pub(super) backbone_spec: BuildSpec,
    pub(super) greedy_fill: Option<GreedyFillResult>,
    pub(super) attributes: Option<AttributeSolverResult>,
    pub(super) attr_cfg: AttributeSolverConfig,
    pub(super) attr_prune: Option<AttrPruneReport>,
    pub(super) weapon_set_split: Option<WeaponSetSplitReport>,
    pub(super) spec: BuildSpec,
}

pub(super) struct TreeStagesAborted {
    pub(super) header: TreeStagesHeader,
    pub(super) aborted_reason: String,
    pub(super) preflight_spec: BuildSpec,
    pub(super) tree_legality: TreeValidationReport,
}

pub(super) enum TreeStagesOutcome {
    Aborted(Box<TreeStagesAborted>),
    Completed(Box<TreeStagesCompleted>),
}

pub(super) fn run_tree_pipeline_stages(
    sup: &mut PobSupervisor,
    res: AuditResources<'_>,
    base_spec: &BuildSpec,
    cfg: &TreeStagesConfig<'_>,
) -> Result<TreeStagesOutcome> {
    validate_exploration_noise(cfg.exploration_noise)?;
    let total_started = Instant::now();
    let mut timings = PipelineTimingsMs::default();
    if let Some(b) = sup.boot_info() {
        timings.worker_boot_ms = b.boot_ms;
    }

    let lock = res.paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);
    let worker_hello = sup.boot_info().map(|b| b.hello.clone());

    res.milestones.verify_against_db(res.db)?;

    let effective_milestone =
        resolve_milestone_name(cfg.milestone, base_spec, &res.milestones.default_milestone);
    let milestone_profile = res.milestones.get(effective_milestone)?;
    let milestone_ctx = milestone_profile.to_milestone_context();

    let effective_profile_name =
        resolve_profile_name(cfg.profile, base_spec, &res.guardrails.default_profile);
    let guardrail_profile = res.guardrails.get(effective_profile_name)?;

    let mut working_spec = base_spec.clone();
    merge_extra_required(&mut working_spec, cfg.extra_required);
    let kept_attribute_nodes = kept_required_attribute_nodes(res.graph, &working_spec);
    let mut notes: Vec<String> = Vec::new();
    if apply_default_ranged_enemy_distance(&mut working_spec, res.db)? && cfg.record_optimize_notes
    {
        notes.push(format!(
            "defaulted unset config.enemyDistance = {DEFAULT_RANGED_ENEMY_DISTANCE} ({:.1}m) for ranged projectile evaluation",
            DEFAULT_RANGED_ENEMY_DISTANCE as f64 / 10.0
        ));
    }

    let t_pre = Instant::now();
    let (preflight_spec, preflight_backbone) = build_preflight_spec_for_pass1(
        res.graph,
        &working_spec,
        &milestone_ctx,
        cfg.ascendancy_mode,
        cfg.blocked_nodes,
        cfg.strict_ws_pool,
    )
    .context("Stage 0 preflight backbone preparation failed")?;
    let preflight_pass1 =
        run_preflight_pass1_check(sup, res.graph, res.db, &preflight_spec, &milestone_ctx)?;
    timings.preflight_ms = t_pre.elapsed().as_millis() as u64;

    if cfg.run_greedy_and_beyond && preflight_pass1.engine_unverified && !cfg.allow_unverified {
        let (_, tree_legality) = validate_tree_inferred(
            res.graph,
            &preflight_spec,
            &milestone_ctx,
            cfg.strict_ws_pool,
        );
        timings.total_ms = total_started.elapsed().as_millis() as u64;
        let aborted_reason = format_unverified_abort_reason(&preflight_pass1);
        return Ok(TreeStagesOutcome::Aborted(Box::new(TreeStagesAborted {
            header: TreeStagesHeader {
                total_started,
                effective_profile_name: effective_profile_name.to_string(),
                effective_milestone: effective_milestone.to_string(),
                upstream,
                worker_hello,
                preflight_pass1,
                timings,
                notes,
            },
            aborted_reason,
            preflight_spec,
            tree_legality,
        })));
    }
    if cfg.record_optimize_notes && preflight_pass1.engine_unverified && cfg.allow_unverified {
        notes.push(
            "proceeding with --allow-unverified despite Pass 1 engine_unverified flag; results are exploratory and will fail final audit"
                .to_string(),
        );
    }

    let stage_env = StageEvalEnv {
        graph: res.graph,
        milestone: milestone_profile,
        profile: guardrail_profile,
        keys: res.keys,
    };

    let asc_opts = AscendancyStageOptions {
        mode: cfg.ascendancy_mode,
        include_unverified_nodes: cfg.include_unverified_ascendancy,
        blocked_nodes: cfg.blocked_nodes.clone(),
        strict_ws_pool: cfg.strict_ws_pool,
        ..Default::default()
    };
    let ascendancy =
        resolve_ascendancy_stage(&stage_env, res.db, &mut working_spec, sup, &asc_opts)?;
    timings.ascendancy_ms = ascendancy.duration_ms;

    let t_steiner = Instant::now();
    let backbone = if cfg.ascendancy_mode == AscendancyMode::FromSpec
        && let Some(reused) = preflight_backbone
    {
        reused
    } else {
        let steiner_opts = SteinerOptions {
            blocked_nodes: cfg.blocked_nodes.clone(),
            preserve_existing_ascendancy: true,
            strict_ws_pool: cfg.strict_ws_pool,
            enforce_budget: true,
            ..Default::default()
        };
        solve_steiner_backbone(res.graph, &working_spec, &milestone_ctx, &steiner_opts)
            .context("Stage 2 KMB Steiner backbone failed")?
    };
    let backbone_spec = backbone.apply_to_spec(&working_spec, res.graph);
    timings.steiner_backbone_ms = t_steiner.elapsed().as_millis() as u64;
    if cfg.record_optimize_notes && !backbone.omitted_jewel_sockets.is_empty() {
        notes.push(format!(
            "omitted non-required user jewel socket(s) {:?} during Stage 2 backbone due to insufficient passive point budget",
            backbone.omitted_jewel_sockets
        ));
    }

    let mut current_spec = backbone_spec.clone();
    let mut greedy_res: Option<GreedyFillResult> = None;
    let mut attr_res: Option<AttributeSolverResult> = None;
    let mut attr_prune: Option<AttrPruneReport> = None;
    let mut ws_res: Option<WeaponSetSplitReport> = None;

    let attr_cfg = AttributeSolverConfig {
        strict_ws_pool: cfg.strict_ws_pool,
        kept_attribute_nodes,
        ..Default::default()
    };
    if cfg.run_greedy_and_beyond {
        let t_greedy = Instant::now();
        let greedy_cfg = GreedyFillConfig {
            seed: cfg.seed,
            exploration_noise: cfg.exploration_noise,
            max_bundle_cost: cfg.max_bundle_cost,
            max_candidates_per_step: cfg.max_candidates_per_step,
            max_main_points: cfg.max_main_points,
            allow_keystones: cfg.allow_keystones,
            fill_remaining_small_nodes: cfg.fill_remaining_small_nodes,
            strict_ws_pool: cfg.strict_ws_pool,
            benchmark_jewel: cfg.benchmark_jewel.map(ToString::to_string),
            blocked_nodes: cfg.blocked_nodes.clone(),
        };
        let fill = greedy_fill(
            &stage_env,
            &current_spec,
            res.starter_profiles,
            sup,
            &greedy_cfg,
        )
        .context("Stage 3 greedy path-bundle fill failed")?;
        current_spec = fill.spec.clone();
        greedy_res = Some(fill);
        timings.greedy_fill_ms = t_greedy.elapsed().as_millis() as u64;

        if cfg.run_attributes {
            let t_attr = Instant::now();
            let solved_attrs = solve_attributes(
                res.graph,
                &current_spec,
                milestone_profile,
                guardrail_profile,
                res.keys,
                sup,
                &attr_cfg,
            )
            .context("Stage 4 attribute assignment failed")?;
            current_spec = solved_attrs.spec.clone();
            attr_res = Some(solved_attrs);
            timings.attributes_ms = t_attr.elapsed().as_millis() as u64;

            if let (Some(fill), Some(attrs)) = (greedy_res.as_ref(), attr_res.as_ref()) {
                let t_prune = Instant::now();
                let candidates = attribute_pick_candidates(res.graph, &fill.steps, &attrs.spec);
                let prune_cfg = AttrPruneConfig {
                    greedy: GreedyFillConfig {
                        benchmark_jewel: Some(fill.benchmark_jewel_used.clone()),
                        ..greedy_cfg.clone()
                    },
                    attributes: attr_cfg.clone(),
                    user_jewel_sockets: backbone_spec.tree.jewels.keys().copied().collect(),
                };
                let outcome = prune_attribute_only_picks(
                    &stage_env,
                    attrs,
                    &candidates,
                    res.starter_profiles,
                    sup,
                    &prune_cfg,
                )
                .context("Stage 4b attribute-only prune failed")?;
                if let Some(pruned) = outcome.attributes {
                    current_spec = pruned.spec.clone();
                    attr_res = Some(pruned);
                }
                attr_prune = Some(outcome.report);
                timings.attr_prune_ms = t_prune.elapsed().as_millis() as u64;
            }
        }

        if cfg.run_weapon_set_split {
            let t_ws = Instant::now();
            let mut ws_opts = cfg.weapon_set_split_options.clone();
            ws_opts.profile = Some(effective_profile_name.to_string());
            ws_opts.milestone = Some(effective_milestone.to_string());
            ws_opts.strict_ws_pool = cfg.strict_ws_pool;
            let ws_resources = WeaponSetSplitResources::from_audit(res);
            let split = optimize_weapon_set_split(sup, &ws_resources, &current_spec, &ws_opts)
                .context("Stage 5 weapon-set split failed")?;
            let added_generic_attr = split.applied
                && split.moves.iter().any(|m| {
                    m.added_nodes
                        .iter()
                        .any(|&nid| res.graph.node(nid).is_some_and(|n| n.is_generic_attribute))
                });
            current_spec = split.spec.clone();
            ws_res = Some(split);
            timings.weapon_set_split_ms = t_ws.elapsed().as_millis() as u64;

            if added_generic_attr && cfg.run_attributes {
                let t_attr2 = Instant::now();
                let solved_attrs = solve_attributes(
                    res.graph,
                    &current_spec,
                    milestone_profile,
                    guardrail_profile,
                    res.keys,
                    sup,
                    &attr_cfg,
                )
                .context("post-Stage-5 attribute assignment failed")?;
                current_spec = solved_attrs.spec.clone();
                attr_res = Some(solved_attrs);
                timings.attributes_ms += t_attr2.elapsed().as_millis() as u64;
            }
        } else if cfg.record_optimize_notes {
            notes.push("skipped Stage 5 weapon-set split by request".to_string());
        }
    }

    if cfg.record_optimize_notes
        && !attr_cfg.kept_attribute_nodes.is_empty()
        && attr_res
            .as_ref()
            .is_some_and(|r| !r.final_deficits.all_requirements_met)
    {
        notes.push(format!(
            "attribute requirements are still unmet after the attribute stage while keeping the planned Str/Dex/Int choice of required attribute node(s) {:?}; to let optimize choose a node's attribute (a respec in game), remove its id from [tree.attributes]",
            attr_cfg.kept_attribute_nodes
        ));
    }

    finalize_allocation_order(
        res.graph,
        base_spec,
        &mut current_spec,
        Some(&backbone),
        greedy_res.as_ref(),
        cfg.strict_ws_pool,
    );

    Ok(TreeStagesOutcome::Completed(Box::new(
        TreeStagesCompleted {
            header: TreeStagesHeader {
                total_started,
                effective_profile_name: effective_profile_name.to_string(),
                effective_milestone: effective_milestone.to_string(),
                upstream,
                worker_hello,
                preflight_pass1,
                timings,
                notes,
            },
            ascendancy,
            backbone,
            backbone_spec,
            greedy_fill: greedy_res,
            attributes: attr_res,
            attr_cfg,
            attr_prune,
            weapon_set_split: ws_res,
            spec: current_spec,
        },
    )))
}
