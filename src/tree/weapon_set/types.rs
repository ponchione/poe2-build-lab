use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, MilestoneContext};
use crate::config::WorkspacePaths;
use crate::db::IndexDb;
use crate::guardrails::{
    AuditResources, GuardrailProfile, GuardrailsFile, MilestonesFile, OutputKeyRegistry,
    Pass5ResourcesReport, SurvivabilityFloors,
};
use crate::pob::AttributeChoice;
use crate::tree::{EngineTreeGrants, PassiveGraph, PointBudgetSummary, TreeValidationReport};

use super::snapshot::WsSnapshot;

/// Shared read-only resources required by [`optimize_weapon_set_split`].
#[derive(Clone, Copy)]
pub struct WeaponSetSplitResources<'a> {
    pub paths: &'a WorkspacePaths,
    pub graph: &'a PassiveGraph,
    pub db: Option<&'a IndexDb>,
    pub keys: &'a OutputKeyRegistry,
    pub milestones: &'a MilestonesFile,
    pub guardrails: &'a GuardrailsFile,
}

impl<'a> WeaponSetSplitResources<'a> {
    pub fn from_audit(res: AuditResources<'a>) -> Self {
        Self {
            paths: res.paths,
            graph: res.graph,
            db: Some(res.db),
            keys: res.keys,
            milestones: res.milestones,
            guardrails: res.guardrails,
        }
    }
}

/// Options controlling the §6.10 step 5 weapon-set split pass.
#[derive(Debug, Clone)]
pub struct WeaponSetSplitOptions {
    /// Override guardrail profile (`balanced`, `relaxed`, `active`).
    pub profile: Option<String>,
    /// Override milestone (`act1`..`act6`, `early-maps`, `endgame`).
    pub milestone: Option<String>,
    /// Enforce §6.4 Rule 3 `strict_ws_pool` check (default `false`, aligned with F4).
    pub strict_ws_pool: bool,
    /// Optional explicit weapon sets to optimize across (defaults to active sets in `spec`).
    pub target_weapon_sets: Vec<u8>,
    /// Maximum node count for a single Set 0 leaf branch or WS expansion path bundle.
    pub max_branch_size: usize,
    /// Maximum iterative split / expansion rounds.
    pub max_rounds: usize,
    /// Minimum aggregate combat-set percentage DPS gain required to accept a move.
    pub min_dps_gain_pct: f64,
    /// Keep `spec.tree.required` nodes anchored in Set 0 so they stay active on all weapon sets.
    pub protect_required_in_set0: bool,
    /// Allow allocating unallocated WS-specialized leaf branches into freed / spare WS budget.
    pub allow_ws_expansion: bool,
    /// Deterministic cap on unallocated expansion bundles evaluated per weapon set per round.
    pub max_expansion_candidates_per_set: usize,
    /// Maximum Set 0 leaf branches paired with counter-set expansions per round.
    pub max_paired_branches: usize,
}

impl Default for WeaponSetSplitOptions {
    fn default() -> Self {
        Self {
            profile: None,
            milestone: None,
            strict_ws_pool: false,
            target_weapon_sets: Vec::new(),
            max_branch_size: 6,
            max_rounds: 6,
            min_dps_gain_pct: 0.1,
            protect_required_in_set0: true,
            allow_ws_expansion: true,
            max_expansion_candidates_per_set: 32,
            max_paired_branches: 8,
        }
    }
}

/// A connected Set 0 leaf branch that can legally be moved to a target weapon set without
/// breaking Set 0 connectivity or any other weapon set's `CanPathThroughAllocMode` path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeafBranchCandidate {
    pub root_node_id: u32,
    pub node_ids: Vec<u32>,
    pub notable_names: Vec<String>,
}

/// An unallocated shortest-path leaf bundle attached to `Set 0 ∪ WS[target_ws]` targeting an
/// unallocated notable (or direct adjacent passive) for weapon-set specialization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WsExpansionBundle {
    pub target_node_id: u32,
    pub target_name: String,
    pub is_notable: bool,
    pub node_ids: Vec<u32>,
    pub generic_attribute_nodes: Vec<u32>,
}

/// Kind of weapon-set split move accepted during optimization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeaponSetMoveKind {
    /// Allocate a set-specific unallocated branch into spare/asymmetric weapon-set budget.
    ExpandWeaponSet,
    /// Move a Set 0 leaf branch into one weapon set when removing it from other sets improves DPS.
    MoveBranchToWeaponSet,
    /// Move a Set 0 leaf branch into WS `i` and spend freed budget on a specialized branch in WS `j`.
    SplitAndExpand,
    /// Move two disjoint Set 0 leaf branches into complementary weapon sets to free passive points.
    DualBranchSplit,
}

