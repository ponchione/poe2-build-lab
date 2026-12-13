use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::{Args, ValueEnum};

use crate::character::resolve_spec_target;
use crate::config::WorkspacePaths;
use crate::copilot::MetricDelta;
use crate::guardrails::FindingSeverity;
use crate::optimizer::{
    AnointMetric, AnointOptions, AscendancyMode, OptimizeOptions, OptimizeReport,
    SensitivityOptions, SensitivityServiceReport, SensitivitySortBy, SolveTreeOptions,
    SolveTreeReport, SupportRankMetric, SupportRankOptions, SupportsServiceReport, run_optimize,
    run_sensitivity_service, run_solve_tree, run_supports_service,
};
use crate::tree::WeaponSetSplitOptions;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliAnointMetric {
    FullDps,
    CombinedDps,
    TotalEhp,
    Balanced,
}

impl From<CliAnointMetric> for AnointMetric {
    fn from(value: CliAnointMetric) -> Self {
        match value {
            CliAnointMetric::FullDps => Self::FullDps,
            CliAnointMetric::CombinedDps => Self::CombinedDps,
            CliAnointMetric::TotalEhp => Self::TotalEhp,
            CliAnointMetric::Balanced => Self::Balanced,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
#[allow(clippy::enum_variant_names)]
pub enum CliSupportMetric {
    CombinedDps,
    FullDps,
    TotalDps,
    TotalDotDps,
}

impl From<CliSupportMetric> for SupportRankMetric {
    fn from(value: CliSupportMetric) -> Self {
        match value {
            CliSupportMetric::CombinedDps => Self::CombinedDps,
            CliSupportMetric::FullDps => Self::FullDps,
            CliSupportMetric::TotalDps => Self::TotalDps,
            CliSupportMetric::TotalDotDps => Self::TotalDotDps,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliSensitivitySort {
    Combined,
    Offence,
    Defence,
}

impl From<CliSensitivitySort> for SensitivitySortBy {
    fn from(value: CliSensitivitySort) -> Self {
        match value {
            CliSensitivitySort::Combined => Self::Combined,
            CliSensitivitySort::Offence => Self::Offence,
            CliSensitivitySort::Defence => Self::Defence,
        }
    }
}

pub fn parse_exploration_noise(s: &str) -> std::result::Result<f64, String> {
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
pub struct SolveTreeArgs {
    /// Build input: path to spec.toml / spec.json / PoB2 .xml, or a PoB2 share code
    /// (omit to use --char, POE2LAB_CHAR, or builds/.active)
    pub spec: Option<String>,

    /// Character profile slug to resolve (overrides POE2LAB_CHAR and builds/.active)
    #[arg(long = "char")]
    pub char_slug: Option<String>,

    /// Guardrail profile (balanced, relaxed, active). Defaults to spec.meta.profile or balanced.
    #[arg(long, value_parser = ["balanced", "relaxed", "active"])]
    pub profile: Option<String>,

    /// Milestone checkpoint context (act1, act3, act6, early-maps, endgame)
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

    /// Stop after Stage 2 KMB Steiner backbone (skips greedy fill, attributes, and WS split)
    #[arg(long)]
    pub backbone_only: bool,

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

    /// Skip Stage 4 generic attribute solver
    #[arg(long)]
    pub skip_attributes: bool,

    /// Also run Stage 5 Weapon-Set split after attribute solving
    #[arg(long)]
    pub weapon_set_split: bool,

    /// Opt in to §6.4 Rule 3 strict_ws_pool check (m <= level - 1 + E; default: off)
    #[arg(long, conflicts_with = "no_strict_ws_pool")]
    pub strict_ws_pool: bool,

    /// Disable §6.4 Rule 3 strict_ws_pool check (default; kept for backwards compatibility)
    #[arg(long, conflicts_with = "strict_ws_pool")]
    pub no_strict_ws_pool: bool,

    /// Allow optimizing builds flagged engine_unverified by Pass 1 (exploratory override)
    #[arg(long)]
    pub allow_unverified: bool,

    /// Write the solved BuildSpec to a .toml or .json file
    #[arg(long)]
    pub out: Option<PathBuf>,

    /// Timeout in seconds waiting for worker boot
    #[arg(long, default_value_t = 30)]
    pub boot_timeout_secs: u64,

    /// Timeout in seconds per worker RPC request
    #[arg(long, default_value_t = 60)]
    pub request_timeout_secs: u64,
}

#[derive(Debug, Args)]
pub struct OptimizeArgs {
    /// Build input: path to spec.toml / spec.json / PoB2 .xml, or a PoB2 share code
    /// (omit to use --char, POE2LAB_CHAR, or builds/.active)
    pub spec: Option<String>,

    /// Character profile slug to resolve (overrides POE2LAB_CHAR and builds/.active)
    #[arg(long = "char")]
    pub char_slug: Option<String>,

    /// Deterministic RNG seed (recorded in output)
    #[arg(long, default_value_t = 0)]
    pub seed: u64,

    /// Milestone checkpoint context (act1, act3, act6, early-maps, endgame)
    #[arg(long)]
    pub milestone: Option<String>,

    /// Guardrail profile (balanced, relaxed, active). Defaults to spec.meta.profile or balanced.
    #[arg(long, value_parser = ["balanced", "relaxed", "active"])]
    pub profile: Option<String>,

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
    #[arg(long, value_enum, default_value_t = CliAnointMetric::FullDps)]
    pub anoint_metric: CliAnointMetric,

    /// Number of top anoint recommendations to return
    #[arg(long, default_value_t = 10)]
    pub anoint_top: usize,

    /// Include notables with partial/unparsed PoB2 coverage in Stage 6 anoint ranking
    #[arg(long)]
    pub include_unverified_anoints: bool,

    /// Apply the Tier-C-verified #1 anoint directly to the equipped Amulet before final audit
    #[arg(long)]
    pub apply_anoint: bool,

    /// Opt in to §6.4 Rule 3 strict_ws_pool check (m <= level - 1 + E; default: off)
    #[arg(long, conflicts_with = "no_strict_ws_pool")]
    pub strict_ws_pool: bool,

    /// Disable §6.4 Rule 3 strict_ws_pool check (default; kept for backwards compatibility)
    #[arg(long, conflicts_with = "strict_ws_pool")]
    pub no_strict_ws_pool: bool,

    /// Allow optimizing builds flagged engine_unverified by Pass 1 (exploratory override)
    #[arg(long)]
    pub allow_unverified: bool,

    /// Write the optimized BuildSpec to a .toml or .json file
    #[arg(long)]
    pub out: Option<PathBuf>,

    /// Timeout in seconds waiting for worker boot
    #[arg(long, default_value_t = 30)]
    pub boot_timeout_secs: u64,

    /// Timeout in seconds per worker RPC request
    #[arg(long, default_value_t = 60)]
    pub request_timeout_secs: u64,
}

#[derive(Debug, Args)]
pub struct SupportsArgs {
    /// Build input: path to spec.toml / spec.json / PoB2 .xml, or a PoB2 share code
    /// (omit to use --char, POE2LAB_CHAR, or builds/.active)
    pub spec: Option<String>,

    /// Character profile slug to resolve (overrides POE2LAB_CHAR and builds/.active)
    #[arg(long = "char")]
    pub char_slug: Option<String>,

    /// 1-based socket group index in spec.skills to rank supports for
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    pub group: u32,

    /// Optional 1-based gem index inside the socket group to replace (default: append new slot)
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub replace_gem: Option<u32>,

    /// Milestone checkpoint context (act1, act3, act6, early-maps, endgame)
    #[arg(long)]
    pub milestone: Option<String>,

    /// Weapon set to evaluate (1, 2, or 3; defaults to the socket group's first bound set)
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=3))]
    pub weapon_set: Option<u8>,

    /// Primary DPS metric used to rank candidate supports
    #[arg(long, value_enum, default_value_t = CliSupportMetric::CombinedDps)]
    pub metric: CliSupportMetric,

    /// Maximum number of ranked supports returned (0 = return all evaluated)
    #[arg(long, default_value_t = 25)]
    pub top: usize,

    /// Restrict evaluation to specific support gameId(s) (repeatable)
    #[arg(long = "support")]
    pub candidate_supports: Vec<String>,

    /// Include supports already in the group or sharing a gem_family with an existing support
    #[arg(long)]
    pub include_same_family: bool,

    /// Exclude conditional-padding supports instead of merely flagging them
    #[arg(long)]
    pub exclude_conditional: bool,

    /// Exclude supports with unsupported stat lines in PoB2 coverage
    #[arg(long)]
    pub exclude_unverified: bool,

    /// Override support gem level (defaults to each support's natural_max_level)
    #[arg(long)]
    pub level: Option<u32>,

    /// Support gem quality
    #[arg(long, default_value_t = 0)]
    pub quality: u32,

    /// Timeout in seconds waiting for worker boot
    #[arg(long, default_value_t = 30)]
    pub boot_timeout_secs: u64,

    /// Timeout in seconds per worker RPC request
    #[arg(long, default_value_t = 60)]
    pub request_timeout_secs: u64,
}

#[derive(Debug, Args)]
pub struct SensitivityArgs {
    /// Build input: path to spec.toml / spec.json / PoB2 .xml, or a PoB2 share code
    /// (omit to use --char, POE2LAB_CHAR, or builds/.active)
    pub spec: Option<String>,

    /// Character profile slug to resolve (overrides POE2LAB_CHAR and builds/.active)
    #[arg(long = "char")]
    pub char_slug: Option<String>,

    /// Milestone checkpoint context (act1, act3, act6, early-maps, endgame)
    #[arg(long)]
    pub milestone: Option<String>,

    /// Weapon set to evaluate (1, 2, or 3; defaults to spec.character.weapon_set)
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=3))]
    pub weapon_set: Option<u8>,

    /// 1-based main socket group index (defaults to primary combat group for the weapon set)
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub group: Option<u32>,

    /// Primary sort order for sensitivity probes
    #[arg(long, value_enum, default_value_t = CliSensitivitySort::Combined)]
    pub sort: CliSensitivitySort,

    /// Score against CombinedDPS instead of build-wide FullDPS
    #[arg(long)]
    pub no_full_dps: bool,

    /// Timeout in seconds waiting for worker boot
    #[arg(long, default_value_t = 30)]
    pub boot_timeout_secs: u64,

    /// Timeout in seconds per worker RPC request
    #[arg(long, default_value_t = 60)]
    pub request_timeout_secs: u64,
}

pub fn run_solve_tree_cli(
    paths: &WorkspacePaths,
    args: SolveTreeArgs,
    json_output: bool,
) -> Result<ExitCode> {
    let target = resolve_spec_target(paths, args.spec.as_deref(), args.char_slug.as_deref())?;
    let opts = SolveTreeOptions {
        profile: args.profile.or(target.default_profile),
        milestone: args.milestone.or(target.default_milestone),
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
        allow_keystones: !args.no_keystones,
        fill_remaining_small_nodes: !args.no_small_fill,
        benchmark_jewel: args.benchmark_jewel,
        skip_attributes: args.skip_attributes,
        run_weapon_set_split: args.weapon_set_split,
        weapon_set_split_options: WeaponSetSplitOptions::default(),
        strict_ws_pool: args.strict_ws_pool && !args.no_strict_ws_pool,
        allow_unverified: args.allow_unverified,
        out_spec_path: args.out,
    };

    let report = run_solve_tree(
        paths,
        &target.input,
        &opts,
        Duration::from_secs(args.boot_timeout_secs),
        Duration::from_secs(args.request_timeout_secs),
    )?;

    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_solve_tree_pretty(&report);
    }

