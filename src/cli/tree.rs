use std::process::ExitCode;

use anyhow::Result;
use clap::Args;

use crate::character::resolve_spec_target;
use crate::config::WorkspacePaths;
use crate::tree::{PassiveGraph, check_tree};

pub use crate::tree::CheckTreeCliReport;

#[derive(Debug, Args)]
pub struct CheckTreeArgs {
    /// Build input: path to spec.toml / spec.json / PoB2 .xml, or a PoB2 share code
    /// (omit to use --char, POE2LAB_CHAR, or builds/.active)
    pub spec: Option<String>,

    /// Character profile slug to resolve (overrides POE2LAB_CHAR and builds/.active)
    #[arg(long = "char")]
    pub char_slug: Option<String>,

    /// Milestone checkpoint context (act1, act3, act6, early-maps, endgame).
    /// Defaults to spec.meta.milestone (or endgame for raw XML / share codes).
    #[arg(long)]
    pub milestone: Option<String>,

    /// Opt in to §6.4 Rule 3 strict_ws_pool check (m <= level - 1 + E; default: off)
    #[arg(long, conflicts_with = "no_strict_ws_pool")]
    pub strict_ws_pool: bool,

    /// Disable §6.4 Rule 3 strict_ws_pool check (default; kept for backwards compatibility)
    #[arg(long, conflicts_with = "strict_ws_pool")]
    pub no_strict_ws_pool: bool,
}

pub fn run_check_tree(
    paths: &WorkspacePaths,
    args: CheckTreeArgs,
    json_output: bool,
) -> Result<ExitCode> {
    let target = resolve_spec_target(paths, args.spec.as_deref(), args.char_slug.as_deref())?;
    let milestone = args.milestone.or(target.default_milestone);
    let graph = PassiveGraph::load_from_workspace(paths)?;
    let strict_ws_pool = args.strict_ws_pool && !args.no_strict_ws_pool;
    let cli_report = check_tree(
        paths,
        &graph,
        &target.input,
        milestone.as_deref(),
        strict_ws_pool,
    )?;
    let legal = cli_report.report.legal;

    if json_output {
        println!("{}", serde_json::to_string_pretty(&cli_report)?);
    } else {
        print_check_tree_pretty(&cli_report);
    }

    if legal {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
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
