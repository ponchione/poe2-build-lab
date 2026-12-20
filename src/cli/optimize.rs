use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::Args;

use super::{SpecTargetArgs, StrictWsPoolArgs, WorkerTimeoutArgs60, emit_status, short_rev};
use crate::character::resolve_spec_target;
use crate::config::WorkspacePaths;
use crate::copilot::MetricDelta;
use crate::guardrails::FindingSeverity;
use crate::optimizer::{
    AnointMetric, AnointOptions, AscendancyMode, OptimizeOptions, OptimizeReport, SolveTreeOptions,
    SolveTreeReport, run_optimize, run_solve_tree,
};
use crate::pob::headline::ReportDetail;
use crate::tree::{PassiveGraph, WeaponSetSplitOptions};

fn parse_exploration_noise(s: &str) -> std::result::Result<f64, String> {
    let v: f64 = s
        .trim()
        .parse()
        .map_err(|e| format!("invalid exploration_noise '{s}': {e}"))?;
    if !v.is_finite() || !(0.0..=0.25).contains(&v) {
        return Err(format!(
            "invalid exploration_noise '{s}': must be finite and within 0.0..=0.25"
        ));
    }
    Ok(v)
}

#[derive(Debug, Args)]
pub struct CommonTreeOptArgs {
    #[command(flatten)]
    pub target: SpecTargetArgs,

    /// Guardrail profile (balanced, relaxed, active). Defaults to spec.meta.profile or balanced.
    #[arg(long, value_parser = ["balanced", "relaxed", "active"])]
    pub profile: Option<String>,

    /// Milestone checkpoint context (act1..act6, early-maps, endgame)
    #[arg(long)]
    pub milestone: Option<String>,

    /// Deterministic RNG seed (recorded in output)
    #[arg(long, default_value_t = 0)]
    pub seed: u64,

    /// Relative seeded exploration perturbation in [0.0, 0.25] (0.0 = pure deterministic greedy)
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true, value_parser = parse_exploration_noise)]
    pub exploration_noise: f64,

    /// Additional required passive node IDs merged with spec.tree.required (repeatable)
    #[arg(long = "required")]
    pub extra_required: Vec<u32>,

    /// Passive node IDs excluded from traversal/allocation (repeatable)
    #[arg(long = "block")]
    pub blocked_nodes: Vec<u32>,

    /// Enumerate maximal legal ascendancy allocations instead of preserving spec ascendancy nodes
    #[arg(long)]
    pub enumerate_ascendancy: bool,

    /// Include ascendancy nodes with partial/unparsed PoB2 coverage during --enumerate-ascendancy
    #[arg(long)]
    pub include_unverified_ascendancy: bool,

    /// Maximum hop-cost per greedy candidate path bundle
    #[arg(long, default_value_t = 10)]
    pub max_bundle_cost: u32,

    /// Optional cap on greedy path-bundle candidates scored per iteration
    #[arg(long)]
    pub max_candidates: Option<usize>,

    /// Optional cap on Weapon Set 0 main-tree passive points (clamped to milestone legal cap)
    #[arg(long)]
    pub max_main_points: Option<u32>,

    /// Exclude Keystones from greedy path-bundle candidates
    #[arg(long)]
    pub no_keystones: bool,

    /// Disable 1-hop small passive fallback when no notable/keystone/socket fits remaining budget
    #[arg(long)]
    pub no_small_fill: bool,

    /// Explicit benchmark rare jewel base from profiles/starter_gear.toml (ruby, emerald, sapphire)
    #[arg(long, value_parser = ["ruby", "emerald", "sapphire"])]
    pub benchmark_jewel: Option<String>,

    #[command(flatten)]
    pub strict_ws: StrictWsPoolArgs,

    /// Allow optimizing builds flagged engine_unverified by Pass 1 (exploratory override)
    #[arg(long)]
    pub allow_unverified: bool,

    /// JSON detail level for --json: full report (default) or the MCP headline
    #[arg(long, value_enum, default_value_t = ReportDetail::Full)]
    pub detail: ReportDetail,

    #[command(flatten)]
    pub timeouts: WorkerTimeoutArgs60,
}