    if report.solved && report.tree_legality.legal {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}

pub fn run_optimize_cli(
    paths: &WorkspacePaths,
    args: OptimizeArgs,
    json_output: bool,
) -> Result<ExitCode> {
    let target = resolve_spec_target(paths, args.spec.as_deref(), args.char_slug.as_deref())?;
    let strict_ws_pool = args.strict_ws_pool && !args.no_strict_ws_pool;
    let ws_opts = WeaponSetSplitOptions {
        max_rounds: args.ws_max_rounds,
        max_branch_size: args.ws_max_branch_size,
        strict_ws_pool,
        ..Default::default()
    };
    let anoint_opts = AnointOptions {
        metric: args.anoint_metric.into(),
        top_n: args.anoint_top,
        include_unverified_coverage: args.include_unverified_anoints,
        ..Default::default()
    };

    let opts = OptimizeOptions {
        profile: args.profile.or(target.default_profile),
        milestone: args.milestone.or(target.default_milestone),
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
        allow_keystones: !args.no_keystones,
        fill_remaining_small_nodes: !args.no_small_fill,
        benchmark_jewel: args.benchmark_jewel,
        skip_weapon_set_split: args.skip_weapon_set_split,
        weapon_set_split_options: ws_opts,
        skip_anoint: args.skip_anoint,
        anoint_options: anoint_opts,
        apply_top_anoint: args.apply_anoint,
        strict_ws_pool,
        allow_unverified: args.allow_unverified,
        out_spec_path: args.out,
    };

    let report = run_optimize(
        paths,
        &target.input,
        &opts,
        Duration::from_secs(args.boot_timeout_secs),
        Duration::from_secs(args.request_timeout_secs),
    )?;

    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_optimize_pretty(&report);
    }

