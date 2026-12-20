use serde::Serialize;

use super::{AuditFinding, AuditReport, EvalMetricsSummary, FindingSeverity};
use crate::pob::headline::ReportDetail;
use crate::tree::{PointBudgetSummary, TreeViolation};

#[derive(Debug, Clone, Serialize)]
pub struct AuditHeadlineReport {
    pub detail: ReportDetail,
    pub passed: bool,
    pub engine_unverified: bool,
    pub input: String,
    pub profile: String,
    pub milestone: String,
    pub tree_legal: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tree_violations: Vec<TreeViolation>,
    pub points: PointsHeadline,
    pub passes: PassesHeadline,
    pub findings: Vec<AuditFinding>,
    pub info_findings: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headline_metrics: Option<EvalMetricsSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub burst_metrics: Option<EvalMetricsSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PointsHeadline {
    pub used: u32,
    pub cap: u32,
    pub ascendancy_used: u32,
    pub ascendancy_cap: u32,
}

impl PointsHeadline {
    pub fn from_budget(b: &PointBudgetSummary) -> Self {
        Self {
            used: b.total_points_used,
            cap: b.total_points_cap,
            ascendancy_used: b.ascendancy_points_used,
            ascendancy_cap: b.ascendancy_points_cap,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PassesHeadline {
    pub coverage: Option<bool>,
    pub config: Option<bool>,
    pub starter_gear: Option<bool>,
    pub survivability: Option<bool>,
    pub resources: Option<bool>,
    pub playability: Option<bool>,
}

impl AuditReport {
    pub fn has_finding_code(&self, code: &str) -> bool {
        self.findings.iter().any(|f| f.code == code)
    }

    pub fn error_codes(&self) -> Vec<&str> {
        self.findings
            .iter()
            .filter(|f| f.severity == FindingSeverity::Error)
            .map(|f| f.code.as_str())
            .collect()
    }

    pub fn headline(&self) -> AuditHeadlineReport {
        let mut findings = Vec::new();
        let mut info_findings = 0usize;
        for f in &self.findings {
            if f.severity == FindingSeverity::Info {
                info_findings += 1;
            } else {
                findings.push(f.clone());
            }
        }
        AuditHeadlineReport {
            detail: ReportDetail::Headline,
            passed: self.passed,
            engine_unverified: self.engine_unverified,
            input: self.input.clone(),
            profile: self.profile.clone(),
            milestone: self.milestone.clone(),
            tree_legal: self.tree_legality.legal,
            tree_violations: self.tree_legality.violations.clone(),
            points: PointsHeadline::from_budget(&self.tree_legality.budget),
            passes: PassesHeadline {
                coverage: self.pass1_coverage.as_ref().map(|p| p.passed),
                config: self.pass2_config.as_ref().map(|p| p.passed),
                starter_gear: self.pass3_starter_gear.as_ref().map(|p| p.passed),
                survivability: self.pass4_survivability.as_ref().map(|p| p.passed),
                resources: self.pass5_resources.as_ref().map(|p| p.passed),
                playability: self.pass6_playability.as_ref().map(|p| p.passed),
            },
            findings,
            info_findings,
            headline_metrics: self.headline_metrics.clone(),
            burst_metrics: self.burst_metrics.clone(),
        }
    }
}
