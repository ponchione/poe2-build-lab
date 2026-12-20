use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::buildspec::AttributeOverrides;

use super::attrs::{AttributeSolverConfig, AttributeSolverResult};
use super::greedy::GreedyFillConfig;
use super::greedy_report::GreedyStepRecord;
use super::objective::ObjectiveMetrics;

pub const MAX_ATTR_PRUNE_TRIALS: usize = 4;

#[derive(Debug, Clone)]
pub struct AttrPruneConfig {
    pub greedy: GreedyFillConfig,
    pub attributes: AttributeSolverConfig,
    pub user_jewel_sockets: BTreeSet<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttrPruneCandidate {
    pub node_id: u32,
    pub name: String,
    pub step: usize,
    pub dps_gain_per_point: f64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub terms: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AttrPruneScreen {
    Passed,
    NoBranch,
    DpsLoss { pct: f64 },
    Guardrail { terms: BTreeMap<String, f64> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttrPruneVerdict {
    Accepted,
    NotBetter,
    Infeasible,
    Illegal,
    PointsLeft,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttrPruneScreened {
    pub node_id: u32,
    pub options: usize,
    pub screen: AttrPruneScreen,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttrPruneTrial {
    pub node_id: u32,
    pub removed_nodes: Vec<u32>,
    pub freed_points: u32,
    pub resolved_attributes_before_refill: bool,
    pub refill_steps: Vec<GreedyStepRecord>,
    pub refill_attributes: AttributeOverrides,
    pub full_dps: f64,
    pub total_ehp: f64,
    pub full_dps_pct: f64,
    pub total_ehp_pct: f64,
    pub verdict: AttrPruneVerdict,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttrPruneReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
    pub candidates: Vec<AttrPruneCandidate>,
    pub screened: Vec<AttrPruneScreened>,
    pub trials: Vec<AttrPruneTrial>,
    pub dropped: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_candidates: Vec<u32>,
    pub initial_metrics: ObjectiveMetrics,
    pub final_metrics: ObjectiveMetrics,
    pub tier_a_evaluations: usize,
    pub tier_c_verifications: usize,
}

pub struct AttrPruneOutcome {
    pub report: AttrPruneReport,
    pub attributes: Option<AttributeSolverResult>,
}

impl AttrPruneReport {
    pub(super) fn new(candidates: &[AttrPruneCandidate], metrics: &ObjectiveMetrics) -> Self {
        Self {
            skipped: None,
            candidates: candidates.to_vec(),
            screened: Vec::new(),
            trials: Vec::new(),
            dropped: Vec::new(),
            skipped_candidates: Vec::new(),
            initial_metrics: metrics.clone(),
            final_metrics: metrics.clone(),
            tier_a_evaluations: 0,
            tier_c_verifications: 0,
        }
    }
}

pub(super) fn pct_delta(cand: f64, base: f64) -> f64 {
    if !base.is_finite() || !cand.is_finite() || base.abs() <= 1e-9 {
        return 0.0;
    }
    super::provenance::round_decimals((cand - base) / base * 100.0, 2)
}

pub(super) struct TrialOutcome<'a> {
    pub(super) resolved_before: bool,
    pub(super) refill_steps: Vec<GreedyStepRecord>,
    pub(super) refill_attributes: AttributeOverrides,
    pub(super) metrics: &'a ObjectiveMetrics,
    pub(super) verdict: AttrPruneVerdict,
}

impl AttrPruneTrial {
    pub(super) fn build(
        node_id: u32,
        removed_nodes: &[u32],
        freed_points: u32,
        incumbent: &ObjectiveMetrics,
        out: TrialOutcome<'_>,
    ) -> Self {
        Self {
            node_id,
            removed_nodes: removed_nodes.to_vec(),
            freed_points,
            resolved_attributes_before_refill: out.resolved_before,
            refill_steps: out.refill_steps,
            refill_attributes: out.refill_attributes,
            full_dps: out.metrics.boss_full_dps,
            total_ehp: out.metrics.total_ehp,
            full_dps_pct: pct_delta(out.metrics.boss_full_dps, incumbent.boss_full_dps),
            total_ehp_pct: pct_delta(out.metrics.total_ehp, incumbent.total_ehp),
            verdict: out.verdict,
        }
    }
}
