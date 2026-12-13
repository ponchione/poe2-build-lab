use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::Args;

use crate::character::resolve_spec_target;
use crate::config::WorkspacePaths;
use crate::guardrails::{AuditOptions, AuditReport, FindingSeverity, run_audit};

#[derive(Debug, Args)]
pub struct AuditArgs {
    /// Build input: path to spec.toml / spec.json / PoB2 .xml, or a PoB2 share code
    /// (omit to use --char, POE2LAB_CHAR, or builds/.active)
    pub spec: Option<String>,

    /// Character profile slug to resolve (overrides POE2LAB_CHAR and builds/.active)
    #[arg(long = "char")]
    pub char_slug: Option<String>,

    /// Guardrail profile (balanced, relaxed, active). Defaults to spec.meta.profile or balanced.
    #[arg(long, value_parser = ["balanced", "relaxed", "active"])]
    pub profile: Option<String>,

    /// Milestone checkpoint context (act1, act3, act6, early-maps, endgame).
    /// Defaults to spec.meta.milestone or endgame.
    #[arg(long)]
    pub milestone: Option<String>,

    /// Opt in to §6.4 Rule 3 strict_ws_pool check (m <= level - 1 + E; default: off)
    #[arg(long, conflicts_with = "no_strict_ws_pool")]
    pub strict_ws_pool: bool,

    /// Disable §6.4 Rule 3 strict_ws_pool check (default; kept for backwards compatibility)
    #[arg(long, conflicts_with = "strict_ws_pool")]
    pub no_strict_ws_pool: bool,

    /// Timeout in seconds waiting for worker boot
    #[arg(long, default_value_t = 30)]
    pub boot_timeout_secs: u64,

    /// Timeout in seconds per worker RPC request
    #[arg(long, default_value_t = 30)]
    pub request_timeout_secs: u64,
}

pub fn run(paths: &WorkspacePaths, args: AuditArgs, json_output: bool) -> Result<ExitCode> {
    let target = resolve_spec_target(paths, args.spec.as_deref(), args.char_slug.as_deref())?;
    let opts = AuditOptions {
        profile: args.profile.or(target.default_profile),
        milestone: args.milestone.or(target.default_milestone),
        strict_ws_pool: args.strict_ws_pool && !args.no_strict_ws_pool,
        skip_starter_gear: false,
    };

    let report = run_audit(
        paths,
        &target.input,
        &opts,
        Duration::from_secs(args.boot_timeout_secs),
        Duration::from_secs(args.request_timeout_secs),
    )?;

    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_audit_pretty(&report);
    }

    if report.passed {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}

