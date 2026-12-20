use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;

use crate::buildspec::BuildSpec;
use crate::db::CoverageOverallStatus;
use crate::guardrails::{AuditHeadlineReport, AuditReport, PointsHeadline};
use crate::pob::headline::{ReportDetail, round_to};
use crate::tree::{PassiveGraph, TreeViolation, WeaponSetSplitReport};

use super::anoint::AnointReport;
use super::objective::ObjectiveMetrics;
use super::provenance::{PickProvenance, ReasonKind};
use super::provenance_read::{plan_why_map, provenance_path_for};
use super::staged_audit::StagedAudit;
use super::types::{OptimizeReport, SolveTreeReport};

const HEADLINE_ANOINT_ROWS: usize = 3;

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

/// Compact objective summary shared by [`OptimizeHeadlineReport`] and [`SolveTreeHeadlineReport`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ObjectiveHeadline {
    pub feasible: bool,
    pub full_dps: f64,
    pub clear_dps: f64,
    pub clear_dps_floor: f64,
    pub total_ehp: f64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub deficits: BTreeMap<String, f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beats_backbone: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dps_gain_vs_backbone_pct: Option<f64>,
}

impl ObjectiveHeadline {
    fn from_metrics(
        m: &ObjectiveMetrics,
        beats_backbone: Option<bool>,
        dps_gain_vs_backbone_pct: Option<f64>,
    ) -> Self {
        let mut deficits = BTreeMap::new();
        for (key, value) in [
            ("resist", m.resist_deficit),
            ("max_hit", m.max_hit_deficit),
            ("recovery", m.recovery_deficit),
            ("resource", m.resource_deficit),
            ("clear", m.clear_dps_deficit),
        ] {
            if value > 0.0005 {
                deficits.insert(key.to_string(), round_to(value, 3));
            }
        }
        for (key, value) in [
            ("str", m.str_deficit),
            ("dex", m.dex_deficit),
            ("int", m.int_deficit),
        ] {
            if value >= 1.0 {
                deficits.insert(key.to_string(), round_to(value, 0));
            }
        }
        Self {
            feasible: m.feasible,
            full_dps: round_to(m.boss_full_dps, 1),
            clear_dps: round_to(m.clear_primary_dps, 1),
            clear_dps_floor: round_to(m.clear_dps_floor, 1),
            total_ehp: round_to(m.total_ehp, 1),
            deficits,
            beats_backbone,
            dps_gain_vs_backbone_pct: dps_gain_vs_backbone_pct.map(|v| round_to(v, 2)),
        }
    }
}

/// Compact explanation for a greedy or weapon-set-split passive pick.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PickHeadline {
    pub id: u32,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<usize>,
    #[serde(skip_serializing_if = "is_zero_u8")]
    pub weapon_set: u8,
    pub why: String,
}

/// Node counts grouped by provenance [`ReasonKind`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NodeKindCounts {
    pub required: usize,
    pub quest: usize,
    pub ascendancy: usize,
    pub backbone: usize,
    pub greedy: usize,
    pub travel: usize,
    pub ws_split: usize,
    pub unexplained: usize,
}

/// Compact summary of the Stage 6 amulet anoint stage.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AnointHeadline {
    pub applied: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier_c_verified: Option<bool>,
    pub top: Vec<AnointHeadlineRow>,
}

/// Compact row for a top amulet anoint recommendation.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AnointHeadlineRow {
    pub rank: usize,
    pub node_id: u32,
    pub name: String,
    pub full_dps_pct: Option<f64>,
    pub total_ehp_pct: Option<f64>,
    pub recipe: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<CoverageOverallStatus>,
}

/// Compact summary of the Stage 5 weapon-set split stage.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WeaponSetSplitHeadline {
    pub applied: bool,
    pub moves: usize,
    pub dps_gain_pct: f64,
}

/// Compact per-milestone audit summary for [`OptimizeHeadlineReport`].
#[derive(Debug, Clone, Serialize)]
pub struct StagedAuditHeadline {
    pub milestone: String,
    pub passed: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub attribute_only: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub codes: Vec<String>,
}

