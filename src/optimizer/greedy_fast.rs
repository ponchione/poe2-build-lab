use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use crate::buildspec::BuildSpec;
use crate::pob::{DeltaResult, OutputScalar};
use crate::tree::{EngineTreeGrants, PassiveGraph, PassiveNode};

use super::greedy::{CandidateTargetKind, ObjectiveMetrics, PathBundle};

const INERT_EPS: f64 = 1e-9;

/// Tracks greedy target nodes whose previous evaluation yielded strictly zero delta across every
/// DPS, EHP, max-hit, pool, resource, barrier, resist, recovery, and attribute output.
///
/// Targets are automatically re-enabled whenever their `point_cost` decreases, a keystone /
/// jewel socket / grant / variant / conversion node is committed, or all non-inert candidates
/// return no winner.
#[derive(Debug, Default, Clone)]
pub(crate) struct InertTargetTracker {
    inert_cost_by_target: HashMap<u32, u32>,
}

impl InertTargetTracker {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn is_skipped(&self, target_node_id: u32, current_point_cost: u32) -> bool {
        self.inert_cost_by_target
            .get(&target_node_id)
            .is_some_and(|&recorded_cost| current_point_cost >= recorded_cost)
    }

    pub(crate) fn mark_inert(&mut self, target_node_id: u32, point_cost: u32) {
        self.inert_cost_by_target.insert(target_node_id, point_cost);
    }

    pub(crate) fn mark_active(&mut self, target_node_id: u32) {
        self.inert_cost_by_target.remove(&target_node_id);
    }

    pub(crate) fn clear(&mut self) {
        self.inert_cost_by_target.clear();
    }

    pub(crate) fn partition_candidates(
        &self,
        candidates: Vec<PathBundle>,
    ) -> (Vec<PathBundle>, Vec<PathBundle>) {
        let mut active = Vec::with_capacity(candidates.len());
        let mut skipped = Vec::new();
        for b in candidates {
            if self.is_skipped(b.target_node_id, b.point_cost) {
                skipped.push(b);
            } else {
                active.push(b);
            }
        }
        (active, skipped)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.inert_cost_by_target.len()
    }
}

/// Snapshot of raw base outputs used alongside [`ObjectiveMetrics`] to verify that an inert
/// candidate truly caused zero change across attributes, resistances, and recovery as well.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct BaseRawScalarSnapshot {
    pub(crate) str_val: f64,
    pub(crate) dex_val: f64,
    pub(crate) int_val: f64,
    pub(crate) fire_res: f64,
    pub(crate) cold_res: f64,
    pub(crate) light_res: f64,
    pub(crate) chaos_res: f64,
    pub(crate) life_regen: f64,
    pub(crate) es_regen: f64,
    pub(crate) life_recoup: f64,
    pub(crate) es_recoup: f64,
    pub(crate) es_recharge: f64,
    pub(crate) mana_regen: f64,
    pub(crate) mana_leech: f64,
    pub(crate) mana_cost: f64,
    pub(crate) life_cost: f64,
    pub(crate) es_cost: f64,
}

impl BaseRawScalarSnapshot {
    pub(crate) fn from_maps(outputs: &BTreeMap<String, OutputScalar>) -> Self {
        let g = |k: &str| outputs.get(k).and_then(OutputScalar::as_f64).unwrap_or(0.0);
        Self {
            str_val: g("Str"),
            dex_val: g("Dex"),
            int_val: g("Int"),
            fire_res: g("FireResist"),
            cold_res: g("ColdResist"),
            light_res: g("LightningResist"),
            chaos_res: g("ChaosResist"),
            life_regen: g("LifeRegenRecovery"),
            es_regen: g("EnergyShieldRegenRecovery"),
            life_recoup: g("LifeRecoupRecoveryAvg"),
            es_recoup: g("EnergyShieldRecoupRecoveryAvg"),
            es_recharge: g("EnergyShieldRecharge"),
            mana_regen: g("ManaRegenRecovery"),
            mana_leech: g("ManaLeechRateTotal"),
            mana_cost: g("ManaPerSecondCost"),
            life_cost: g("LifePerSecondCost"),
            es_cost: g("ESPerSecondCost"),
        }
    }

