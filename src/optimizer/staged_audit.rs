use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::config::UpstreamPins;
use crate::eval::InputFormat;
use crate::guardrails::{
    AuditContext, AuditFinding, AuditOptions, AuditReport, AuditResources, AuditWithEval,
    CANONICAL_MILESTONES, FindingSeverity, MilestoneStageContext, audit_spec_with_eval_and_context,
    canonical_milestone_index, derive_milestone_variant, fit_derived_spirit,
    has_sibling_milestone_override,
};
use crate::pob::PobSupervisor;
use crate::pob::headline::round_to;

use super::provenance::{RunAuditError, group_error_findings};

pub(super) const ATTRIBUTE_REQUIREMENT_CODES: [&str; 2] =
    ["UNMET_ATTRIBUTE_REQUIREMENT", "POB_REQUIREMENT_WARNING"];

/// Guardrail audit summary for a milestone derived from the optimized plan before the target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StagedAudit {
    pub milestone: String,
    pub level: u8,
    pub points: u32,
    pub points_cap: u32,
    pub passed: bool,
    pub attribute_only: bool,
    pub full_dps: f64,
    pub total_ehp: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<RunAuditError>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spirit_disabled: Vec<String>,
}

impl StagedAudit {
    pub(super) fn from_report(
        milestone: &str,
        level: u8,
        report: &AuditReport,
        spirit_disabled: Vec<String>,
    ) -> Self {
        let budget = &report.tree_legality.budget;
        let (full_dps, total_ehp) = report.headline_metrics.as_ref().map_or((0.0, 0.0), |m| {
            (round_to(m.full_dps, 1), round_to(m.total_ehp, 1))
        });
        let top_errors: Vec<&AuditFinding> = report
            .findings
            .iter()
            .filter(|f| f.severity == FindingSeverity::Error)
            .collect();
        let p3_resources_ok = report
            .pass3_starter_gear
            .as_ref()
            .and_then(|p3| p3.resources.as_ref())
            .is_none_or(|res| {
                res.findings
                    .iter()
                    .filter(|f| f.severity == FindingSeverity::Error)
                    .all(|f| ATTRIBUTE_REQUIREMENT_CODES.contains(&f.code.as_str()))
            });
        let attribute_only = !report.passed
            && !top_errors.is_empty()
            && top_errors.iter().all(|f| {
                ATTRIBUTE_REQUIREMENT_CODES.contains(&f.code.as_str())
                    || f.code == "STARTER_GEAR_RESOURCES_FAILED"
            })
            && p3_resources_ok;
        Self {
            milestone: milestone.to_string(),
            level,
            points: budget.total_points_used,
            points_cap: budget.total_points_cap,
            passed: report.passed,
            attribute_only,
            full_dps,
            total_ehp,
            errors: group_error_findings(&report.findings),
            spirit_disabled,
        }
    }
}

/// Audits candidate specs of one optimizer run under the run's profile and point rules.
pub(super) struct PlanAuditor<'a> {
    pub res: AuditResources<'a>,
    pub source: &'a str,
    pub input_format: InputFormat,
    pub profile: &'a str,
    pub target_milestone: &'a str,
    pub strict_ws_pool: bool,
    pub upstream: &'a UpstreamPins,
}

impl PlanAuditor<'_> {
    pub(super) fn audit(
        &self,
        sup: &mut PobSupervisor,
        spec: &BuildSpec,
        milestone: &str,
    ) -> Result<AuditWithEval> {
        audit_spec_with_eval_and_context(
            sup,
            self.res,
            self.source.to_string(),
            self.input_format,
            spec,
            &AuditOptions {
                profile: Some(self.profile.to_string()),
                milestone: Some(milestone.to_string()),
                strict_ws_pool: self.strict_ws_pool,
                skip_starter_gear: false,
            },
            AuditContext {
                upstream: Some(self.upstream),
                export_index: None,
                skip_milestone_db_verify: true,
            },
        )
    }
}

pub(super) fn audit_staged_milestones(
    sup: &mut PobSupervisor,
    p: &PlanAuditor<'_>,
    spec: &BuildSpec,
    notes: &mut Vec<String>,
) -> Result<Vec<StagedAudit>> {
    let Some(target_idx) = canonical_milestone_index(p.target_milestone) else {
        return Ok(Vec::new());
    };
    if target_idx == 0 {
        return Ok(Vec::new());
    }
    let source_path = Path::new(p.source);
    let source_is_file = source_path.is_file();
    let guardrail_profile = p.res.guardrails.get(p.profile)?;
    let mut out = Vec::new();
    for (index, &name) in CANONICAL_MILESTONES[..target_idx].iter().enumerate() {
        if !p.res.milestones.milestones.contains_key(name) {
            continue;
        }
        let milestone_profile = p.res.milestones.get(name)?;
        let stage_ctx = MilestoneStageContext::full(
            milestone_profile,
            guardrail_profile,
            p.res.starter_profiles,
            p.res.graph,
            None,
            p.res.db,
            p.strict_ws_pool,
        );
        let mut staged = derive_milestone_variant(spec, None, &stage_ctx, index)
            .with_context(|| format!("staged audit: failed to derive {name}"))?;
        let spirit_disabled = if staged.skills_derived && staged.tree_validation.legal {
            let ms_ctx = milestone_profile.to_milestone_context();
            fit_derived_spirit(sup, p.res.keys, &mut staged.spec, &ms_ctx, p.res.db)
                .with_context(|| format!("staged audit: failed to fit Spirit for {name}"))?
        } else {
            Vec::new()
        };
        let report = p
            .audit(sup, &staged.spec, name)
            .with_context(|| format!("staged audit: failed to audit {name}"))?
            .report;
        out.push(StagedAudit::from_report(
            name,
            staged.level,
            &report,
            spirit_disabled,
        ));
        if source_is_file && has_sibling_milestone_override(source_path, name) {
            notes.push(format!(
                "staged audit of {name} uses the tree cut from this plan; the sibling override for {name} next to {} replaces it in export and the UI",
                p.source
            ));
        }
    }
    Ok(out)
}

pub(super) fn staged_status_clause(staged: &[StagedAudit]) -> Option<String> {
    if staged.is_empty() {
        return None;
    }
    let mut passing = Vec::new();
    let mut failing = Vec::new();
    for s in staged {
        if s.passed {
            passing.push(s.milestone.clone());
        } else if s.attribute_only {
            failing.push(format!("{} (attributes only)", s.milestone));
        } else {
            failing.push(s.milestone.clone());
        }
    }
    let body = match (passing.is_empty(), failing.is_empty()) {
        (false, false) => format!("{} pass; {} fail", passing.join(", "), failing.join(", ")),
        (false, true) => format!("{} pass", passing.join(", ")),
        (true, false) => format!("{} fail", failing.join(", ")),
        (true, true) => return None,
    };
    Some(format!("Earlier milestones: {body}."))
}
