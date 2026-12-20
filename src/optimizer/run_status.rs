use super::provenance::{ProvenanceRun, RunAudit, RunTool};
use super::staged_audit::staged_status_clause;

const STATUS_PREFIXES: [&str; 2] = ["poe2lab optimize (", "poe2lab solve-tree ("];
const MAX_LISTED_ERRORS: usize = 4;

pub(super) fn run_status_line(run: &ProvenanceRun) -> String {
    let tool = match run.tool {
        RunTool::Optimize => "optimize",
        RunTool::SolveTree => "solve-tree",
    };
    let noise = if run.exploration_noise > 0.0 {
        format!(", noise {}", run.exploration_noise)
    } else {
        String::new()
    };
    let verdict = match &run.audit {
        None => "not audited; run poe2lab audit.".to_string(),
        Some(audit) => format_audit_verdict(audit),
    };
    let base = format!(
        "poe2lab {tool} ({} {}, seed {}{noise}): {verdict}",
        run.milestone, run.profile, run.seed
    );
    match staged_status_clause(&run.staged) {
        Some(clause) => format!("{base} {clause}"),
        None => base,
    }
}

fn format_audit_verdict(audit: &RunAudit) -> String {
    let numbers = format!(
        "FullDPS {:.0}, TotalEHP {:.0}, {}/{} points.",
        audit.full_dps, audit.total_ehp, audit.points, audit.points_cap
    );
    if audit.passed {
        return format!("PASS. {numbers}");
    }
    let mut reasons = Vec::new();
    if !audit.audit_passed {
        if audit.errors.is_empty() {
            reasons.push("audit failed".to_string());
        } else {
            for err in audit.errors.iter().take(MAX_LISTED_ERRORS) {
                if err.count > 1 {
                    reasons.push(format!("Pass {} {} x{}", err.pass, err.code, err.count));
                } else {
                    reasons.push(format!("Pass {} {}", err.pass, err.code));
                }
            }
            let extra = audit.errors.len().saturating_sub(MAX_LISTED_ERRORS);
            if extra > 0 {
                reasons.push(format!("+{extra} more"));
            }
        }
    }
    if !audit.clear_dps_floor_met {
        reasons.push(format!(
            "clear DPS {:.0} below floor {:.0}",
            audit.clear_dps, audit.clear_dps_floor
        ));
    }
    if reasons.is_empty() {
        reasons.push("audit failed".to_string());
    }
    format!("FAIL, {}. {numbers}", reasons.join("; "))
}

pub(super) fn description_with_status(previous: Option<&str>, status: &str) -> String {
    let Some(prev) = previous else {
        return status.to_string();
    };
    let mut kept: Vec<&str> = prev
        .split('\n')
        .filter(|line| {
            let trimmed = line.trim();
            !STATUS_PREFIXES
                .iter()
                .any(|prefix| trimmed.starts_with(prefix))
        })
        .collect();
    while kept.last().is_some_and(|line| line.trim().is_empty()) {
        kept.pop();
    }
    if kept.is_empty() {
        status.to_string()
    } else {
        format!("{status}\n{}", kept.join("\n"))
    }
}