/// Detailed record of a single accepted, Tier-C-verified weapon-set split move.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeaponSetSplitMove {
    pub round: usize,
    pub kind: WeaponSetMoveKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_to_ws: Option<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved_nodes: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary_moved_to_ws: Option<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secondary_moved_nodes: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_to_ws: Option<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_nodes: Vec<u32>,
    pub ws_dps_before: BTreeMap<u8, f64>,
    pub ws_dps_after: BTreeMap<u8, f64>,
    pub net_dps_gain_pct: f64,
    pub swap_ehp_drop_pct_after: f64,
    pub swap_phys_max_hit_drop_pct_after: f64,
}

/// Result returned by [`optimize_weapon_set_split`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeaponSetSplitReport {
    pub applied: bool,
    pub profile: String,
    pub milestone: String,
    pub active_weapon_sets: Vec<u8>,
    pub combat_weapon_sets: Vec<u8>,
    pub spec: BuildSpec,
    pub tree_legality: TreeValidationReport,
    pub baseline_pass5: Pass5ResourcesReport,
    pub final_pass5: Pass5ResourcesReport,
    pub baseline_ws_dps: BTreeMap<u8, f64>,
    pub final_ws_dps: BTreeMap<u8, f64>,
    pub total_dps_gain_pct: f64,
    pub moves: Vec<WeaponSetSplitMove>,
    pub tier_c_verified: bool,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone)]
pub(super) enum CandidateMovePlan {
    Expand {
        target_ws: u8,
        bundle: WsExpansionBundle,
        chosen_attributes: BTreeMap<u32, AttributeChoice>,
        priority_score: f64,
    },
    PureMove {
        target_ws: u8,
        branch: LeafBranchCandidate,
        priority_score: f64,
    },
    PairedSplit {
        moved_to_ws: u8,
        branch: LeafBranchCandidate,
        added_to_ws: u8,
        bundle: WsExpansionBundle,
        chosen_attributes: BTreeMap<u32, AttributeChoice>,
        priority_score: f64,
    },
    DualSplit {
        ws_a: u8,
        branch_a: LeafBranchCandidate,
        ws_b: u8,
        branch_b: LeafBranchCandidate,
        priority_score: f64,
    },
}

impl CandidateMovePlan {
    pub(super) fn priority_score(&self) -> f64 {
        match self {
            Self::Expand { priority_score, .. }
            | Self::PureMove { priority_score, .. }
            | Self::PairedSplit { priority_score, .. }
            | Self::DualSplit { priority_score, .. } => *priority_score,
        }
    }

    pub(super) fn tie_break_key(&self) -> (u8, u8, Vec<u32>, u8, Vec<u32>) {
        match self {
            Self::Expand {
                target_ws, bundle, ..
            } => (0, *target_ws, bundle.node_ids.clone(), 0, Vec::new()),
            Self::PairedSplit {
                moved_to_ws,
                branch,
                added_to_ws,
                bundle,
                ..
            } => (
                1,
                *moved_to_ws,
                branch.node_ids.clone(),
                *added_to_ws,
                bundle.node_ids.clone(),
            ),
            Self::PureMove {
                target_ws, branch, ..
            } => (2, *target_ws, branch.node_ids.clone(), 0, Vec::new()),
            Self::DualSplit {
                ws_a,
                branch_a,
                ws_b,
                branch_b,
                ..
            } => (
                3,
                *ws_a,
                branch_a.node_ids.clone(),
                *ws_b,
                branch_b.node_ids.clone(),
            ),
        }
    }
}

pub(super) struct CleanBranch {
    pub(super) target_ws: u8,
    pub(super) branch: LeafBranchCandidate,
    pub(super) b_idx: usize,
    pub(super) other_dps_delta_pct: f64,
}

pub(super) struct SplitEnv<'a> {
    pub(super) graph: &'a PassiveGraph,
    pub(super) keys: &'a OutputKeyRegistry,
    pub(super) profile: &'a GuardrailProfile,
    pub(super) floors: &'a SurvivabilityFloors,
    pub(super) db: Option<&'a IndexDb>,
    pub(super) milestone_ctx: &'a MilestoneContext,
    pub(super) active_sets: &'a [u8],
    pub(super) combat_sets: &'a [u8],
    pub(super) has_claimed_mana_sustain: bool,
    pub(super) has_claimed_life_sustain: bool,
    pub(super) opts: &'a WeaponSetSplitOptions,
    pub(super) starting_total_points: u32,
}

pub(super) struct RoundCtx<'a> {
    pub(super) spec: &'a BuildSpec,
    pub(super) grants: &'a EngineTreeGrants,
    pub(super) budget: &'a PointBudgetSummary,
    pub(super) ws_groups: &'a BTreeMap<u8, usize>,
    pub(super) snapshots: &'a BTreeMap<u8, WsSnapshot>,
}
