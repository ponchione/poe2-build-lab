use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::buildspec::{BuildSpec, buildspec_to_xml};
use crate::config::WorkspacePaths;
use crate::db::IndexDb;
use crate::eval::{InputFormat, UpstreamPins};
use crate::guardrails::{
    GuardrailsFile, MilestonesFile, OutputKeyRegistry, StarterGearProfileFile, load_buildspec_input,
};
use crate::pob::PobSupervisor;
use crate::tree::weapon_set::optimize_weapon_set_split_with_db;
use crate::tree::{
    PassiveGraph, SteinerOptions, WeaponSetSplitReport, solve_steiner_backbone,
    validate_tree_inferred,
};

use super::ascendancy::resolve_ascendancy_stage;
use super::attrs::{AttributeSolverConfig, AttributeSolverResult, solve_attributes};
use super::greedy::{GreedyFillConfig, GreedyFillResult, greedy_fill};
use super::helpers::{
    build_preflight_spec_for_pass1, finalize_allocation_order, format_unverified_abort_reason,
    merge_extra_required, open_index_db, resolve_milestone_name, resolve_profile_name,
    run_preflight_pass1_check, validate_exploration_noise, write_buildspec_file,
};
use super::types::{
    AscendancyMode, AscendancyStageOptions, PipelineTimingsMs, SolveTreeOptions, SolveTreeReport,
};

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

    let t_pre = Instant::now();
    let (preflight_spec, preflight_backbone) = build_preflight_spec_for_pass1(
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
        let (_, legality) =
            validate_tree_inferred(graph, &preflight_spec, &milestone_ctx, opts.strict_ws_pool);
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

    let t_steiner = Instant::now();
    let backbone = if opts.ascendancy_mode == AscendancyMode::FromSpec
        && let Some(reused) = preflight_backbone
    {
        reused
    } else {
        let steiner_opts = SteinerOptions {
            blocked_nodes: opts.blocked_nodes.clone(),
            preserve_existing_ascendancy: true,
            strict_ws_pool: opts.strict_ws_pool,
            enforce_budget: true,
            ..Default::default()
        };
        solve_steiner_backbone(graph, &working_spec, &milestone_ctx, &steiner_opts)
            .context("Stage 2 KMB Steiner backbone failed")?
    };
    let mut current_spec = backbone.apply_to_spec(&working_spec, graph);
    timings.steiner_backbone_ms = t_steiner.elapsed().as_millis() as u64;

    let mut greedy_res: Option<GreedyFillResult> = None;
    let mut attr_res: Option<AttributeSolverResult> = None;
    let mut ws_res: Option<WeaponSetSplitReport> = None;

    if !opts.backbone_only {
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

        if opts.run_weapon_set_split {
            let t_ws = Instant::now();
            let mut ws_opts = opts.weapon_set_split_options.clone();
            ws_opts.profile = Some(effective_profile_name.to_string());
            ws_opts.milestone = Some(effective_milestone.to_string());
            ws_opts.strict_ws_pool = opts.strict_ws_pool;
            let split = optimize_weapon_set_split_with_db(
                paths,
                sup,
                graph,
                Some(db),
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

    finalize_allocation_order(
        graph,
        &mut current_spec,
        Some(&backbone),
        greedy_res.as_ref(),
        opts.strict_ws_pool,
    );

    let (_, tree_legality) =
        validate_tree_inferred(graph, &current_spec, &milestone_ctx, opts.strict_ws_pool);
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
    sup.ensure_loaded_xml(&final_xml)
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
    let (
        mut sup,
        source,
        input_format,
        spec,
        graph,
        db,
        keys,
        milestones,
        guardrails,
        starter_profiles,
    ) = std::thread::scope(|s| -> Result<_> {
        let sup_handle =
            s.spawn(|| PobSupervisor::new(paths.clone(), boot_timeout, request_timeout));
        let (source, input_format, spec) = load_buildspec_input(input, opts.milestone.as_deref())?;
        let graph = PassiveGraph::load_from_workspace(paths)?;
        let db = open_index_db(paths)?;
        let keys = OutputKeyRegistry::load_from_workspace(paths)?;
        let milestones = MilestonesFile::load_from_workspace(paths)?;
        let guardrails = GuardrailsFile::load_from_workspace(paths)?;
        let starter_profiles = StarterGearProfileFile::load_from_workspace(paths)?;
        let sup = sup_handle
            .join()
            .map_err(|_| anyhow::anyhow!("PoB2 worker boot thread panicked"))??;
        Ok((
            sup,
            source,
            input_format,
            spec,
            graph,
            db,
            keys,
            milestones,
            guardrails,
            starter_profiles,
        ))
    })?;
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