/// Compact projection of [`OptimizeReport`] returned by MCP `optimize` by default.
#[derive(Debug, Clone, Serialize)]
pub struct OptimizeHeadlineReport {
    pub detail: ReportDetail,
    pub passed: bool,
    pub audit_passed: bool,
    pub clear_dps_floor_met: bool,
    pub engine_unverified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aborted_reason: Option<String>,
    pub input: String,
    pub profile: String,
    pub milestone: String,
    pub seed: u64,
    pub tree_legal: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tree_violations: Vec<TreeViolation>,
    pub points: PointsHeadline,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objective: Option<ObjectiveHeadline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audit: Option<AuditHeadlineReport>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub staged_audits: Vec<StagedAuditHeadline>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub picks: Vec<PickHeadline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_kinds: Option<NodeKindCounts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anoint: Option<AnointHeadline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weapon_set_split: Option<WeaponSetSplitHeadline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written_spec_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance_file: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    pub duration_ms: u64,
}

/// Compact projection of [`SolveTreeReport`] returned by MCP `solve_tree` by default.
#[derive(Debug, Clone, Serialize)]
pub struct SolveTreeHeadlineReport {
    pub detail: ReportDetail,
    pub solved: bool,
    pub engine_unverified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aborted_reason: Option<String>,
    pub input: String,
    pub profile: String,
    pub milestone: String,
    pub seed: u64,
    pub tree_legal: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tree_violations: Vec<TreeViolation>,
    pub points: PointsHeadline,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objective: Option<ObjectiveHeadline>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub picks: Vec<PickHeadline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_kinds: Option<NodeKindCounts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weapon_set_split: Option<WeaponSetSplitHeadline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written_spec_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance_file: Option<String>,
    pub duration_ms: u64,
}

fn project_provenance(
    provenance: Option<&PickProvenance>,
    graph: &PassiveGraph,
    spec: &BuildSpec,
) -> (Vec<PickHeadline>, Option<NodeKindCounts>) {
    let Some(prov) = provenance else {
        return (Vec::new(), None);
    };
    let why = plan_why_map(prov, graph, spec);
    let mut kinds = NodeKindCounts::default();
    let mut picks = Vec::new();
    for (&id, reason) in &prov.nodes {
        match reason.kind {
            ReasonKind::Required => kinds.required += 1,
            ReasonKind::Quest => kinds.quest += 1,
            ReasonKind::Ascendancy => kinds.ascendancy += 1,
            ReasonKind::Backbone => kinds.backbone += 1,
            ReasonKind::Greedy => kinds.greedy += 1,
            ReasonKind::Travel => kinds.travel += 1,
            ReasonKind::WsSplit => kinds.ws_split += 1,
            ReasonKind::Unexplained => kinds.unexplained += 1,
        }
        if matches!(reason.kind, ReasonKind::Greedy | ReasonKind::WsSplit) {
            picks.push(PickHeadline {
                id,
                name: reason.name.clone(),
                step: reason.step,
                weapon_set: reason.weapon_set,
                why: why.get(&id).cloned().unwrap_or_default(),
            });
        }
    }
    picks.sort_by_key(|p| (p.step.is_none(), p.step, p.id));
    (picks, Some(kinds))
}

fn project_provenance_file(
    written_spec_path: Option<&str>,
    provenance: Option<&PickProvenance>,
) -> Option<String> {
    match (written_spec_path, provenance) {
        (Some(path), Some(_)) => Some(provenance_path_for(Path::new(path)).display().to_string()),
        _ => None,
    }
}

fn project_staged_audits(staged: &[StagedAudit]) -> Vec<StagedAuditHeadline> {
    staged
        .iter()
        .map(|s| {
            let mut codes = Vec::new();
            for err in &s.errors {
                if !codes.contains(&err.code) {
                    codes.push(err.code.clone());
                }
            }
            StagedAuditHeadline {
                milestone: s.milestone.clone(),
                passed: s.passed,
                attribute_only: s.attribute_only,
                codes,
            }
        })
        .collect()
}

fn project_ws_split(ws: Option<&WeaponSetSplitReport>) -> Option<WeaponSetSplitHeadline> {
    ws.map(|w| WeaponSetSplitHeadline {
        applied: w.applied,
        moves: w.moves.len(),
        dps_gain_pct: round_to(w.total_dps_gain_pct, 2),
    })
}