    if report.passed {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}

pub fn run_supports_cli(
    paths: &WorkspacePaths,
    args: SupportsArgs,
    json_output: bool,
) -> Result<ExitCode> {
    let target = resolve_spec_target(paths, args.spec.as_deref(), args.char_slug.as_deref())?;
    let opts = SupportRankOptions {
        milestone: args.milestone.or(target.default_milestone),
        group_index: args.group as usize,
        replace_gem_index: args.replace_gem.map(|v| v as usize),
        weapon_set: args.weapon_set,
        metric: args.metric.into(),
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

    let report = run_supports_service(
        paths,
        &target.input,
        &opts,
        Duration::from_secs(args.boot_timeout_secs),
        Duration::from_secs(args.request_timeout_secs),
    )?;

    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_supports_pretty(&report);
    }

    Ok(ExitCode::SUCCESS)
}

pub fn run_sensitivity_cli(
    paths: &WorkspacePaths,
    args: SensitivityArgs,
    json_output: bool,
) -> Result<ExitCode> {
    let target = resolve_spec_target(paths, args.spec.as_deref(), args.char_slug.as_deref())?;
    let opts = SensitivityOptions {
        milestone: args.milestone.or(target.default_milestone),
        weapon_set: args.weapon_set,
        main_socket_group: args.group.map(|v| v as usize),
        use_full_dps: !args.no_full_dps,
        sort_by: args.sort.into(),
        probes: None,
    };

    let report = run_sensitivity_service(
        paths,
        &target.input,
        &opts,
        Duration::from_secs(args.boot_timeout_secs),
        Duration::from_secs(args.request_timeout_secs),
    )?;

    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_sensitivity_pretty(&report);
    }

