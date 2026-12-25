use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::guardrails::types::collect_allocated_passives;
use crate::pob::AttributeChoice;
use crate::tree::{PassiveGraph, TreeValidationReport};

use super::greedy::{ObjectiveMetrics, finite_delta};

pub(crate) const ATTR_EPS: f64 = 1e-6;
const METRIC_EPS: f64 = 1e-6;

/// Configuration for Step 4 generic attribute assignment (§6.10 step 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeSolverConfig {
    /// Enforce §6.4 Rule 3 `strict_ws_pool` during legality checks (default `false`, aligned with F4).
    pub strict_ws_pool: bool,
    /// Safety cap on outer coordinate-descent rounds (default `128`).
    pub max_rounds: usize,
    /// Allocated generic attribute nodes whose Str/Dex/Int choice the attribute solvers never change.
    pub kept_attribute_nodes: BTreeSet<u32>,
}

impl Default for AttributeSolverConfig {
    fn default() -> Self {
        Self {
            strict_ws_pool: false,
            max_rounds: 128,
            kept_attribute_nodes: BTreeSet::new(),
        }
    }
}

/// Generic attribute nodes in `spec.tree.required` that `spec` allocates with an explicit Str/Dex/Int choice.
pub fn kept_required_attribute_nodes(graph: &PassiveGraph, spec: &BuildSpec) -> BTreeSet<u32> {
    let attrs = &spec.tree.attributes;
    let explicit: BTreeSet<u32> = [&attrs.str, &attrs.dex, &attrs.int]
        .into_iter()
        .flatten()
        .copied()
        .collect();
    let mut kept = collect_allocated_passives(spec, None);
    kept.retain(|id| {
        spec.tree.required.contains(id)
            && explicit.contains(id)
            && !attrs.other.contains_key(id)
            && graph.node(*id).is_some_and(|n| n.is_generic_attribute)
    });
    kept
}

pub(crate) fn collect_allocated_generic_nodes(
    graph: &PassiveGraph,
    spec: &BuildSpec,
) -> Vec<GenericAttrNode> {
    let mut nodes: BTreeMap<u32, u8> = BTreeMap::new();
    for (ws, list) in [
        (0u8, &spec.tree.nodes),
        (1u8, &spec.tree.weapon_set_1),
        (2u8, &spec.tree.weapon_set_2),
        (3u8, &spec.tree.weapon_set_3),
    ] {
        for &nid in list {
            if !spec.tree.attributes.other.contains_key(&nid)
                && graph.node(nid).is_some_and(|n| n.is_generic_attribute)
            {
                nodes.entry(nid).or_insert(ws);
            }
        }
    }
    nodes
        .into_iter()
        .map(|(node_id, weapon_set)| GenericAttrNode {
            node_id,
            weapon_set,
        })
        .collect()
}

pub(crate) fn build_assignment_map(
    spec: &BuildSpec,
    generic_nodes: &[GenericAttrNode],
) -> BTreeMap<u32, AttributeChoice> {
    let mut map = BTreeMap::new();
    let str_set: BTreeSet<u32> = spec.tree.attributes.str.iter().copied().collect();
    let dex_set: BTreeSet<u32> = spec.tree.attributes.dex.iter().copied().collect();
    let int_set: BTreeSet<u32> = spec.tree.attributes.int.iter().copied().collect();

    for n in generic_nodes {
        let choice = if str_set.contains(&n.node_id) {
            AttributeChoice::Strength
        } else if dex_set.contains(&n.node_id) {
            AttributeChoice::Dexterity
        } else if int_set.contains(&n.node_id) {
            AttributeChoice::Intelligence
        } else {
            AttributeChoice::Strength
        };
        map.insert(n.node_id, choice);
    }
    map
}

pub(crate) fn movable_generic_nodes(
    generic_nodes: &[GenericAttrNode],
    kept: &BTreeSet<u32>,
) -> Vec<GenericAttrNode> {
    generic_nodes
        .iter()
        .copied()
        .filter(|n| !kept.contains(&n.node_id))
        .collect()
}

/// Attribute totals, requirements, deficits, and PoB2 requirement warnings for one weapon set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeaponSetAttrState {
    pub weapon_set: u8,
    pub str_val: f64,
    pub dex_val: f64,
    pub int_val: f64,
    pub req_str: f64,
    pub req_dex: f64,
    pub req_int: f64,
    pub str_deficit: f64,
    pub dex_deficit: f64,
    pub int_deficit: f64,
    #[serde(default)]
    pub requirement_warnings: Vec<String>,
}

impl WeaponSetAttrState {
    pub fn deficit_for(&self, attr: AttributeChoice) -> f64 {
        match attr {
            AttributeChoice::Strength => self.str_deficit,
            AttributeChoice::Dexterity => self.dex_deficit,
            AttributeChoice::Intelligence => self.int_deficit,
        }
    }

    pub(super) fn value_mut(&mut self, attr: AttributeChoice) -> &mut f64 {
        match attr {
            AttributeChoice::Strength => &mut self.str_val,
            AttributeChoice::Dexterity => &mut self.dex_val,
            AttributeChoice::Intelligence => &mut self.int_val,
        }
    }

    pub fn surplus_for(&self, attr: AttributeChoice) -> f64 {
        match attr {
            AttributeChoice::Strength => self.str_val - self.req_str,
            AttributeChoice::Dexterity => self.dex_val - self.req_dex,
            AttributeChoice::Intelligence => self.int_val - self.req_int,
        }
    }
}

