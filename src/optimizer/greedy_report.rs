use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::tree::TreeValidationReport;

use super::greedy::CandidateTargetKind;
use super::objective::ObjectiveMetrics;

/// Trace entry for one committed greedy fill step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GreedyStepRecord {
    pub step: usize,
    pub target_node_id: u32,
    pub target_name: String,
    pub target_kind: CandidateTargetKind,
    pub added_nodes: Vec<u32>,
    pub point_cost: u32,
    pub benchmark_socket_id: Option<u32>,
    pub priority_tier: u8,
    pub barrier_reduction_per_point: f64,
    pub dps_gain_per_point: f64,
    pub ehp_gain_per_point: f64,
    pub cumulative_main_points: u32,
    pub metrics: ObjectiveMetrics,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub terms: BTreeMap<String, f64>,
}

/// Result of Step 3 greedy path-bundle fill (§6.10 step 3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GreedyFillResult {
    /// Final optimized, 100% legal, Tier-C-verified `BuildSpec`.
    pub spec: BuildSpec,
    pub seed: u64,
    pub benchmark_jewel_used: String,
    pub benchmark_jewel_sockets: Vec<u32>,
    pub initial_points_used: u32,
    pub final_points_used: u32,
    pub point_budget_cap: u32,
    pub initial_metrics: ObjectiveMetrics,
    pub final_metrics: ObjectiveMetrics,
    pub steps: Vec<GreedyStepRecord>,
    pub allocation_order: Vec<u32>,
    pub tier_a_evaluations: usize,
    pub tier_c_verifications: usize,
    pub tree_validation: TreeValidationReport,
}
