use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::Args;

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

    /// Timeout in seconds waiting for worker boot
    #[arg(long, default_value_t = 30)]
    pub boot_timeout_secs: u64,

    /// Timeout in seconds per worker RPC request
    #[arg(long, default_value_t = 30)]
    pub request_timeout_secs: u64,
}

pub fn run(paths: &WorkspacePaths, args: RegressArgs, json_output: bool) -> Result<ExitCode> {
    let opts = RegressOptions {
        fixtures_dir: args.fixtures_dir,
        update_baseline: args.update_baseline,
        boot_timeout: Duration::from_secs(args.boot_timeout_secs),
        request_timeout: Duration::from_secs(args.request_timeout_secs),
    };
    let report = run_regress(paths, &opts)?;

    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_regress_pretty(&report);
    }

    if report.ok {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}

fn print_regress_pretty(r: &RegressReport) {
    let badge = if r.ok { "PASS" } else { "FAIL" };
    println!(
        "poe2lab regress: {badge} ({}/{} passed, pob2={}, skilltree={})",
        r.passed_fixtures,
        r.total_fixtures,
        &r.upstream.pob2_rev[..r.upstream.pob2_rev.len().min(12)],
        &r.upstream.skilltree_rev[..r.upstream.skilltree_rev.len().min(12)]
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
            Some(p) => format!(
                ", parity=FAIL({} mismatches)",
                p.mismatches.len()
            ),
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