fn project_anoint(
    anoint: Option<&AnointReport>,
    provenance: Option<&PickProvenance>,
) -> Option<AnointHeadline> {
    anoint.map(|an| AnointHeadline {
        applied: provenance.is_some_and(|p| p.run.anoint.is_some()),
        tier_c_verified: an.top_tier_c_verification.as_ref().map(|v| v.verified),
        top: an
            .recommendations
            .iter()
            .take(HEADLINE_ANOINT_ROWS)
            .map(|r| AnointHeadlineRow {
                rank: r.rank,
                node_id: r.node_id,
                name: r.name.clone(),
                full_dps_pct: r.full_dps.pct.map(|v| round_to(v, 2)),
                total_ehp_pct: r.total_ehp.pct.map(|v| round_to(v, 2)),
                recipe: r.recipe.clone(),
                coverage: (r.coverage_status != CoverageOverallStatus::Full)
                    .then_some(r.coverage_status),
            })
            .collect(),
    })
}

impl OptimizeReport {
    pub fn headline(&self, graph: &PassiveGraph) -> OptimizeHeadlineReport {
        let (picks, node_kinds) = project_provenance(self.provenance.as_ref(), graph, &self.spec);
        let objective = self.objective.as_ref().map(|obj| {
            ObjectiveHeadline::from_metrics(
                &obj.final_metrics,
                Some(obj.beats_backbone),
                obj.boss_dps_gain_pct,
            )
        });
        let provenance_file =
            project_provenance_file(self.written_spec_path.as_deref(), self.provenance.as_ref());
        OptimizeHeadlineReport {
            detail: ReportDetail::Headline,
            passed: self.passed,
            audit_passed: self.audit_passed,
            clear_dps_floor_met: self.clear_dps_floor_met,
            engine_unverified: self.engine_unverified,
            aborted_reason: self.aborted_reason.clone(),
            input: self.input.clone(),
            profile: self.profile.clone(),
            milestone: self.milestone.clone(),
            seed: self.seed,
            tree_legal: self.tree_legality.legal,
            tree_violations: self.tree_legality.violations.clone(),
            points: PointsHeadline::from_budget(&self.tree_legality.budget),
            objective,
            audit: self.final_audit.as_ref().map(AuditReport::headline),
            staged_audits: project_staged_audits(&self.staged_audits),
            picks,
            node_kinds,
            anoint: project_anoint(self.anoint.as_ref(), self.provenance.as_ref()),
            weapon_set_split: project_ws_split(self.weapon_set_split.as_ref()),
            written_spec_path: self.written_spec_path.clone(),
            provenance_file,
            notes: self.notes.clone(),
            duration_ms: self.timings_ms.total_ms,
        }
    }
}

impl SolveTreeReport {
    pub fn headline(&self, graph: &PassiveGraph) -> SolveTreeHeadlineReport {
        let (picks, node_kinds) = project_provenance(self.provenance.as_ref(), graph, &self.spec);
        let objective = self
            .attributes
            .as_ref()
            .map(|a| &a.final_metrics)
            .or_else(|| self.greedy_fill.as_ref().map(|g| &g.final_metrics))
            .map(|m| ObjectiveHeadline::from_metrics(m, None, None));
        let provenance_file =
            project_provenance_file(self.written_spec_path.as_deref(), self.provenance.as_ref());
        SolveTreeHeadlineReport {
            detail: ReportDetail::Headline,
            solved: self.solved,
            engine_unverified: self.engine_unverified,
            aborted_reason: self.aborted_reason.clone(),
            input: self.input.clone(),
            profile: self.profile.clone(),
            milestone: self.milestone.clone(),
            seed: self.seed,
            tree_legal: self.tree_legality.legal,
            tree_violations: self.tree_legality.violations.clone(),
            points: PointsHeadline::from_budget(&self.tree_legality.budget),
            objective,
            picks,
            node_kinds,
            weapon_set_split: project_ws_split(self.weapon_set_split.as_ref()),
            written_spec_path: self.written_spec_path.clone(),
            provenance_file,
            duration_ms: self.timings_ms.total_ms,
        }
    }
}