/// Aggregated attribute requirement snapshot across all active weapon sets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttributeDeficitSnapshot {
    pub per_weapon_set: BTreeMap<u8, WeaponSetAttrState>,
    pub total_deficit: f64,
    pub req_warning_count: usize,
    pub all_requirements_met: bool,
}

impl AttributeDeficitSnapshot {
    /// Returns the minimum surplus of `attr` across every active weapon set affected by a node in
    /// `node_ws` (Set 0 affects all active weapon sets; Set *k* affects only Set *k*).
    pub(crate) fn min_affected_surplus(&self, node_ws: u8, attr: AttributeChoice) -> f64 {
        let mut min_s = f64::INFINITY;
        for (&ws, st) in &self.per_weapon_set {
            if node_ws == 0 || node_ws == ws {
                min_s = min_s.min(st.surplus_for(attr));
            }
        }
        if min_s.is_infinite() { 0.0 } else { min_s }
    }

    /// Returns the total deficit of `attr` across every active weapon set affected by `node_ws`.
    pub(crate) fn affected_deficit(&self, node_ws: u8, attr: AttributeChoice) -> f64 {
        self.per_weapon_set
            .iter()
            .filter(|&(&ws, _)| node_ws == 0 || node_ws == ws)
            .map(|(_, st)| st.deficit_for(attr))
            .sum()
    }
}

/// Result of Step 4 generic attribute assignment (§6.10 step 4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttributeSolverResult {
    /// Final 100% legal, Tier-C-verified `BuildSpec` with optimized `tree.attributes`.
    pub spec: BuildSpec,
    pub generic_nodes_count: usize,
    pub initial_deficits: AttributeDeficitSnapshot,
    pub final_deficits: AttributeDeficitSnapshot,
    pub initial_metrics: ObjectiveMetrics,
    pub final_metrics: ObjectiveMetrics,
    pub changes_made: usize,
    pub tier_b_mutations: usize,
    /// Final `(str_count, dex_count, int_count)` across allocated generic attribute nodes.
    pub final_counts: (usize, usize, usize),
    pub tree_validation: TreeValidationReport,
}

/// Outcome of joint target + starter attribute reconciliation (`solve_attributes_joint`, M14).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JointAttributeSolveResult {
    pub accepted: bool,
    pub spec: BuildSpec,
    pub changes_made: usize,
    pub starter_before: AttributeDeficitSnapshot,
    pub starter_after: AttributeDeficitSnapshot,
    pub target_before: AttributeDeficitSnapshot,
    pub target_after: AttributeDeficitSnapshot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GenericAttrNode {
    pub(crate) node_id: u32,
    pub(crate) weapon_set: u8,
}

#[derive(Debug, Clone)]
pub(crate) struct EvalSnapshot {
    pub(crate) deficits: AttributeDeficitSnapshot,
    pub(crate) metrics: ObjectiveMetrics,
}

pub(crate) struct SymmetricStepMove {
    pub(crate) weapon_set: u8,
    pub(crate) from_attr: AttributeChoice,
    pub(crate) to_attr: AttributeChoice,
    pub(crate) step_from_loss: f64,
    pub(crate) step_to_gain: f64,
}

pub(crate) struct SymmetricSolveState<'a> {
    pub(crate) generic_nodes: &'a [GenericAttrNode],
    pub(crate) loaded_base: &'a BTreeMap<u32, AttributeChoice>,
    pub(crate) assignments: &'a mut BTreeMap<u32, AttributeChoice>,
    pub(crate) state: &'a mut EvalSnapshot,
    pub(crate) changes_made: &'a mut usize,
}

pub(crate) const ALL_ATTRS: [AttributeChoice; 3] = [
    AttributeChoice::Strength,
    AttributeChoice::Dexterity,
    AttributeChoice::Intelligence,
];

/// Position of `a` in [`ALL_ATTRS`].
pub(crate) fn attr_rank(a: AttributeChoice) -> usize {
    match a {
        AttributeChoice::Strength => 0,
        AttributeChoice::Dexterity => 1,
        AttributeChoice::Intelligence => 2,
    }
}

/// Lower total deficit first, then fewer requirement warnings, then [`compare_objective_metrics`].
pub(crate) fn compare_deficits(a: &EvalSnapshot, b: &EvalSnapshot) -> Ordering {
    let (da, db) = (&a.deficits, &b.deficits);
    if (da.total_deficit - db.total_deficit).abs() > ATTR_EPS {
        return db.total_deficit.total_cmp(&da.total_deficit);
    }
    db.req_warning_count
        .cmp(&da.req_warning_count)
        .then_with(|| compare_objective_metrics(&a.metrics, &b.metrics))
}

/// Lexicographic comparison of two [`ObjectiveMetrics`] snapshots:
/// 1. Lower guardrail `barrier_violation` (feasibility first!)
/// 2. Higher `boss_full_dps`
/// 3. Higher `total_ehp`
/// 4. Higher `life + energy_shield`
pub(crate) fn compare_objective_metrics(a: &ObjectiveMetrics, b: &ObjectiveMetrics) -> Ordering {
    [
        b.barrier_violation - a.barrier_violation,
        finite_delta(a.boss_full_dps, b.boss_full_dps),
        finite_delta(a.total_ehp, b.total_ehp),
        (a.life + a.energy_shield) - (b.life + b.energy_shield),
    ]
    .into_iter()
    .find(|diff| diff.abs() > METRIC_EPS)
    .map_or(Ordering::Equal, |diff| diff.total_cmp(&0.0))
}
