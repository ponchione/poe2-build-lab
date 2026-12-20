use std::process::ExitCode;

use anyhow::Result;
use clap::Args;

use super::{SpecTargetArgs, StrictWsPoolArgs, emit_status};
use crate::character::resolve_spec_target;
use crate::config::WorkspacePaths;
use crate::tree::{CheckTreeCliReport, PassiveGraph, check_tree};

#[derive(Debug, Args)]
pub struct CheckTreeArgs {
    #[command(flatten)]
    pub target: SpecTargetArgs,

    /// Milestone checkpoint context (act1..act6, early-maps, endgame).
    /// Defaults to spec.meta.milestone (or endgame for raw XML / share codes).
    #[arg(long)]
    pub milestone: Option<String>,

    #[command(flatten)]
    pub strict_ws: StrictWsPoolArgs,
}

pub fn run_check_tree(
    paths: &WorkspacePaths,
    args: CheckTreeArgs,
    json_output: bool,
) -> Result<ExitCode> {
    let target = resolve_spec_target(
        paths,
        args.target.spec.as_deref(),
        args.target.char_slug.as_deref(),
    )?;
    let milestone = args.milestone.or(target.default_milestone);
    let graph = PassiveGraph::load_from_workspace(paths)?;
    let cli_report = check_tree(
        paths,
        &graph,
        &target.input,
        milestone.as_deref(),
        args.strict_ws.enabled(),
    )?;
    emit_status(
        &cli_report,
        json_output,
        cli_report.report.legal,
        print_check_tree_pretty,
    )
}

fn print_check_tree_pretty(cli: &CheckTreeCliReport) {
    let r = &cli.report;
    let badge = if r.legal { "LEGAL" } else { "ILLEGAL" };
    let asc = if r.ascendancy.is_empty() {
        "Unascended"
    } else {
        r.ascendancy.as_str()
    };
    println!(
        "poe2lab check-tree: {badge} (Level {} {} / {}, milestone={})",
        r.budget.level, r.class, asc, r.milestone
    );
    println!(
        "  input:      {} ({})",
        cli.input,
        cli.input_format.as_str()
    );
    println!(
        "  points:     total={}/{} (set0={}, ws1={}, ws2={}, ws3={}, max_ws={}, ws_cap={})",
        r.budget.total_points_used,
        r.budget.total_points_cap,
        r.budget.main_set0_used,
        r.budget.weapon_set_1_used,
        r.budget.weapon_set_2_used,
        r.budget.weapon_set_3_used,
        r.budget.max_weapon_set_used,
        r.budget.weapon_set_cap
    );
    println!(
        "  grants:     Q={}, E={}, C={}, strict_ws_pool={} (set0_cap={}), additional_ws={}",
        r.budget.quest_ws_points,
        r.budget.extra_points,
        r.budget.converted_ws_points,
        r.budget.strict_ws_pool,
        r.budget.strict_main_set0_cap,
        r.budget.additional_weapon_set
    );
    println!(
        "  ascendancy: {}/{} (free={}, multiple_choice_options={})",
        r.budget.ascendancy_points_used,
        r.budget.ascendancy_points_cap,
        r.budget.free_nodes_allocated,
        r.budget.multiple_choice_options_allocated
    );
    if r.violations.is_empty() {
        println!("  violations: none");
    } else {
        println!("  violations ({}):", r.violations.len());
        for v in &r.violations {
            let nodes_suffix = if v.node_ids.is_empty() {
                String::new()
            } else {
                format!(" nodes={:?}", v.node_ids)
            };
            println!(
                "    - [Rule {} | {}]{} {}",
                v.rule,
                v.code.as_str(),
                nodes_suffix,
                v.message
            );
        }
    }
}
