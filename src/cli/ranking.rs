use std::process::ExitCode;

use anyhow::Result;
use clap::Args;

use super::optimize::fmt_delta_pct;
use super::{SpecTargetArgs, WorkerTimeoutArgs60, emit, short_rev};
use crate::character::resolve_spec_target;
use crate::config::WorkspacePaths;
use crate::optimizer::{
    SensitivityOptions, SensitivityServiceReport, SensitivitySortBy, SupportRankMetric,
    SupportRankOptions, SupportsServiceReport, run_sensitivity_service, run_supports_service,
};
use crate::pob::headline::ReportDetail;

#[derive(Debug, Args)]
pub struct SupportsArgs {
    #[command(flatten)]
    pub target: SpecTargetArgs,

    /// 1-based socket group index in spec.skills to rank supports for
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    pub group: u32,

    /// Optional 1-based gem index inside the socket group to replace (default: append new slot)
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub replace_gem: Option<u32>,

    /// Optional 1-based stat set index for multi-part active skills (e.g. 1=Arrow, 2=Poison Burst)
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub stat_set: Option<u32>,

    /// Milestone checkpoint context (act1..act6, early-maps, endgame)
    #[arg(long)]
    pub milestone: Option<String>,

    /// Weapon set to evaluate (1, 2, or 3; defaults to the socket group's first bound set)
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=3))]
    pub weapon_set: Option<u8>,

    /// Primary DPS metric used to rank candidate supports
    #[arg(long, value_enum, default_value_t = SupportRankMetric::CombinedDps)]
    pub metric: SupportRankMetric,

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

    /// JSON detail level for --json: full report (default) or the MCP headline
    #[arg(long, value_enum, default_value_t = ReportDetail::Full)]
    pub detail: ReportDetail,

    #[command(flatten)]
    pub timeouts: WorkerTimeoutArgs60,
}

#[derive(Debug, Args)]
pub struct SensitivityArgs {
    #[command(flatten)]
    pub target: SpecTargetArgs,

    /// Milestone checkpoint context (act1..act6, early-maps, endgame)
    #[arg(long)]
    pub milestone: Option<String>,

    /// Weapon set to evaluate (1, 2, or 3; defaults to spec.character.weapon_set)
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=3))]
    pub weapon_set: Option<u8>,

    /// 1-based main socket group index (defaults to primary combat group for the weapon set)
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub group: Option<u32>,

    /// Primary sort order for sensitivity probes
    #[arg(long, value_enum, default_value_t = SensitivitySortBy::Combined)]
    pub sort: SensitivitySortBy,

    /// Score against CombinedDPS instead of build-wide FullDPS
    #[arg(long)]
    pub no_full_dps: bool,

    /// JSON detail level for --json: full report (default) or the MCP headline
    #[arg(long, value_enum, default_value_t = ReportDetail::Full)]
    pub detail: ReportDetail,

    #[command(flatten)]
    pub timeouts: WorkerTimeoutArgs60,
}

pub fn run_supports_cli(
    paths: &WorkspacePaths,
    args: SupportsArgs,
    json_output: bool,
) -> Result<ExitCode> {
    let target = resolve_spec_target(
        paths,
        args.target.spec.as_deref(),
        args.target.char_slug.as_deref(),
    )?;
    let (boot_timeout, request_timeout) = args.timeouts.durations();
    let opts = SupportRankOptions {
        milestone: args.milestone.or(target.default_milestone),
        group_index: args.group as usize,
        replace_gem_index: args.replace_gem.map(|v| v as usize),
        stat_set: args.stat_set,
        weapon_set: args.weapon_set,
        metric: args.metric,
        top_n: args.top,
        candidate_support_ids: (!args.candidate_supports.is_empty())
            .then_some(args.candidate_supports),
        skip_same_family: !args.include_same_family,
        exclude_conditional: args.exclude_conditional,
        exclude_unverified_coverage: args.exclude_unverified,
        level: args.level,
        quality: args.quality,
    };

    let report = run_supports_service(paths, &target.input, &opts, boot_timeout, request_timeout)?;
    if json_output && args.detail == ReportDetail::Headline {
        emit(&report.headline(), true, |_| {})?;
    } else {
        emit(&report, json_output, print_supports_pretty)?;
    }
    Ok(ExitCode::SUCCESS)
}