    pub(crate) fn matches_delta(&self, delta: &DeltaResult) -> bool {
        let eq = |base_v: f64, key: &str| {
            let cand_v = delta.get_f64(key).unwrap_or(0.0);
            (cand_v - base_v).abs() <= INERT_EPS
        };
        eq(self.str_val, "Str")
            && eq(self.dex_val, "Dex")
            && eq(self.int_val, "Int")
            && eq(self.fire_res, "FireResist")
            && eq(self.cold_res, "ColdResist")
            && eq(self.light_res, "LightningResist")
            && eq(self.chaos_res, "ChaosResist")
            && eq(self.life_regen, "LifeRegenRecovery")
            && eq(self.es_regen, "EnergyShieldRegenRecovery")
            && eq(self.life_recoup, "LifeRecoupRecoveryAvg")
            && eq(self.es_recoup, "EnergyShieldRecoupRecoveryAvg")
            && eq(self.es_recharge, "EnergyShieldRecharge")
            && eq(self.mana_regen, "ManaRegenRecovery")
            && eq(self.mana_leech, "ManaLeechRateTotal")
            && eq(self.mana_cost, "ManaPerSecondCost")
            && eq(self.life_cost, "LifePerSecondCost")
            && eq(self.es_cost, "ESPerSecondCost")
    }
}

pub(crate) fn is_strictly_inert_candidate(
    base: &ObjectiveMetrics,
    cand: &ObjectiveMetrics,
    base_raw: Option<&BaseRawScalarSnapshot>,
    delta: &DeltaResult,
) -> bool {
    let f_eq = |a: f64, b: f64| {
        (a.is_infinite() && b.is_infinite() && a.is_sign_positive() == b.is_sign_positive())
            || (a - b).abs() <= INERT_EPS
    };
    let metrics_identical = f_eq(cand.boss_full_dps, base.boss_full_dps)
        && f_eq(cand.clear_primary_dps, base.clear_primary_dps)
        && f_eq(cand.total_ehp, base.total_ehp)
        && f_eq(cand.phys_max_hit, base.phys_max_hit)
        && f_eq(cand.min_elem_max_hit, base.min_elem_max_hit)
        && f_eq(cand.chaos_max_hit, base.chaos_max_hit)
        && f_eq(cand.life, base.life)
        && f_eq(cand.energy_shield, base.energy_shield)
        && f_eq(cand.spirit_unreserved, base.spirit_unreserved)
        && f_eq(cand.mana_unreserved, base.mana_unreserved)
        && f_eq(cand.barrier_violation, base.barrier_violation)
        && f_eq(cand.str_deficit, base.str_deficit)
        && f_eq(cand.dex_deficit, base.dex_deficit)
        && f_eq(cand.int_deficit, base.int_deficit);
    metrics_identical && base_raw.is_some_and(|raw| raw.matches_delta(delta))
}

pub(crate) fn node_requires_tier_c_flush(node: &PassiveNode) -> bool {
    node.is_keystone
        || node.is_jewel_socket
        || node.is_multiple_choice
        || node.is_multiple_choice_option
        || node.is_multiple_choice_variant
        || node.granted_passive_points > 0
        || node.weapon_passive_points_granted > 0
        || node.passive_points_granted != 0
        || node.grants_additional_weapon_set
        || !node.alternate_class_starts.is_empty()
        || node.allocate_from_keystone_radius_index.is_some()
}

