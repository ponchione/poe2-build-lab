use std::process::ExitCode;

use anyhow::Result;
use clap::Args;

use super::{WorkerTimeoutArgs, emit, short_rev};
use crate::character::resolve_spec_target;
use crate::config::WorkspacePaths;
use crate::eval::{EvalOptions, EvalReport, evaluate_input};
use crate::pob::headline::ReportDetail;

#[derive(Debug, Args)]
pub struct EvalArgs {
    /// Build input: path to spec.toml / spec.json / PoB2 .xml, or a PoB2 share code
    /// (omit to use --char, POE2LAB_CHAR, or builds/.active)
    pub input: Option<String>,

    /// Character profile slug to resolve (overrides POE2LAB_CHAR and builds/.active)
    #[arg(long = "char")]
    pub char_slug: Option<String>,

    /// Milestone checkpoint context (act1..act6, early-maps, endgame)
    #[arg(long)]
    pub milestone: Option<String>,

    /// Weapon set to evaluate (1, 2, or 3)
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=3))]
    pub weapon_set: Option<u8>,

    /// 1-based main socket group index to evaluate
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub main_socket_group: Option<u32>,

    /// JSON detail level for --json: full report (default) or the MCP headline
    #[arg(long, value_enum, default_value_t = ReportDetail::Full)]
    pub detail: ReportDetail,

    #[command(flatten)]
    pub timeouts: WorkerTimeoutArgs,
}

pub fn run(paths: &WorkspacePaths, args: EvalArgs, json_output: bool) -> Result<ExitCode> {
    let target = resolve_spec_target(paths, args.input.as_deref(), args.char_slug.as_deref())?;
    let (boot_timeout, request_timeout) = args.timeouts.durations();
    let opts = EvalOptions {
        milestone: args.milestone.or(target.default_milestone),
        weapon_set: args.weapon_set,
        main_socket_group: args.main_socket_group.map(|v| v as usize),
    };
    let report = evaluate_input(paths, &target.input, &opts, boot_timeout, request_timeout)?;
    if json_output && args.detail == ReportDetail::Headline {
        emit(&report.headline(&[]), true, |_| {})?;
    } else {
        emit(&report, json_output, print_eval_pretty)?;
    }
    Ok(ExitCode::SUCCESS)
}

fn print_eval_pretty(r: &EvalReport) {
    let asc = if r.character.ascend_name.is_empty() || r.character.ascend_name == "None" {
        "Unascended".to_string()
    } else {
        format!(
            "{} ({})",
            r.character.ascend_name, r.character.ascend_internal_id
        )
    };
    println!(
        "poe2lab eval: Level {} {} / {}",
        r.character.level, r.character.class_name, asc
    );
    println!(
        "  input:      {} ({}, milestone={})",
        r.input,
        r.input_format.as_str(),
        r.milestone.as_deref().unwrap_or("raw")
    );
    println!(
        "  upstream:   pob2={} skilltree={} (tree={}, pob2={})",
        short_rev(&r.upstream.pob2_rev),
        short_rev(&r.upstream.skilltree_rev),
        r.worker.tree_version,
        r.worker.pob2_version
    );
    println!(
        "  context:    weapon_set={} main_socket_group={} (load={}ms, eval={}ms)",
        r.weapon_set, r.main_socket_group, r.timings_ms.load_ms, r.timings_ms.eval_ms
    );

    let full_dps = r.get_f64("FullDPS").unwrap_or(0.0);
    let combined_dps = r.get_f64("CombinedDPS").unwrap_or(0.0);
    let total_dps = r.get_f64("TotalDPS").unwrap_or(0.0);
    let life = r.get_f64("Life").unwrap_or(0.0);
    let es = r.get_f64("EnergyShield").unwrap_or(0.0);
    let mana = r.get_f64("Mana").unwrap_or(0.0);
    let spirit_unres = r.get_f64("SpiritUnreserved").unwrap_or(0.0);
    let ehp = r.get_f64("TotalEHP").unwrap_or(0.0);
    let phys_max = r.get_f64("PhysicalMaximumHitTaken").unwrap_or(0.0);
    let fire_max = r.get_f64("FireMaximumHitTaken").unwrap_or(0.0);
    let cold_max = r.get_f64("ColdMaximumHitTaken").unwrap_or(0.0);
    let light_max = r.get_f64("LightningMaximumHitTaken").unwrap_or(0.0);
    let chaos_max = r.get_f64("ChaosMaximumHitTaken").unwrap_or(0.0);
    let fire_res = r.get_f64("FireResist").unwrap_or(0.0);
    let cold_res = r.get_f64("ColdResist").unwrap_or(0.0);
    let light_res = r.get_f64("LightningResist").unwrap_or(0.0);
    let chaos_res = r.get_f64("ChaosResist").unwrap_or(0.0);

    println!(
        "  offence:    FullDPS={full_dps:.1} CombinedDPS={combined_dps:.1} TotalDPS={total_dps:.1}"
    );
    println!(
        "  pools:      Life={life:.0} ES={es:.0} Mana={mana:.0} SpiritUnreserved={spirit_unres:.0}"
    );
    println!(
        "  defence:    TotalEHP={ehp:.0} MaxHit(P/F/C/L/Ch)={phys_max:.0}/{fire_max:.0}/{cold_max:.0}/{light_max:.0}/{chaos_max:.0}"
    );
    println!(
        "  resists:    Fire={fire_res:.0}% Cold={cold_res:.0}% Lightning={light_res:.0}% Chaos={chaos_res:.0}%"
    );
    println!(
        "  coverage:   passives={}/{} issues, items={}/{} issues, gems={}/{} issues",
        r.coverage.passives.len(),
        r.coverage.total_passives,
        r.coverage.items.len(),
        r.coverage.total_items,
        r.coverage.gems.len(),
        r.coverage.total_gems,
    );
    if !r.warnings.is_empty() {
        for warn in &r.warnings {
            println!("  warning:    {warn}");
        }
    }
}
