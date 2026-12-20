use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::Args;

use super::{WorkerTimeoutArgs, emit_status, short_rev};
use crate::config::WorkspacePaths;
use crate::regress::{BaselineStatus, DiffKind, RegressOptions, RegressReport, run_regress};

#[derive(Debug, Args)]
pub struct RegressArgs {
    /// Record or update baseline snapshots for all regression fixtures
    #[arg(long)]
    pub update_baseline: bool,

    /// Override regression fixtures directory (defaults to tests/fixtures/regress)
    #[arg(long)]
    pub fixtures_dir: Option<PathBuf>,

    #[command(flatten)]
    pub timeouts: WorkerTimeoutArgs,
}

pub fn run(paths: &WorkspacePaths, args: RegressArgs, json_output: bool) -> Result<ExitCode> {
    let (boot_timeout, request_timeout) = args.timeouts.durations();
    let opts = RegressOptions {
        fixtures_dir: args.fixtures_dir,
        update_baseline: args.update_baseline,
        boot_timeout,
        request_timeout,
    };
    let report = run_regress(paths, &opts)?;
    emit_status(&report, json_output, report.ok, print_regress_pretty)
}

fn print_regress_pretty(r: &RegressReport) {
    let badge = if r.ok { "PASS" } else { "FAIL" };
    println!(
        "poe2lab regress: {badge} ({}/{} passed, pob2={}, skilltree={})",
        r.passed_fixtures,
        r.total_fixtures,
        short_rev(&r.upstream.pob2_rev),
        short_rev(&r.upstream.skilltree_rev)
    );
    println!("  fixtures:   {}", r.fixtures_dir);

    for f in &r.fixtures {
        let status = match f.baseline_status {
            BaselineStatus::Matched => "MATCHED",
            BaselineStatus::Updated => "UPDATED",
            BaselineStatus::Missing => "MISSING",
            BaselineStatus::Drifted => "DRIFTED",
            BaselineStatus::Error => "ERROR",
        };
        let parity = match &f.player_stat_parity {
            Some(p) if p.ok => format!(", parity=ok({}/{})", p.checked, p.total_embedded),
            Some(p) => format!(", parity=FAIL({} mismatches)", p.mismatches.len()),
            None => String::new(),
        };
        println!(
            "  - {:<36} [{}] keys={} load={}ms eval={}ms{}",
            f.fixture, status, f.output_key_count, f.load_ms, f.eval_ms, parity
        );
        if let Some(err) = &f.error {
            println!("      error: {err}");
        }
        for diff in f.diffs.iter().take(12) {
            match diff.kind {
                DiffKind::Changed => println!(
                    "      ~ {}: {} -> {} (rel={})",
                    diff.key,
                    diff.expected.as_deref().unwrap_or("?"),
                    diff.actual.as_deref().unwrap_or("?"),
                    diff.rel_delta
                        .map(|d| format!("{d:.3e}"))
                        .unwrap_or_else(|| "n/a".to_string())
                ),
                DiffKind::Added => println!(
                    "      + {}: {}",
                    diff.key,
                    diff.actual.as_deref().unwrap_or("?")
                ),
                DiffKind::Removed => println!(
                    "      - {}: {}",
                    diff.key,
                    diff.expected.as_deref().unwrap_or("?")
                ),
            }
        }
        if f.diffs.len() > 12 {
            println!("      ... ({} more diffs)", f.diffs.len() - 12);
        }
        if let Some(p) = &f.player_stat_parity {
            for m in p.mismatches.iter().take(8) {
                println!(
                    "      ! PlayerStat {}: embedded={} worker={} ({})",
                    m.stat,
                    m.embedded_value,
                    m.worker_value.as_deref().unwrap_or("<missing>"),
                    m.reason
                );
            }
        }
    }
}
