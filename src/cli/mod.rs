mod audit;
mod character;
mod copilot;
mod eval;
mod export;
mod ingest;
mod mcp;
mod optimize;
mod query;
mod ranking;
mod regress;
mod snapshot;
mod synergy;
mod tree;
mod ui;
mod watch;
mod waystone;
mod what_if;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Result, bail};
use clap::{Args, Parser, Subcommand};
use serde::Serialize;

use crate::config::WorkspacePaths;
use crate::db::{ActFilter, IndexDb, default_db_path};
use crate::doctor::{DoctorReport, run_doctor};
use crate::guardrails::MilestonesFile;

#[derive(Debug, Parser)]
#[command(
    name = "poe2lab",
    version,
    about = "Deterministic Path of Exile 2 v1.0 build-crafting toolkit"
)]
pub struct Cli {
    /// Override workspace root directory (defaults to searching upward for vendor.lock)
    #[arg(long, global = true)]
    pub root: Option<PathBuf>,

    /// Emit machine-readable JSON output
    #[arg(long, global = true)]
    pub json: bool,

    /// Override structured JSONL application log file path (pass "off" to disable file logging)
    #[arg(long = "app-log-file", global = true)]
    pub app_log_file: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Commands,
}

impl Commands {
    pub fn command_name(&self) -> &'static str {
        match self {
            Self::Doctor { .. } => "doctor",
            Self::Eval(_) => "eval",
            Self::Regress(_) => "regress",
            Self::Ingest(_) => "ingest",
            Self::ExtractAssets(_) => "extract-assets",
            Self::Query(_) => "query",
            Self::Node(_) => "node",
            Self::CheckTree(_) => "check-tree",
            Self::Audit(_) => "audit",
            Self::WhatIf(_) => "what-if",
            Self::Export(_) => "export",
            Self::ItemEval(_) => "item-eval",
            Self::WaystoneEval(_) => "waystone-eval",
            Self::DeathLog(_) => "death-log",
            Self::SolveTree(_) => "solve-tree",
            Self::Optimize(_) => "optimize",
            Self::Supports(_) => "supports",
            Self::Sensitivity(_) => "sensitivity",
            Self::Synergy(_) => "synergy",
            Self::Radar(_) => "radar",
            Self::Char(_) => "char",
            Self::Snapshot(_) => "snapshot",
            Self::Watch(_) => "watch",
            Self::Mcp(_) => "mcp",
            Self::Ui(_) => "ui",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Verify pinned vendor repos, compiled LuaJIT runtime, headless PoB2 boot, and WSL2 interop
    Doctor {
        /// Timeout in seconds waiting for the headless PoB2 worker hello frame
        #[arg(long, default_value_t = 20)]
        boot_timeout_secs: u64,
    },
    /// Evaluate a BuildSpec (.toml/.json), PoB2 XML, or share code against the headless PoB2 engine
    Eval(eval::EvalArgs),
    /// Run regression parity checks across fixtures in tests/fixtures/regress/
    Regress(regress::RegressArgs),
    /// Dump PoB2 gamedata + skilltree export + overlay into data/poe2.db (SQLite + FTS5)
    Ingest(ingest::IngestArgs),
    /// Extract PoE 2 v1.0 2D item, unique, skill, support, and rune icons from local Steam/client Bundles2 into data/game-assets/
    ExtractAssets(ingest::ExtractAssetsArgs),
    /// Search the local SQLite + FTS5 mechanics index (gems, supports, uniques, bases, mods, passives, ascendancies)
    Query(query::QueryArgs),
    /// Inspect a passive node by numeric ID or name with optional class overridePairs, neighbors, unlock constraints, anoint recipe, and coverage
    Node(query::NodeArgs),
    /// Validate a build's passive tree against all 8 PoE 2 v1.0 legality rules (§6.4)
    CheckTree(tree::CheckTreeArgs),
    /// Run the 6-pass Anti-PoB-Warrior guardrail audit (§6.6)
    Audit(audit::AuditArgs),
    /// Test passive node adds/removes or explain every removable branch as PoB2 Tier A deltas in one call
    WhatIf(what_if::WhatIfArgs),
    /// Export PoB2 share code and strict GGG .build v1 milestone files (with optional --install)
    Export(export::ExportArgs),
    /// Compare a dropped/clipboard item against a build via PoB2's item parser across active weapon sets (§6.8)
    ItemEval(copilot::ItemEvalArgs),
    /// Analyze a copied PoE 2 Waystone against the character's live PoB2 defenses and ModMap.lua
    WaystoneEval(waystone::WaystoneEvalArgs),
    /// Append a structured death record to builds/<slug>/deaths.jsonl and map it to Pass 4 survivability floors (§6.8)
    DeathLog(copilot::DeathLogArgs),
    /// Solve a legal passive tree (Ascendancy -> Steiner backbone -> Greedy fill -> Attributes -> optional WS split) (§6.10)
    SolveTree(optimize::SolveTreeArgs),
    /// Run the full M5 optimization pipeline (Ascendancy -> Steiner -> Greedy -> Attributes -> Attribute-only prune -> WS split -> Anoint -> Tier C full audit) (§6.10)
    Optimize(optimize::OptimizeArgs),
    /// Rank all PoB2-compatible support gems for a socket group via Tier B mutations with DPS/Spirit/Mana/attribute deltas (§6.10)
    Supports(ranking::SupportsArgs),
    /// Run fixed-probe Tier A affix sensitivity analysis to produce ranked gear stat weights (§6.10)
    Sensitivity(ranking::SensitivityArgs),
    /// Run saved SQLite/FTS5 synergy queries pairing enablers and payoffs (defaults strictly to full PoB2 coverage) (§6.11)
    Synergy(synergy::SynergyArgs),
    /// Check Softcore Trade build popularity & exchange pricing via optional poe.ninja client with clean offline fallback (§6.11, Q11)
    Radar(synergy::RadarArgs),
    /// Manage isolated multi-character workspaces under builds/<slug>/ (§6.12)
    Char(character::CharArgs),
    /// Save, list, and diff immutable character build snapshots (§6.12)
    Snapshot(snapshot::SnapshotArgs),
    /// Watch Windows clipboard (or --from-dir) for PoE 2 items and log upgrades to loot_evals.jsonl (§6.12)
    Watch(watch::WatchArgs),
    /// Run a thin local stdio MCP JSON-RPC 2.0 server wrapping poe2lab services with one persistent PoB2 worker (§6.11)
    Mcp(mcp::McpArgs),
    /// Start the local loopback interactive build workbench server & tree explorer (§6.13)
    Ui(ui::UiArgs),
}

pub fn execute(cli: Cli) -> Result<ExitCode> {
    let paths = WorkspacePaths::discover(cli.root.as_deref())?;
    match cli.command {
        Commands::Doctor { boot_timeout_secs } => {
            let report = run_doctor(&paths, Duration::from_secs(boot_timeout_secs))?;
            emit_status(&report, cli.json, report.healthy, print_doctor_pretty)
        }
        Commands::Eval(args) => eval::run(&paths, args, cli.json),
        Commands::Regress(args) => regress::run(&paths, args, cli.json),
        Commands::Ingest(args) => ingest::run(&paths, args, cli.json),
        Commands::ExtractAssets(args) => ingest::run_extract_assets(&paths, args, cli.json),
        Commands::Query(args) => query::run_query(&paths, args, cli.json),
        Commands::Node(args) => query::run_node(&paths, args, cli.json),
        Commands::CheckTree(args) => tree::run_check_tree(&paths, args, cli.json),
        Commands::Audit(args) => audit::run(&paths, args, cli.json),
        Commands::WhatIf(args) => what_if::run(&paths, args, cli.json),
        Commands::Export(args) => export::run(&paths, args, cli.json),
        Commands::ItemEval(args) => copilot::run_item_eval(&paths, args, cli.json),
        Commands::WaystoneEval(args) => waystone::run(&paths, args, cli.json),
        Commands::DeathLog(args) => copilot::run_death_log(&paths, args, cli.json),
        Commands::SolveTree(args) => optimize::run_solve_tree_cli(&paths, args, cli.json),
        Commands::Optimize(args) => optimize::run_optimize_cli(&paths, args, cli.json),
        Commands::Supports(args) => ranking::run_supports_cli(&paths, args, cli.json),
        Commands::Sensitivity(args) => ranking::run_sensitivity_cli(&paths, args, cli.json),
        Commands::Synergy(args) => synergy::run_synergy(&paths, args, cli.json),
        Commands::Radar(args) => synergy::run_radar_cli(&paths, args, cli.json),
        Commands::Char(args) => character::run(&paths, args, cli.json),
        Commands::Snapshot(args) => snapshot::run(&paths, args, cli.json),
        Commands::Watch(args) => watch::run(&paths, args, cli.json),
        Commands::Mcp(args) => mcp::run(&paths, args),
        Commands::Ui(args) => ui::run(&paths, args, cli.json),
    }
}

#[derive(Debug, Args)]
pub struct SpecTargetArgs {
    /// Build input: path to spec.toml / spec.json / PoB2 .xml, or a PoB2 share code
    /// (omit to use --char, POE2LAB_CHAR, or builds/.active)
    pub spec: Option<String>,