pub(crate) fn committed_bundle_invalidates_inert(
    graph: &PassiveGraph,
    class_name: Option<&str>,
    asc_id: Option<&str>,
    bundle: &PathBundle,
) -> bool {
    if bundle.target_kind == CandidateTargetKind::Keystone
        || bundle.target_kind == CandidateTargetKind::JewelSocket
        || bundle.benchmark_socket_id.is_some()
    {
        return true;
    }
    bundle.nodes.iter().any(|&nid| {
        graph
            .resolve_node_ref(nid, class_name, asc_id)
            .is_some_and(|node| {
                node_requires_tier_c_flush(node)
                    || node.clean_stats.iter().any(|line| {
                        let lower = line.to_ascii_lowercase();
                        lower.contains("convert")
                            || lower.contains("instead")
                            || lower.contains("applies to")
                            || lower.contains("also apply")
                            || lower.contains("transforms")
                            || lower.contains("gains")
                    })
            })
    })
}

pub(crate) fn spec_has_potential_radius_jewel(spec: &BuildSpec) -> bool {
    if spec.tree.nodes.contains(&32905) {
        return true;
    }
    if spec.tree.jewels.is_empty() {
        return false;
    }
    let socketed_keys: BTreeSet<&str> = spec.tree.jewels.values().map(String::as_str).collect();
    spec.items.iter().any(|it| {
        if !socketed_keys.contains(it.key.as_str()) {
            return false;
        }
        let lower = it.raw.to_ascii_lowercase();
        lower.contains("radius")
            || lower.contains("time-lost")
            || lower.contains("timeless")
            || lower.contains("split personality")
            || lower.contains("controlled metamorphosis")
            || lower.contains("from nothing")
            || lower.contains("voices")
            || lower.contains("diamond")
    })
}

pub(crate) fn spec_matches_boss_scoring(spec: &BuildSpec) -> bool {
    let has_boss_role = spec
        .skills
        .iter()
        .any(|g| g.enabled && g.role.eq_ignore_ascii_case("boss"));
    if has_boss_role {
        spec.skills
            .iter()
            .all(|g| g.full_dps == (g.enabled && g.role.eq_ignore_ascii_case("boss")))
    } else {
        spec.skills.iter().any(|g| g.enabled && g.full_dps)
            || !spec.skills.iter().any(|g| g.enabled)
    }
}

pub(crate) fn collect_connected_subset(
    graph: &PassiveGraph,
    roots: &BTreeSet<u32>,
    allowed: &BTreeSet<u32>,
) -> BTreeSet<u32> {
    let mut connected = BTreeSet::new();
    let mut queue: VecDeque<u32> = roots.iter().copied().collect();
    while let Some(u) = queue.pop_front() {
        for &v in graph.neighbors(u) {
            if allowed.contains(&v) && connected.insert(v) {
                queue.push_back(v);
            }
        }
    }
    connected
}