    Ok(ExitCode::SUCCESS)
}

// ---------------------------------------------------------------------------
// Pretty printers
// ---------------------------------------------------------------------------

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
        &r.upstream.pob2_rev[..r.upstream.pob2_rev.len().min(12)],
        &r.upstream.skilltree_rev[..r.upstream.skilltree_rev.len().min(12)]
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
    println!(
        "  tree:       {} (total={}/{}, set0={}, ws1={}, ws2={}, ws3={}, asc={}/{})",
        if r.tree_legality.legal { "LEGAL" } else { "ILLEGAL" },
        r.tree_legality.budget.total_points_used,
        r.tree_legality.budget.total_points_cap,
        r.tree_legality.budget.main_set0_used,
        r.tree_legality.budget.weapon_set_1_used,
        r.tree_legality.budget.weapon_set_2_used,
        r.tree_legality.budget.weapon_set_3_used,
        r.tree_legality.budget.ascendancy_points_used,
        r.tree_legality.budget.ascendancy_points_cap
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
        &r.upstream.pob2_rev[..r.upstream.pob2_rev.len().min(12)],
        &r.upstream.skilltree_rev[..r.upstream.skilltree_rev.len().min(12)]
    );
    if let Some(reason) = &r.aborted_reason {
        println!("  ABORTED:    {reason}");
        return;
    }

    if let Some(asc) = &r.ascendancy {
        println!(
            "  stage 1:    ascendancy '{}' ({:?}) {}/{} pts (evaluated={})",
            asc.ascendancy_name
                .as_deref()
                .unwrap_or("Unascended"),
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
            println!("  stage 6:    anoint evaluated={} (no recommendations)", an.evaluated_count);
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
        println!(
            "  audit:      full={} (target={}, starter={}) | tree={} (total={}/{}, asc={}/{})",
            if obj.passed_full_audit { "PASS" } else { "FAIL" },
            if obj.passed_target_audit { "PASS" } else { "FAIL" },
            if obj.passed_starter_audit { "PASS" } else { "FAIL" },
            if r.tree_legality.legal { "LEGAL" } else { "ILLEGAL" },
            r.tree_legality.budget.total_points_used,
            r.tree_legality.budget.total_points_cap,
            r.tree_legality.budget.ascendancy_points_used,
            r.tree_legality.budget.ascendancy_points_cap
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
    println!(
        "  timings:    total={}ms (boot={}ms, pre={}ms, asc={}ms, steiner={}ms, greedy={}ms, attrs={}ms, ws={}ms, anoint={}ms, audit={}ms)",
        r.timings_ms.total_ms,
        r.timings_ms.worker_boot_ms,
        r.timings_ms.preflight_ms,
        r.timings_ms.ascendancy_ms,
        r.timings_ms.steiner_backbone_ms,
        r.timings_ms.greedy_fill_ms,
        r.timings_ms.attributes_ms,
        r.timings_ms.weapon_set_split_ms,
        r.timings_ms.anoint_ms,
        r.timings_ms.final_audit_ms
    );
}

fn print_supports_pretty(r: &SupportsServiceReport) {
    let rep = &r.report;
    println!(
        "poe2lab supports: group {} ({}) on WS{} [milestone={}, metric={:?}]",
        rep.group_index,
        rep.group_label.as_deref().unwrap_or("unnamed"),
        rep.weapon_set,
        rep.milestone,
        rep.metric
    );
    println!("  input:      {} ({})", r.input, r.input_format.as_str());
    println!(
        "  upstream:   pob2={} skilltree={} ({}ms)",
        &r.upstream.pob2_rev[..r.upstream.pob2_rev.len().min(12)],
        &r.upstream.skilltree_rev[..r.upstream.skilltree_rev.len().min(12)],
        r.duration_ms
    );
    println!(
        "  scanned:    {} compatible / {} total DB supports (evaluated={}, skipped_errors={})",
        rep.compatible_count,
        rep.total_supports_in_db,
        rep.evaluated_count,
        rep.skipped_errors.len()
    );
    println!(
        "  baseline:   CombinedDPS={:.1} FullDPS={:.1} SpiritUnreserved={:.0} ManaCost/s={:.1}",
        rep.baseline_combined_dps,
        rep.baseline_full_dps,
        rep.baseline_spirit_unreserved,
        rep.baseline_mana_per_second_cost
    );
    println!("  top supports ({}):", rep.rankings.len());
    for s in &rep.rankings {
        let mut flags = Vec::new();
        if s.conditional_padding {
            flags.push("CONDITIONAL");
        }
        if !s.attributes_met_after {
            flags.push("ATTR_UNMET");
        }
        if !s.spirit_non_negative_after {
            flags.push("SPIRIT_NEG");
        }
        if !s.unsupported_lines.is_empty() {
            flags.push("UNVERIFIED_LINES");
        }
        let flag_str = if flags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", flags.join(", "))
        };
        println!(
            "    #{:<2} {:<30} CombDPS {} | FullDPS {} | Spirit {:+.0} | Mana/s {:+.1}{}",
            s.rank,
            s.name,
            fmt_delta_pct(&s.combined_dps, 1),
            fmt_delta_pct(&s.full_dps, 1),
            s.spirit_cost_delta,
            s.mana_per_second_cost.delta,
            flag_str
        );
    }
}

fn print_sensitivity_pretty(r: &SensitivityServiceReport) {
    let rep = &r.report;
    println!(
        "poe2lab sensitivity: WS{} group {} [milestone={}, sort={:?}, carrier={} (empty={})]",
        rep.weapon_set,
        rep.main_socket_group,
        rep.milestone,
        rep.sort_by,
        rep.carrier_slot,
        rep.carrier_was_empty
    );
    println!("  input:      {} ({})", r.input, r.input_format.as_str());
    println!(
        "  upstream:   pob2={} skilltree={} ({}ms, all_parsed={})",
        &r.upstream.pob2_rev[..r.upstream.pob2_rev.len().min(12)],
        &r.upstream.skilltree_rev[..r.upstream.skilltree_rev.len().min(12)],
        r.duration_ms,
        rep.all_probes_parsed_cleanly
    );
    println!(
        "  baseline:   FullDPS={:.1} CombinedDPS={:.1} TotalEHP={:.0} PhysMaxHit={:.0}",
        rep.baseline_full_dps,
        rep.baseline_combined_dps,
        rep.baseline_total_ehp,
        rep.baseline_phys_max_hit
    );
    println!("  probes ({}):", rep.probes.len());
    for p in &rep.probes {
        let parse_tag = if p.probe_parsed_cleanly {
            ""
        } else {
            " [UNPARSED]"
        };
        println!(
            "    #{:<2} {:<36} DPS {:+6.2}% | EHP {:+6.2}% | PhysMH {:+6.2}% | weight {:6.2}{}",
            p.rank,
            p.label,
            p.dps_gain_pct,
            p.ehp_gain_pct,
            p.phys_max_hit_gain_pct,
            p.composite_weight,
            parse_tag
        );
    }
}

fn fmt_delta_pct(m: &MetricDelta, decimals: usize) -> String {
    if m.candidate.is_infinite() {
        return "inf".to_string();
    }
    match m.pct {
        Some(pct) => format!("{:+.decimals$} ({:+.1}%)", m.delta, pct),
        None => format!("{:+.decimals$}", m.delta),
    }
}
