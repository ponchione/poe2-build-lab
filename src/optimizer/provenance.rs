use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::buildspec::{AttributeOverrides, BuildSpec};
use crate::config::UpstreamPins;
use crate::guardrails::{AuditFinding, FindingSeverity};
use crate::tree::PassiveGraph;

use super::anoint::AnointRecommendation;
use super::finalize::FinalAuditOutcome;
use super::greedy::CandidateTargetKind;
use super::staged_attrs::StagedAttributeFlip;
use super::staged_audit::StagedAudit;
use super::types::AscendancyMode;

pub const PROVENANCE_SCHEMA: u32 = 1;
pub const POE2LAB_GIT_REV: &str = env!("POE2LAB_GIT_REV");

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PickProvenance {
    pub schema: u32,
    pub run: ProvenanceRun,
    pub nodes: BTreeMap<u32, NodeReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunTool {
    Optimize,
    SolveTree,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProvenanceRun {
    pub tool: RunTool,
    pub created_at: String,
    pub input: String,
    pub seed: u64,
    pub exploration_noise: f64,
    pub profile: String,
    pub milestone: String,
    pub poe2lab_rev: String,
    pub upstream: UpstreamPins,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pob2_version: Option<String>,
    pub options: RunOptions,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit: Option<RunAudit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anoint: Option<AnointPick>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped: Vec<DroppedPick>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub staged: Vec<StagedAudit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub staged_attribute_flips: Vec<StagedAttributeFlip>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DroppedPick {
    pub node_id: u32,
    pub name: String,
    pub step: usize,
    pub terms: BTreeMap<String, f64>,
    pub removed_nodes: Vec<u32>,
    pub freed_points: u32,
    pub refill_targets: Vec<u32>,
    pub full_dps_pct: f64,
    pub total_ehp_pct: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunOptions {
    pub extra_required: Vec<u32>,
    pub blocked_nodes: Vec<u32>,
    pub ascendancy_mode: AscendancyMode,
    pub max_bundle_cost: u32,
    pub max_candidates_per_step: Option<usize>,
    pub max_main_points: Option<u32>,
    pub allow_keystones: bool,
    pub fill_remaining_small_nodes: bool,
    pub benchmark_jewel: Option<String>,
    pub strict_ws_pool: bool,
    pub allow_unverified: bool,
    pub run_weapon_set_split: bool,
    pub apply_top_anoint: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunAudit {
    pub passed: bool,
    pub audit_passed: bool,
    pub clear_dps_floor_met: bool,
    pub clear_dps: f64,
    pub clear_dps_floor: f64,
    pub full_dps: f64,
    pub total_ehp: f64,
    pub points: u32,
    pub points_cap: u32,
    pub errors: Vec<RunAuditError>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunAuditError {
    pub pass: u8,
    pub code: String,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnointPick {
    pub node_id: u32,
    pub name: String,
    pub rank: usize,
    pub full_dps_pct: Option<f64>,
    pub total_ehp_pct: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonKind {
    Required,
    Quest,
    Ascendancy,
    Backbone,
    Greedy,
    Travel,
    WsSplit,
    Unexplained,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttributeBy {
    Plan,
    Default,
    Greedy,
    Attributes,
    StarterReconcile,
    Staged,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PerPointGains {
    pub barrier: f64,
    pub dps: f64,
    pub ehp: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WsMove {
    pub round: usize,
    pub to_ws: u8,
    pub net_dps_gain_pct: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeReason {
    pub name: String,
    pub kind: ReasonKind,
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub weapon_set: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_kind: Option<CandidateTargetKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_pt: Option<PerPointGains>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub terms: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub serves: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serves_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribute: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribute_by: Option<AttributeBy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ws_move: Option<WsMove>,
}

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

pub(super) fn round_decimals(v: f64, places: i32) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    let scale = 10_f64.powi(places);
    let r = (v * scale).round() / scale;
    if r == 0.0 { 0.0 } else { r }
}

pub(super) fn override_node_attribute(
    attrs: &AttributeOverrides,
    node_id: u32,
) -> Option<&'static str> {
    if attrs.str.contains(&node_id) {
        Some("str")
    } else if attrs.dex.contains(&node_id) {
        Some("dex")
    } else if attrs.int.contains(&node_id) {
        Some("int")
    } else {
        None
    }
}

pub(super) fn spec_node_attribute(spec: &BuildSpec, node_id: u32) -> Option<&'static str> {
    override_node_attribute(&spec.tree.attributes, node_id)
}

pub(super) fn allocated_weapon_sets(spec: &BuildSpec) -> BTreeMap<u32, u8> {
    let mut out = BTreeMap::new();
    for &id in &spec.tree.nodes {
        out.insert(id, 0);
    }
    for (ws, list) in [
        (1u8, &spec.tree.weapon_set_1),
        (2u8, &spec.tree.weapon_set_2),
        (3u8, &spec.tree.weapon_set_3),
    ] {
        for &id in list {
            out.insert(id, ws);
        }
    }
    out
}

pub(super) fn resolved_node_name(
    graph: &PassiveGraph,
    class_name: &str,
    asc_id: Option<&str>,
    node_id: u32,
) -> String {
    let cls_opt = (!class_name.trim().is_empty()).then_some(class_name);
    graph
        .resolve_node_ref(node_id, cls_opt, asc_id)
        .or_else(|| graph.node(node_id))
        .map(|n| n.name.clone())
        .unwrap_or_else(|| format!("Node #{node_id}"))
}

pub(super) fn group_error_findings(findings: &[AuditFinding]) -> Vec<RunAuditError> {
    let mut errors: Vec<RunAuditError> = Vec::new();
    let mut index: BTreeMap<(u8, String), usize> = BTreeMap::new();
    for f in findings {
        if f.severity != FindingSeverity::Error {
            continue;
        }
        let key = (f.pass, f.code.clone());
        if let Some(&pos) = index.get(&key) {
            errors[pos].count += 1;
        } else {
            index.insert(key, errors.len());
            errors.push(RunAuditError {
                pass: f.pass,
                code: f.code.clone(),
                count: 1,
            });
        }
    }
    errors
}

impl RunAudit {
    pub(super) fn from_final(outcome: &FinalAuditOutcome) -> Self {
        let m = &outcome.objective.final_metrics;
        let budget = &outcome.final_audit.tree_legality.budget;
        Self {
            passed: outcome.passed,
            audit_passed: outcome.audit_passed,
            clear_dps_floor_met: outcome.clear_dps_floor_met,
            clear_dps: round_decimals(m.clear_primary_dps, 1),
            clear_dps_floor: round_decimals(m.clear_dps_floor, 1),
            full_dps: round_decimals(m.boss_full_dps, 1),
            total_ehp: round_decimals(m.total_ehp, 1),
            points: budget.total_points_used,
            points_cap: budget.total_points_cap,
            errors: group_error_findings(&outcome.final_audit.findings),
        }
    }
}

impl AnointPick {
    pub(super) fn from_recommendation(rec: &AnointRecommendation) -> Self {
        Self {
            node_id: rec.node_id,
            name: rec.name.clone(),
            rank: rec.rank,
            full_dps_pct: rec.full_dps.pct.map(|v| round_decimals(v, 2)),
            total_ehp_pct: rec.total_ehp.pct.map(|v| round_decimals(v, 2)),
        }
    }
}
