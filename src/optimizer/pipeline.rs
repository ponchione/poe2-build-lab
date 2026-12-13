use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::buildspec::BuildSpec;
use crate::config::WorkspacePaths;
use crate::db::IndexDb;
use crate::eval::{InputFormat, UpstreamPins};
use crate::guardrails::{
    GuardrailsFile, MilestonesFile, OutputKeyRegistry, StarterGearProfileFile, load_buildspec_input,
};
use crate::pob::PobSupervisor;
use crate::tree::weapon_set::optimize_weapon_set_split_with_db;
use crate::tree::{PassiveGraph, SteinerOptions, solve_steiner_backbone, validate_tree_inferred};

use super::anoint::{apply_anoint_line_to_item_raw, propose_anoints};
use super::ascendancy::resolve_ascendancy_stage;
use super::attrs::{AttributeSolverConfig, solve_attributes};
use super::finalize::{FinalAuditParams, run_final_audit_stage};
use super::greedy::{GreedyFillConfig, greedy_fill};
use super::helpers::{
    build_preflight_spec_for_pass1, finalize_allocation_order, format_unverified_abort_reason,
    merge_extra_required, open_index_db, resolve_milestone_name, resolve_profile_name,
    run_preflight_pass1_check, validate_exploration_noise, write_buildspec_file,
};
use super::types::{
    AscendancyMode, AscendancyStageOptions, OptimizeOptions, OptimizeReport, PipelineTimingsMs,
};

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

    if preflight_pass1.engine_unverified && !opts.allow_unverified {
        let (_, legality) =
            validate_tree_inferred(graph, &preflight_spec, &milestone_ctx, opts.strict_ws_pool);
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
    let backbone_spec = backbone.apply_to_spec(&working_spec, graph);
    timings.steiner_backbone_ms = t_steiner.elapsed().as_millis() as u64;
    if !backbone.omitted_jewel_sockets.is_empty() {
        notes.push(format!(
            "omitted non-required user jewel socket(s) {:?} during Stage 2 backbone due to insufficient passive point budget",
            backbone.omitted_jewel_sockets
        ));
    }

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

    let ws_res = if opts.skip_weapon_set_split {
        notes.push("skipped Stage 5 weapon-set split by request".to_string());
        None
    } else {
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
        timings.weapon_set_split_ms = t_ws.elapsed().as_millis() as u64;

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

    finalize_allocation_order(
        graph,
        &mut current_spec,
        Some(&backbone),
        Some(&fill),
        opts.strict_ws_pool,
    );

    let anoint_res = if opts.skip_anoint {
        notes.push("skipped Stage 6 anoint proposal by request".to_string());
        None
    } else {
        let t_anoint = Instant::now();
        let mut a_opts = opts.anoint_options.clone();
        a_opts.milestone = Some(effective_milestone.to_string());
        a_opts.restore_base_after_tier_c = false;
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

    let audit_outcome = run_final_audit_stage(
        FinalAuditParams {
            paths,
            graph,
            db,
            keys,
            milestones,
            guardrails,
            starter_profiles,
            milestone_profile,
            milestone_ctx: &milestone_ctx,
            guardrail_profile,
            floors,
            effective_profile_name,
            effective_milestone,
            source: &source,
            input_format,
            upstream: &upstream,
            strict_ws_pool: opts.strict_ws_pool,
            attr_cfg: &attr_cfg,
            attr_res: &attr_res,
            backbone: &backbone,
            backbone_spec: &backbone_spec,
            backbone_metrics,
        },
        sup,
        current_spec,
        &mut notes,
    )?;
    timings.final_audit_ms = audit_outcome.duration_ms;
    current_spec = audit_outcome.spec;
    let tree_legality = audit_outcome.final_audit.tree_legality.clone();

    let written_spec_path = if let Some(ref out_path) = opts.out_spec_path {
        write_buildspec_file(&current_spec, out_path)?;
        Some(out_path.display().to_string())
    } else {
        None
    };

    timings.total_ms = total_started.elapsed().as_millis() as u64;

    Ok(OptimizeReport {
        passed: audit_outcome.passed,
        audit_passed: audit_outcome.audit_passed,
        clear_dps_floor_met: audit_outcome.clear_dps_floor_met,
        engine_unverified: audit_outcome.final_audit.engine_unverified,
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
        starter_attribute_reconciled: audit_outcome.starter_attribute_reconciled,
        final_audit: Some(audit_outcome.final_audit),
        objective: Some(audit_outcome.objective),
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