pub(crate) fn order_bundle_nodes_bfs(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    engine_grants: &EngineTreeGrants,
    bundle_nodes: &[u32],
) -> Vec<u32> {
    if bundle_nodes.len() <= 1 {
        return bundle_nodes.to_vec();
    }
    let mut remaining: BTreeSet<u32> = bundle_nodes.iter().copied().collect();
    let alloc_main: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&id| {
            graph
                .node(id)
                .is_some_and(|n| n.ascendancy_id.is_none() && !n.is_start_node() && !n.is_blighted)
        })
        .collect();
    let mut roots: BTreeSet<u32> = BTreeSet::new();
    if let Some(cls) = graph.class(&spec.character.class) {
        roots.insert(cls.start_node_id);
    }
    for &alt in &engine_grants.alternate_class_start_nodes {
        if graph.node(alt).is_some_and(PassiveNode::is_class_start) {
            roots.insert(alt);
        }
    }
    let mut visited: BTreeSet<u32> = collect_connected_subset(graph, &roots, &alloc_main);
    visited.extend(roots.iter().copied());
    let mut queue: VecDeque<u32> = visited.iter().copied().collect();
    let mut ordered: Vec<u32> = Vec::with_capacity(remaining.len());

    while let Some(u) = queue.pop_front() {
        let mut nbrs: Vec<u32> = graph.neighbors(u).to_vec();
        nbrs.sort_unstable();
        for v in nbrs {
            if remaining.remove(&v) {
                visited.insert(v);
                ordered.push(v);
                queue.push_back(v);
            } else if alloc_main.contains(&v) && visited.insert(v) {
                queue.push_back(v);
            }
        }
    }
    for leftover in remaining {
        ordered.push(leftover);
    }
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_bundle(id: u32, cost: u32, kind: CandidateTargetKind) -> PathBundle {
        PathBundle {
            target_node_id: id,
            target_name: format!("Node {id}"),
            target_kind: kind,
            nodes: vec![id],
            generic_attribute_nodes: Vec::new(),
            point_cost: cost,
            benchmark_socket_id: None,
        }
    }

    #[test]
    fn inert_tracker_reenables_on_cost_drop_and_clear() {
        let mut tracker = InertTargetTracker::new();
        tracker.mark_inert(101, 4);
        tracker.mark_inert(202, 2);

        assert!(tracker.is_skipped(101, 4));
        assert!(tracker.is_skipped(101, 5));
        assert!(!tracker.is_skipped(101, 3));
        assert!(tracker.is_skipped(202, 2));

        let (active, skipped) = tracker.partition_candidates(vec![
            dummy_bundle(101, 3, CandidateTargetKind::Notable),
            dummy_bundle(202, 2, CandidateTargetKind::Notable),
            dummy_bundle(303, 2, CandidateTargetKind::Notable),
        ]);
        assert_eq!(active.len(), 2);
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].target_node_id, 202);

        tracker.clear();
        assert_eq!(tracker.len(), 0);
        assert!(!tracker.is_skipped(202, 2));
    }

    #[test]
    fn committed_bundle_invalidates_inert_on_keystone_socket_and_conversion() {
        let paths = crate::config::WorkspacePaths::discover(None).expect("discover workspace");
        let graph = PassiveGraph::load_from_workspace(&paths).expect("load passive graph");

        let keystone_id = graph
            .nodes()
            .values()
            .find(|n| n.is_keystone)
            .map(|n| n.skill_id)
            .expect("keystone exists");
        let ks_bundle = dummy_bundle(keystone_id, 1, CandidateTargetKind::Keystone);
        assert!(committed_bundle_invalidates_inert(
            &graph, None, None, &ks_bundle
        ));

        let socket_id = graph
            .nodes()
            .values()
            .find(|n| n.is_jewel_socket)
            .map(|n| n.skill_id)
            .expect("jewel socket exists");
        let mut sock_bundle = dummy_bundle(socket_id, 1, CandidateTargetKind::Notable);
        sock_bundle.benchmark_socket_id = Some(socket_id);
        assert!(committed_bundle_invalidates_inert(
            &graph,
            None,
            None,
            &sock_bundle
        ));

        let plain_id = graph
            .nodes()
            .values()
            .find(|n| {
                !node_requires_tier_c_flush(n)
                    && n.clean_stats.iter().all(|s| {
                        let l = s.to_ascii_lowercase();
                        !l.contains("convert")
                            && !l.contains("instead")
                            && !l.contains("applies to")
                            && !l.contains("also apply")
                            && !l.contains("transforms")
                            && !l.contains("gains")
                    })
            })
            .map(|n| n.skill_id)
            .expect("plain passive exists");
        let plain_bundle = dummy_bundle(plain_id, 1, CandidateTargetKind::Notable);
        assert!(!committed_bundle_invalidates_inert(
            &graph,
            None,
            None,
            &plain_bundle
        ));

        let mut tracker = InertTargetTracker::new();
        tracker.mark_inert(plain_id, 3);
        let (active_empty, skipped_all) = tracker.partition_candidates(vec![dummy_bundle(
            plain_id,
            3,
            CandidateTargetKind::Notable,
        )]);
        assert!(active_empty.is_empty());
        assert_eq!(skipped_all.len(), 1);
    }
}