    /// Character profile slug to resolve (overrides POE2LAB_CHAR and builds/.active)
    #[arg(long = "char")]
    pub char_slug: Option<String>,
}

#[derive(Debug, Args)]
pub struct BuildTargetArgs {
    /// Build input: path to spec.toml / spec.json / PoB2 .xml, or a PoB2 share code
    /// (omit to use --char, POE2LAB_CHAR, or builds/.active)
    #[arg(long)]
    pub build: Option<String>,

    /// Character profile slug to resolve (overrides POE2LAB_CHAR and builds/.active)
    #[arg(long = "char")]
    pub char_slug: Option<String>,
}

#[derive(Debug, Args)]
pub struct StrictWsPoolArgs {
    /// Opt in to §6.4 Rule 3 strict_ws_pool check (m <= level - 1 + E; default: off)
    #[arg(long, conflicts_with = "no_strict_ws_pool")]
    pub strict_ws_pool: bool,

    /// Disable §6.4 Rule 3 strict_ws_pool check (default; kept for backwards compatibility)
    #[arg(long, conflicts_with = "strict_ws_pool")]
    pub no_strict_ws_pool: bool,
}

impl StrictWsPoolArgs {
    pub(super) fn enabled(&self) -> bool {
        self.strict_ws_pool && !self.no_strict_ws_pool
    }
}

#[derive(Debug, Args)]
pub struct WorkerTimeoutArgs {
    /// Timeout in seconds waiting for worker boot
    #[arg(long, default_value_t = 30)]
    pub boot_timeout_secs: u64,