fn ascendancy_mode(enumerate: bool) -> AscendancyMode {
    if enumerate {
        AscendancyMode::Enumerate
    } else {
        AscendancyMode::FromSpec
    }
}

#[derive(Debug, Args)]
pub struct SolveTreeArgs {
    #[command(flatten)]
    pub common: CommonTreeOptArgs,

    /// Stop after Stage 2 KMB Steiner backbone (skips greedy fill, attributes, and WS split)
    #[arg(long)]
    pub backbone_only: bool,

    /// Skip Stage 4 generic attribute solver
    #[arg(long)]
    pub skip_attributes: bool,

    /// Also run Stage 5 Weapon-Set split after attribute solving
    #[arg(long)]
    pub weapon_set_split: bool,

    /// Write the solved BuildSpec to a .toml or .json file
    #[arg(long)]
    pub out: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct OptimizeArgs {
    #[command(flatten)]
    pub common: CommonTreeOptArgs,

    /// Skip Stage 5 Weapon-Set split
    #[arg(long)]
    pub skip_weapon_set_split: bool,

    /// Maximum iterative rounds for Stage 5 Weapon-Set split
    #[arg(long, default_value_t = 6)]
    pub ws_max_rounds: usize,

    /// Maximum branch size for Stage 5 Weapon-Set split
    #[arg(long, default_value_t = 6)]
    pub ws_max_branch_size: usize,

    /// Skip Stage 6 amulet anoint proposal
    #[arg(long)]
    pub skip_anoint: bool,

    /// Ranking metric for Stage 6 amulet anoint proposal
    #[arg(long, value_enum, default_value_t = AnointMetric::FullDps)]
    pub anoint_metric: AnointMetric,

    /// Number of top anoint recommendations to return
    #[arg(long, default_value_t = 10)]
    pub anoint_top: usize,

    /// Include notables with partial/unparsed PoB2 coverage in Stage 6 anoint ranking
    #[arg(long)]
    pub include_unverified_anoints: bool,

    /// Apply the Tier-C-verified #1 anoint directly to the equipped Amulet before final audit
    #[arg(long)]
    pub apply_anoint: bool,

    /// Write the optimized BuildSpec to a .toml or .json file
    #[arg(long)]
    pub out: Option<PathBuf>,
}

pub fn run_solve_tree_cli(
    paths: &WorkspacePaths,
    args: SolveTreeArgs,
    json_output: bool,
) -> Result<ExitCode> {
    let c = args.common;
    let target = resolve_spec_target(
        paths,
        c.target.spec.as_deref(),
        c.target.char_slug.as_deref(),
    )?;
    let (boot_timeout, request_timeout) = c.timeouts.durations();
    let opts = SolveTreeOptions {
        profile: c.profile.or(target.default_profile),
        milestone: c.milestone.or(target.default_milestone),
        seed: c.seed,
        exploration_noise: c.exploration_noise,
        extra_required: c.extra_required,
        blocked_nodes: c.blocked_nodes.into_iter().collect::<BTreeSet<_>>(),
        ascendancy_mode: ascendancy_mode(c.enumerate_ascendancy),
        include_unverified_ascendancy: c.include_unverified_ascendancy,
        backbone_only: args.backbone_only,
        max_bundle_cost: c.max_bundle_cost,
        max_candidates_per_step: c.max_candidates,
        max_main_points: c.max_main_points,
        allow_keystones: !c.no_keystones,
        fill_remaining_small_nodes: !c.no_small_fill,
        benchmark_jewel: c.benchmark_jewel,
        skip_attributes: args.skip_attributes,
        run_weapon_set_split: args.weapon_set_split,
        weapon_set_split_options: WeaponSetSplitOptions::default(),
        strict_ws_pool: c.strict_ws.enabled(),
        allow_unverified: c.allow_unverified,
        out_spec_path: args.out,
    };

    let report = run_solve_tree(paths, &target.input, &opts, boot_timeout, request_timeout)?;
    let ok = report.solved && report.tree_legality.legal;
    if json_output && c.detail == ReportDetail::Headline {
        let graph = PassiveGraph::load_cached_from_workspace(paths)?;
        emit_status(&report.headline(&graph), true, ok, |_| {})
    } else {
        emit_status(&report, json_output, ok, print_solve_tree_pretty)
    }
}

pub fn run_optimize_cli(
    paths: &WorkspacePaths,
    args: OptimizeArgs,
    json_output: bool,
) -> Result<ExitCode> {
    let c = args.common;
    let target = resolve_spec_target(
        paths,
        c.target.spec.as_deref(),
        c.target.char_slug.as_deref(),
    )?;
    let (boot_timeout, request_timeout) = c.timeouts.durations();
    let strict_ws_pool = c.strict_ws.enabled();
    let opts = OptimizeOptions {
        profile: c.profile.or(target.default_profile),
        milestone: c.milestone.or(target.default_milestone),
        seed: c.seed,
        exploration_noise: c.exploration_noise,
        extra_required: c.extra_required,
        blocked_nodes: c.blocked_nodes.into_iter().collect::<BTreeSet<_>>(),
        ascendancy_mode: ascendancy_mode(c.enumerate_ascendancy),
        include_unverified_ascendancy: c.include_unverified_ascendancy,
        max_bundle_cost: c.max_bundle_cost,
        max_candidates_per_step: c.max_candidates,
        max_main_points: c.max_main_points,
        allow_keystones: !c.no_keystones,
        fill_remaining_small_nodes: !c.no_small_fill,
        benchmark_jewel: c.benchmark_jewel,
        skip_weapon_set_split: args.skip_weapon_set_split,
        weapon_set_split_options: WeaponSetSplitOptions {
            max_rounds: args.ws_max_rounds,
            max_branch_size: args.ws_max_branch_size,
            strict_ws_pool,
            ..Default::default()
        },
        skip_anoint: args.skip_anoint,
        anoint_options: AnointOptions {
            metric: args.anoint_metric,
            top_n: args.anoint_top,
            include_unverified_coverage: args.include_unverified_anoints,
            ..Default::default()
        },
        apply_top_anoint: args.apply_anoint,
        strict_ws_pool,
        allow_unverified: c.allow_unverified,
        out_spec_path: args.out,
    };

    let report = run_optimize(paths, &target.input, &opts, boot_timeout, request_timeout)?;
    if json_output && c.detail == ReportDetail::Headline {
        let graph = PassiveGraph::load_cached_from_workspace(paths)?;
        emit_status(&report.headline(&graph), true, report.passed, |_| {})
    } else {
        emit_status(&report, json_output, report.passed, print_optimize_pretty)
    }
}

fn print_solve_tree_pretty(r: &SolveTreeReport) {
    let badge = if r.aborted_reason.is_some() {
        "ABORTED"
    } else if r.solved && r.tree_legality.legal {
        "SOLVED"
    } else {
        "FAILED"
    };
    println!(
        "poe2lab solve-tree: {badge} (profile={}, milestone={}, seed={})",
        r.profile, r.milestone, r.seed
    );
    println!("  input:      {} ({})", r.input, r.input_format.as_str());
    println!(
        "  upstream:   pob2={} skilltree={}",
        short_rev(&r.upstream.pob2_rev),
        short_rev(&r.upstream.skilltree_rev)
    );
    if let Some(reason) = &r.aborted_reason {
        println!("  ABORTED:    {reason}");
        return;
    }
    if let Some(bb) = &r.backbone {
        println!(
            "  backbone:   main={} pts, asc={} pts, required_main={}, pruned={}",
            bb.main_point_cost,
            bb.ascendancy_point_cost,
            bb.required_main_terminals.len(),
            bb.pruned_redundant_count
        );
    }
    if let Some(gf) = &r.greedy_fill {
        println!(
            "  greedy:     {} -> {} pts (cap {}), steps={}, TierA={}, TierC={}, bench_jewel={} ({:?})",
            gf.initial_points_used,
            gf.final_points_used,
            gf.point_budget_cap,
            gf.steps.len(),
            gf.tier_a_evaluations,
            gf.tier_c_verifications,
            gf.benchmark_jewel_used,
            gf.benchmark_jewel_sockets
        );
        println!(
            "              BossFullDPS {:.1} -> {:.1} | TotalEHP {:.0} -> {:.0} | barrier {:.4} -> {:.4}",
            gf.initial_metrics.boss_full_dps,
            gf.final_metrics.boss_full_dps,
            gf.initial_metrics.total_ehp,
            gf.final_metrics.total_ehp,
            gf.initial_metrics.barrier_violation,
            gf.final_metrics.barrier_violation
        );
    }
    if let Some(at) = &r.attributes {
        println!(
            "  attributes: {} generic nodes -> Str/Dex/Int={:?}, changes={}, all_met={}",
            at.generic_nodes_count,
            at.final_counts,
            at.changes_made,
            at.final_deficits.all_requirements_met
        );
    }
    if let Some(ws) = &r.weapon_set_split {
        println!(
            "  ws_split:   applied={} moves={} net_dps_gain={:+.2}% (sets={:?})",
            ws.applied,
            ws.moves.len(),
            ws.total_dps_gain_pct,
            ws.active_weapon_sets
        );
    }
    let b = &r.tree_legality.budget;
    let legal = if r.tree_legality.legal {
        "LEGAL"
    } else {
        "ILLEGAL"
    };
    println!(
        "  tree:       {legal} (total={}/{}, set0={}, ws1={}, ws2={}, ws3={}, asc={}/{})",
        b.total_points_used,
        b.total_points_cap,
        b.main_set0_used,
        b.weapon_set_1_used,
        b.weapon_set_2_used,
        b.weapon_set_3_used,
        b.ascendancy_points_used,
        b.ascendancy_points_cap
    );
    if let Some(path) = &r.written_spec_path {
        println!("  written:    {path}");
    }
    println!(
        "  timings:    total={}ms (asc={}ms, steiner={}ms, greedy={}ms, attrs={}ms, ws={}ms)",
        r.timings_ms.total_ms,
        r.timings_ms.ascendancy_ms,
        r.timings_ms.steiner_backbone_ms,
        r.timings_ms.greedy_fill_ms,
        r.timings_ms.attributes_ms,
        r.timings_ms.weapon_set_split_ms
    );
}

fn print_optimize_pretty(r: &OptimizeReport) {
    let badge = if r.aborted_reason.is_some() {
        "ABORTED_UNVERIFIED"
    } else if r.passed {
        "PASS"
    } else {
        "FAIL"
    };
    println!(
        "poe2lab optimize: {badge} (profile={}, milestone={}, seed={})",
        r.profile, r.milestone, r.seed
    );
    println!("  input:      {} ({})", r.input, r.input_format.as_str());
    println!(
        "  upstream:   pob2={} skilltree={}",
        short_rev(&r.upstream.pob2_rev),
        short_rev(&r.upstream.skilltree_rev)
    );
    if let Some(reason) = &r.aborted_reason {
        println!("  ABORTED:    {reason}");
        return;
    }

    if let Some(asc) = &r.ascendancy {
        println!(
            "  stage 1:    ascendancy '{}' ({:?}) {}/{} pts (evaluated={})",
            asc.ascendancy_name.as_deref().unwrap_or("Unascended"),
            asc.mode,
            asc.points_used,
            asc.points_cap,
            asc.candidates_evaluated
        );
    }
    if let Some(bb) = &r.backbone {
        println!(
            "  stage 2:    steiner backbone main={} pts, asc={} pts, pruned={}",
            bb.main_point_cost, bb.ascendancy_point_cost, bb.pruned_redundant_count
        );
    }
    if let Some(gf) = &r.greedy_fill {
        println!(
            "  stage 3:    greedy fill {} -> {} pts (steps={}, TierA={}, TierC={}, jewel={} {:?})",
            gf.initial_points_used,
            gf.final_points_used,
            gf.steps.len(),
            gf.tier_a_evaluations,
            gf.tier_c_verifications,
            gf.benchmark_jewel_used,
            gf.benchmark_jewel_sockets
        );
    }
    if let Some(at) = &r.attributes {
        println!(
            "  stage 4:    attributes {} generic nodes -> Str/Dex/Int={:?} (changes={}, met={}, starter_reconciled={})",
            at.generic_nodes_count,
            at.final_counts,
            at.changes_made,
            at.final_deficits.all_requirements_met,
            r.starter_attribute_reconciled
        );
    }
    if let Some(ws) = &r.weapon_set_split {
        println!(
            "  stage 5:    weapon-set split applied={} moves={} net_dps={:+.2}% (sets={:?})",
            ws.applied,
            ws.moves.len(),
            ws.total_dps_gain_pct,
            ws.active_weapon_sets
        );
    }
    if let Some(an) = &r.anoint {
        if let Some(top) = an.recommendations.first() {
            println!(
                "  stage 6:    top anoint '{}' ({}) [{}] FullDPS {} (evaluated={})",
                top.name,
                top.node_id,
                top.recipe.join(" + "),
                fmt_delta_pct(&top.full_dps, 1),
                an.evaluated_count
            );
        } else {
            println!(
                "  stage 6:    anoint evaluated={} (no recommendations)",
                an.evaluated_count
            );
        }
    }
    if let Some(obj) = &r.objective {
        let gain_str = obj
            .boss_dps_gain_pct
            .map(|p| format!("{p:+.1}%"))
            .unwrap_or_else(|| "n/a".to_string());
        println!(
            "  objective:  BossFullDPS {:.1} -> {:.1} ({gain_str}) | Clear(None) {:.1} / floor {:.0} (met={}) | beats_backbone={}",
            obj.backbone_metrics.boss_full_dps,
            obj.final_metrics.boss_full_dps,
            obj.final_metrics.clear_primary_dps,
            obj.final_metrics.clear_dps_floor,
            obj.clear_dps_floor_met,
            obj.beats_backbone
        );
        let pf = |ok: bool| if ok { "PASS" } else { "FAIL" };
        let b = &r.tree_legality.budget;
        let legal = if r.tree_legality.legal {
            "LEGAL"
        } else {
            "ILLEGAL"
        };
        println!(
            "  audit:      full={} (target={}, starter={}) | tree={legal} (total={}/{}, asc={}/{})",
            pf(obj.passed_full_audit),
            pf(obj.passed_target_audit),
            pf(obj.passed_starter_audit),
            b.total_points_used,
            b.total_points_cap,
            b.ascendancy_points_used,
            b.ascendancy_points_cap
        );
    }
    if let Some(audit) = &r.final_audit {
        let errs: Vec<_> = audit
            .findings
            .iter()
            .filter(|f| f.severity == FindingSeverity::Error)
            .collect();
        if !errs.is_empty() {
            println!("  audit errors ({}):", errs.len());
            for err in errs {
                println!("    - [Pass {} | {}] {}", err.pass, err.code, err.message);
            }
        }
    }
    if let Some(path) = &r.written_spec_path {
        println!("  written:    {path}");
    }
    for note in &r.notes {
        println!("  note:       {note}");
    }
    let t = &r.timings_ms;
    println!(
        "  timings:    total={}ms (boot={}ms, pre={}ms, asc={}ms, steiner={}ms, greedy={}ms, attrs={}ms, ws={}ms, anoint={}ms, audit={}ms)",
        t.total_ms,
        t.worker_boot_ms,
        t.preflight_ms,
        t.ascendancy_ms,
        t.steiner_backbone_ms,
        t.greedy_fill_ms,
        t.attributes_ms,
        t.weapon_set_split_ms,
        t.anoint_ms,
        t.final_audit_ms
    );
}

pub(super) fn fmt_delta_pct(m: &MetricDelta, decimals: usize) -> String {
    if m.candidate.is_infinite() {
        return "inf".to_string();
    }
    match m.pct {
        Some(pct) => format!("{:+.decimals$} ({:+.1}%)", m.delta, pct),
        None => format!("{:+.decimals$}", m.delta),
    }
}
