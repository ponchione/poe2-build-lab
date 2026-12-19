use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::Args;

use crate::character::resolve_live_spec_target;
use crate::config::WorkspacePaths;
use crate::copilot::{
    WaystoneEvalReport, evaluate_waystone_with_supervisor, read_item_from_clipboard,
    read_item_from_file, read_item_from_stdin,
};
use crate::pob::PobSupervisor;

#[derive(Debug, Args)]
pub struct WaystoneEvalArgs {
    /// Build input: path to spec.toml / spec.json / PoB2 .xml, or a PoB2 share code
    /// (omit to use --char, POE2LAB_CHAR, or builds/.active)
    #[arg(long)]
    pub build: Option<String>,

    /// Character profile slug to resolve (overrides POE2LAB_CHAR and builds/.active)
    #[arg(long = "char")]
    pub char_slug: Option<String>,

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

    /// Timeout in seconds waiting for worker boot
    #[arg(long, default_value_t = 30)]
    pub boot_timeout_secs: u64,

    /// Timeout in seconds per worker RPC request
    #[arg(long, default_value_t = 30)]
    pub request_timeout_secs: u64,
}

pub fn run(paths: &WorkspacePaths, args: WaystoneEvalArgs, json_output: bool) -> Result<ExitCode> {
    let target = resolve_live_spec_target(paths, args.build.as_deref(), args.char_slug.as_deref())?;
    let milestone = args.milestone.or(target.default_milestone);
    let raw_text = if args.clipboard {
        read_item_from_clipboard()?.0
    } else if let Some(path) = args.file.as_deref() {
        read_item_from_file(path)?.0
    } else {
        read_item_from_stdin()?.0
    };

    let mut sup = PobSupervisor::new(
        paths.clone(),
        Duration::from_secs(args.boot_timeout_secs),
        Duration::from_secs(args.request_timeout_secs),
    )?;
    let report = evaluate_waystone_with_supervisor(
        paths,
        &mut sup,
        &target.input,
        milestone.as_deref(),
        &raw_text,
    );
    let _ = sup.shutdown();
    let report = report?;

    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_waystone_pretty(&report);
    }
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