    /// Timeout in seconds per worker RPC request
    #[arg(long, default_value_t = 30)]
    pub request_timeout_secs: u64,
}

impl WorkerTimeoutArgs {
    pub(super) fn durations(&self) -> (Duration, Duration) {
        (
            Duration::from_secs(self.boot_timeout_secs),
            Duration::from_secs(self.request_timeout_secs),
        )
    }
}

#[derive(Debug, Args)]
pub struct WorkerTimeoutArgs60 {
    /// Timeout in seconds waiting for worker boot
    #[arg(long, default_value_t = 30)]
    pub boot_timeout_secs: u64,

    /// Timeout in seconds per worker RPC request
    #[arg(long, default_value_t = 60)]
    pub request_timeout_secs: u64,
}

impl WorkerTimeoutArgs60 {
    pub(super) fn durations(&self) -> (Duration, Duration) {
        (
            Duration::from_secs(self.boot_timeout_secs),
            Duration::from_secs(self.request_timeout_secs),
        )
    }
}

pub(super) fn emit<T: Serialize>(
    report: &T,
    json_output: bool,
    pretty: impl FnOnce(&T),
) -> Result<()> {
    if json_output {
        println!("{}", serde_json::to_string_pretty(report)?);
    } else {
        pretty(report);
    }
    Ok(())
}

pub(super) fn emit_status<T: Serialize>(
    report: &T,
    json_output: bool,
    ok: bool,
    pretty: impl FnOnce(&T),
) -> Result<ExitCode> {
    emit(report, json_output, pretty)?;
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

pub(super) fn short_rev(s: &str) -> &str {
    &s[..s.len().min(12)]
}

pub(super) fn resolve_act_filter(
    paths: &WorkspacePaths,
    milestone: Option<&str>,
) -> Result<Option<ActFilter>> {
    milestone
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|m| {
            let milestones = MilestonesFile::load_from_workspace(paths)?;
            Ok(milestones.get(m)?.to_act_filter())
        })
        .transpose()
}

pub(super) fn open_index_db(
    paths: &WorkspacePaths,
    db_override: Option<PathBuf>,
) -> Result<IndexDb> {
    let db_path = db_override.unwrap_or_else(|| default_db_path(paths));
    if !db_path.exists() {
        bail!(
            "mechanics index {} does not exist; run 'poe2lab ingest' first",
            db_path.display()
        );
    }
    IndexDb::open_readonly(&db_path)
}

fn print_doctor_pretty(r: &DoctorReport) {
    let badge = if r.healthy { "HEALTHY" } else { "UNHEALTHY" };
    println!("poe2lab doctor: {badge}");
    println!("  workspace:  {}", r.workspace_root);
    println!(
        "  runtime:    {} (luajit={}, lua-utf8={}, matches_lock={})",
        if r.runtime.ok { "ok" } else { "FAIL" },
        r.runtime.luajit_exists,
        r.runtime.luautf8_exists,
        r.runtime.matches_lock
    );
    println!(
        "  pob2:       {} (rev={}, clean_before={:?}, clean_after={:?})",
        if r.vendor_pob2.ok { "ok" } else { "FAIL" },
        r.vendor_pob2
            .actual_rev
            .as_deref()
            .map(short_rev)
            .unwrap_or("missing"),
        r.vendor_pob2.clean_before_boot,
        r.vendor_pob2.clean_after_boot
    );
    println!(
        "  skilltree:  {} (rev={}, clean_before={:?}, clean_after={:?})",
        if r.vendor_skilltree.ok { "ok" } else { "FAIL" },
        r.vendor_skilltree
            .actual_rev
            .as_deref()
            .map(short_rev)
            .unwrap_or("missing"),
        r.vendor_skilltree.clean_before_boot,
        r.vendor_skilltree.clean_after_boot
    );
    if let Some(boot) = &r.worker.boot_info {
        println!(
            "  worker:     ok (boot={}ms, rss={}MB, tree={}, pob2={}, luajit={})",
            boot.boot_ms,
            boot.rss_mb
                .map(|m| format!("{m:.1}"))
                .unwrap_or_else(|| "?".to_string()),
            boot.hello.tree_version,
            boot.hello.pob2_version,
            boot.hello.luajit_version
        );
    } else {
        println!(
            "  worker:     FAIL ({})",
            r.worker.error.as_deref().unwrap_or("unknown error")
        );
    }
    println!(
        "  wsl2:       powershell={}, build_planner_exists={}, dir={}",
        r.wsl_interop.powershell_reachable,
        r.wsl_interop.build_planner_exists,
        r.wsl_interop
            .build_planner_dir
            .as_deref()
            .unwrap_or("unknown")
    );
    println!(
        "  display:    mode={}, overlay_compatible={}, config={}",
        r.poe2_display.display_mode.as_str(),
        r.poe2_display.overlay_compatible,
        r.poe2_display.config_path.as_deref().unwrap_or("not found")
    );
    for note in &r.notes {
        println!("  note:       {note}");
    }
    for issue in &r.issues {
        println!("  ISSUE:      {issue}");
    }
}
