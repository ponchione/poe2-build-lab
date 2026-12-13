use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::Args;
use tracing::info;

use crate::config::WorkspacePaths;
use crate::copilot::{
    LootEvalRecord, WatchDirReport, WatchOptions, run_watch_dir, run_watch_loop, run_watch_once,
};

#[derive(Debug, Args)]
pub struct WatchArgs {
    /// Target character slug (defaults to POE2LAB_CHAR or builds/.active)
    #[arg(long = "char")]
    pub char_slug: Option<String>,

    /// Clipboard polling interval in milliseconds
    #[arg(long, default_value_t = 400, value_parser = clap::value_parser!(u64).range(50..))]
    pub interval_ms: u64,

    /// Evaluate the current clipboard once and exit
    #[arg(long, conflicts_with = "from_dir")]
    pub once: bool,

    /// Offline deterministic mode: evaluate every .txt file in <DIR> in sorted order and exit
    #[arg(long, conflicts_with = "once")]
    pub from_dir: Option<PathBuf>,

    /// Optional explicit PoB2 equipment slot override (e.g. "Ring 2", "Helmet")
    #[arg(long)]
    pub slot: Option<String>,

    /// Optional milestone override (act1, act3, act6, early-maps, endgame)
    #[arg(long)]
    pub milestone: Option<String>,

    /// Optional override for loot evaluation JSONL log file
    #[arg(long)]
    pub log_file: Option<PathBuf>,

    /// Timeout in seconds waiting for worker boot
    #[arg(long, default_value_t = 30)]
    pub boot_timeout_secs: u64,

    /// Timeout in seconds per worker RPC request
    #[arg(long, default_value_t = 30)]
    pub request_timeout_secs: u64,
}

pub fn run(paths: &WorkspacePaths, args: WatchArgs, json_output: bool) -> Result<ExitCode> {
    let opts = WatchOptions {
        char_slug: args.char_slug,
        slot: args.slot,
        milestone: args.milestone,
        interval_ms: args.interval_ms,
        log_file: args.log_file,
    };
    let boot_timeout = Duration::from_secs(args.boot_timeout_secs);
    let request_timeout = Duration::from_secs(args.request_timeout_secs);

    if let Some(dir) = args.from_dir.as_deref() {
        let report = run_watch_dir(paths, dir, &opts, boot_timeout, request_timeout)?;
        if json_output {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            print_watch_dir_pretty(&report);
        }
        return Ok(ExitCode::SUCCESS);
    }

    if args.once {
        match run_watch_once(paths, &opts, None, boot_timeout, request_timeout)? {
            Some(record) => {
                if json_output {
                    println!("{}", serde_json::to_string(&record)?);
                } else {
                    print_record_pretty(&record);
                }
            }
            None => {
                if json_output {
                    println!(
                        "{}",
                        serde_json::json!({
                            "evaluated": false,
                            "reason": "clipboard does not contain a PoE 2 item"
                        })
                    );
                } else {
                    println!("poe2lab watch --once: clipboard does not contain a PoE 2 item");
                }
            }
        }
        return Ok(ExitCode::SUCCESS);
    }

    info!(
        target: "poe2lab::watch",
        interval_ms = opts.interval_ms,
        char_slug = opts.char_slug.as_deref().unwrap_or(""),
        "starting clipboard loot watcher"
    );
    if !json_output {
        eprintln!(
            "poe2lab watch: polling Windows clipboard every {} ms (Ctrl+C to stop)...",
            opts.interval_ms
        );
    }
    run_watch_loop(
        paths,
        &opts,
        None,
        None,
        boot_timeout,
        request_timeout,
        |record| {
            info!(
                target: "poe2lab::watch",
                item = %record.item_name,
                verdict = %record.verdict.as_str(),
                slot = %record.slot,
                "evaluated clipboard item"
            );
            if json_output {
                if let Ok(line) = serde_json::to_string(record) {
                    println!("{line}");
                }
            } else {
                print_record_pretty(record);
            }
        },
    )?;

    Ok(ExitCode::SUCCESS)
}

fn print_record_pretty(r: &LootEvalRecord) {
    let badge = r.verdict.as_str().to_ascii_uppercase();
    println!(
        "[{badge}] {} ({}) -> {} | DPS {:+.1}% | PhysMaxHit {:+.1}% | EHP {:+.1}%",
        r.item_name,
        r.base_type,
        r.slot,
        r.dps_delta_pct,
        r.phys_max_hit_delta_pct,
        r.ehp_delta_pct
    );
    if !r.unparsed_lines.is_empty() {
        println!(
            "  unparsed ({}): {}",
            r.unparsed_lines.len(),
            r.unparsed_lines.join(" | ")
        );
    }
}

fn print_watch_dir_pretty(r: &WatchDirReport) {
    println!(
        "poe2lab watch --from-dir: char='{}' scanned={} evaluated={} non_items={} duplicates={}",
        r.slug, r.files_scanned, r.items_evaluated, r.skipped_non_items, r.skipped_duplicates
    );
    println!("  log:        {}", r.log_path);
    for rec in &r.records {
        print!("  ");
        print_record_pretty(rec);
    }
    for err in &r.errors {
        println!("  ERROR:      {err}");
    }
}