pub fn run_sensitivity_cli(
    paths: &WorkspacePaths,
    args: SensitivityArgs,
    json_output: bool,
) -> Result<ExitCode> {
    let target = resolve_spec_target(
        paths,
        args.target.spec.as_deref(),
        args.target.char_slug.as_deref(),
    )?;
    let (boot_timeout, request_timeout) = args.timeouts.durations();
    let opts = SensitivityOptions {
        milestone: args.milestone.or(target.default_milestone),
        weapon_set: args.weapon_set,
        main_socket_group: args.group.map(|v| v as usize),
        use_full_dps: !args.no_full_dps,
        sort_by: args.sort,
        probes: None,
        plan: None,
    };

    let report =
        run_sensitivity_service(paths, &target.input, &opts, boot_timeout, request_timeout)?;
    if json_output && args.detail == ReportDetail::Headline {
        emit(&report.headline(), true, |_| {})?;
    } else {
        emit(&report, json_output, print_sensitivity_pretty)?;
    }
    Ok(ExitCode::SUCCESS)
}

fn print_supports_pretty(r: &SupportsServiceReport) {
    let rep = &r.report;
    let ss_tag = rep
        .active_stat_set_label
        .as_deref()
        .map(|l| format!(", stat_set={} ({l})", rep.active_stat_set_index))
        .unwrap_or_default();
    println!(
        "poe2lab supports: group {} ({}) on WS{} [milestone={}, metric={:?}{ss_tag}]",
        rep.group_index,
        rep.group_label.as_deref().unwrap_or("unnamed"),
        rep.weapon_set,
        rep.milestone,
        rep.metric
    );
    if rep.available_stat_sets.len() > 1 {
        let choices: Vec<String> = rep
            .available_stat_sets
            .iter()
            .map(|s| format!("{}:{}", s.index, s.label))
            .collect();
        println!("  stat_sets:  {}", choices.join(", "));
    }
    println!("  input:      {} ({})", r.input, r.input_format.as_str());
    println!(
        "  upstream:   pob2={} skilltree={} ({}ms)",
        short_rev(&r.upstream.pob2_rev),
        short_rev(&r.upstream.skilltree_rev),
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
        let flags: Vec<&str> = [
            (s.conditional_padding, "CONDITIONAL"),
            (!s.attributes_met_after, "ATTR_UNMET"),
            (!s.spirit_non_negative_after, "SPIRIT_NEG"),
            (!s.unsupported_lines.is_empty(), "UNVERIFIED_LINES"),
        ]
        .into_iter()
        .filter_map(|(on, label)| on.then_some(label))
        .collect();
        let flag_str = if flags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", flags.join(", "))
        };
        println!(
            "    #{:<2} {:<30} CombDPS {} | FullDPS {} | Spirit {:+.0} | Mana/s {:+.1}{flag_str}",
            s.rank,
            s.name,
            fmt_delta_pct(&s.combined_dps, 1),
            fmt_delta_pct(&s.full_dps, 1),
            s.spirit_cost_delta,
            s.mana_per_second_cost.delta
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
        short_rev(&r.upstream.pob2_rev),
        short_rev(&r.upstream.skilltree_rev),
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
    let parse_tag = |ok| if ok { "" } else { " [UNPARSED]" };
    for p in &rep.probes {
        println!(
            "    #{:<2} {:<36} DPS {:+6.2}% | EHP {:+6.2}% | PhysMH {:+6.2}% | weight {:6.2}{}",
            p.rank,
            p.label,
            p.dps_gain_pct,
            p.ehp_gain_pct,
            p.phys_max_hit_gain_pct,
            p.composite_weight,
            parse_tag(p.probe_parsed_cleanly)
        );
    }
}
