use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::Args;

use super::{BuildTargetArgs, WorkerTimeoutArgs, emit};
use crate::character::resolve_live_spec_target;
use crate::config::WorkspacePaths;
use crate::copilot::{
    WaystoneEvalReport, evaluate_waystone_with_supervisor, read_item_from_clipboard,
    read_item_from_file, read_item_from_stdin,
};
use crate::pob::PobSupervisor;

#[derive(Debug, Args)]
pub struct WaystoneEvalArgs {
    #[command(flatten)]
    pub target: BuildTargetArgs,

    /// Path to a file containing raw PoE 2 Waystone text (or `-` for stdin).
    /// When omitted without `--clipboard`, reads Waystone text from stdin.
    #[arg(long, conflicts_with = "clipboard")]
    pub file: Option<PathBuf>,

    /// Read raw Waystone text from the Windows clipboard via WSL2
    #[arg(long, conflicts_with = "file")]
    pub clipboard: bool,

    /// Milestone checkpoint context override (act1..act6, early-maps, endgame)
    #[arg(long)]
    pub milestone: Option<String>,

    #[command(flatten)]
    pub timeouts: WorkerTimeoutArgs,
}

pub fn run(paths: &WorkspacePaths, args: WaystoneEvalArgs, json_output: bool) -> Result<ExitCode> {
    let target = resolve_live_spec_target(
        paths,
        args.target.build.as_deref(),
        args.target.char_slug.as_deref(),
    )?;
    let (boot_timeout, request_timeout) = args.timeouts.durations();
    let milestone = args.milestone.or(target.default_milestone);
    let raw_text = if args.clipboard {
        read_item_from_clipboard()?.0
    } else if let Some(path) = args.file.as_deref() {
        read_item_from_file(path)?.0
    } else {
        read_item_from_stdin()?.0
    };

    let mut sup = PobSupervisor::new(paths.clone(), boot_timeout, request_timeout)?;
    let report = evaluate_waystone_with_supervisor(
        paths,
        &mut sup,
        &target.input,
        milestone.as_deref(),
        &raw_text,
    );
    let _ = sup.shutdown();
    emit(&report?, json_output, print_waystone_pretty)?;
    Ok(ExitCode::SUCCESS)
}

fn print_waystone_pretty(r: &WaystoneEvalReport) {
    println!("{}", r.headline);
    if let Some(q) = r.waystone.item_quantity_pct {
        print!("  Quantity: +{q}%");
    }
    if let Some(p) = r.waystone.pack_size_pct {
        print!("  Pack Size: +{p}%");
    }
    if let Some(w) = r.waystone.waystone_drop_chance_pct {
        print!("  Waystone Drop: +{w}%");
    }
    if r.waystone.item_quantity_pct.is_some()
        || r.waystone.pack_size_pct.is_some()
        || r.waystone.waystone_drop_chance_pct.is_some()
    {
        println!();
    }
    for warn in &r.compound_warnings {
        println!("  [COMPOUND] {warn}");
    }
    for f in &r.flagged_mods {
        let affix = f
            .modmap_affix
            .as_deref()
            .map(|a| format!(" [{a}]"))
            .unwrap_or_default();
        println!(
            "  [{}]{affix} {}",
            f.severity.as_str().to_ascii_uppercase(),
            f.mod_line
        );
        println!("    -> {}", f.explanation);
    }
}