fn print_audit_pretty(r: &AuditReport) {
    let badge = if r.engine_unverified {
        "ENGINE_UNVERIFIED"
    } else if r.passed {
        "PASS"
    } else {
        "FAIL"
    };
    println!(
        "poe2lab audit: {badge} (profile={}, milestone={})",
        r.profile, r.milestone
    );
    println!("  input:      {} ({})", r.input, r.input_format.as_str());
    println!(
        "  upstream:   pob2={} skilltree={}",
        &r.upstream.pob2_rev[..r.upstream.pob2_rev.len().min(12)],
        &r.upstream.skilltree_rev[..r.upstream.skilltree_rev.len().min(12)],
    );
    println!(
        "  tree:       {} (points={}/{}, asc={}/{})",
        if r.tree_legality.legal {
            "LEGAL"
        } else {
            "ILLEGAL"
        },
        r.tree_legality.budget.total_points_used,
        r.tree_legality.budget.total_points_cap,
        r.tree_legality.budget.ascendancy_points_used,
        r.tree_legality.budget.ascendancy_points_cap
    );

    if let Some(m) = &r.headline_metrics {
        println!(
            "  headline:   FullDPS={:.1} CombinedDPS={:.1} TotalEHP={:.0} MaxHit(P/F/C/L/Ch)={:.0}/{:.0}/{:.0}/{:.0}/{:.0}",
            m.full_dps,
            m.combined_dps,
            m.total_ehp,
            m.phys_max_hit,
            m.fire_max_hit,
            m.cold_max_hit,
            m.lightning_max_hit,
            m.chaos_max_hit
        );
    }
    if let Some(b) = &r.burst_metrics {
        println!(
            "  burst:      FullDPS={:.1} CombinedDPS={:.1} TotalEHP={:.0}",
            b.full_dps, b.combined_dps, b.total_ehp
        );
    }

    if let Some(p1) = &r.pass1_coverage {
        println!(
            "  pass 1:     {} (engine_unverified={}, issues: passives={}/{}, items={}/{}, gems={}/{})",
            status_str(p1.passed),
            p1.engine_unverified,
            p1.passive_issues.len(),
            p1.total_passives,
            p1.item_issues.len(),
            p1.total_items,
            p1.gem_issues.len(),
            p1.total_gems
        );
    }
    if let Some(p2) = &r.pass2_config {
        println!(
            "  pass 2:     {} (unclaimed_cfg={}, unclaimed_flask_charm={}, burst_only={}, conditional_review={})",
            status_str(p2.passed),
            p2.unclaimed_config_keys.len(),
            p2.unclaimed_flask_or_charm_slots.len(),
            p2.burst_only_vars.len(),
            p2.conditional_review.len()
        );
    }
    if let Some(p3) = &r.pass3_starter_gear {
        let starter_summary = p3
            .metrics
            .as_ref()
            .map(|m| {
                format!(
                    "FullDPS={:.1}, EHP={:.0}, PhysMaxHit={:.0}",
                    m.full_dps, m.total_ehp, m.phys_max_hit
                )
            })
            .unwrap_or_else(|| "not evaluated".to_string());
        println!(
            "  pass 3:     {} (ilvl={}, affixes={}, tier_offset={}, enabler={:?}, {})",
            status_str(p3.passed),
            p3.item_level,
            p3.affix_count,
            p3.tier_offset_from_top,
            p3.kept_build_enabler,
            starter_summary
        );
    }
    if let Some(p4) = &r.pass4_survivability {
        println!(
            "  pass 4:     {} (EHP={:.0}, recovery={:.1}%/s, CI={}, ailments={}/{})",
            status_str(p4.passed),
            p4.total_ehp,
            p4.recovery.recovery_pct_of_pool,
            p4.chaos_inoculation,
            p4.ailment_answers.iter().filter(|a| a.answered).count(),
            p4.ailment_answers.len()
        );
    }
    if let Some(p5) = &r.pass5_resources {
        println!(
            "  pass 5:     {} (sets={:?}, swap_ehp_drop={:.1}%/{:.1}%, swap_phys_drop={:.1}%/{:.1}%)",
            status_str(p5.passed),
            p5.weapon_sets_checked,
            p5.max_ehp_swap_drop_pct,
            p5.allowed_swap_ehp_drop_pct,
            p5.max_phys_max_hit_swap_drop_pct,
            p5.allowed_swap_phys_max_hit_drop_pct
        );
    }
    if let Some(p6) = &r.pass6_playability {
        println!(
            "  pass 6:     {} (clear={}/{}, active={}/{}, move={}, persistent={})",
            status_str(p6.passed),
            p6.clear_buttons,
            p6.max_clear_buttons,
            p6.active_combat_buttons,
            p6.max_active_combat_buttons,
            p6.movement_buttons,
            p6.persistent_or_passive_groups
        );
    }

    let errors: Vec<_> = r
        .findings
        .iter()
        .filter(|f| f.severity == FindingSeverity::Error)
        .collect();
    if errors.is_empty() {
        println!("  errors:     none");
    } else {
        println!("  errors ({}):", errors.len());
        for err in errors {
            println!("    - [Pass {} | {}] {}", err.pass, err.code, err.message);
        }
    }
}

fn status_str(passed: bool) -> &'static str {
    if passed { "PASS" } else { "FAIL" }
}
