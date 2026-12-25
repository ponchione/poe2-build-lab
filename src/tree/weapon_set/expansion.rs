use std::collections::{BTreeMap, BTreeSet, VecDeque};

use anyhow::{Context, Result};

use crate::buildspec::BuildSpec;
use crate::guardrails::types::{collect_allocated_passives, has_mind_over_matter_spec};
use crate::optimizer::greedy_fast::collect_connected_subset;
use crate::optimizer::greedy_support::main_tree_roots;
use crate::pob::{AttributeChoice, DeltaOverride, DeltaResult, PobSupervisor};
use crate::tree::{EngineTreeGrants, PassiveGraph, PassiveNode};

use super::budget::ws_bundle_add_nodes_and_attrs;
use super::eval::{check_pass5_snapshots, combat_dps_gain_pct, no_combat_set_regressed};
use super::snapshot::{WsSnapshot, ws_delta_options};
use super::types::{
    CandidateMovePlan, CleanBranch, PlannedExpansion, RoundCtx, SplitEnv, WeaponSetMoveKind,
    WsExpansionBundle,
};

pub(super) fn enumerate_all_ws_expansion_bundles(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    grants: &EngineTreeGrants,
    target_ws: u8,
    excluded_set0: &BTreeSet<u32>,
    max_bundle_size: usize,
) -> Vec<WsExpansionBundle> {
    if max_bundle_size == 0 || !(1..=3).contains(&target_ws) {
        return Vec::new();
    }
    if target_ws == 3 && !grants.additional_weapon_set {
        return Vec::new();
    }
    let Some(class_info) = graph.class(&spec.character.class) else {
        return Vec::new();
    };
    let asc_opt = if spec.character.ascendancy.is_empty() {
        None
    } else {
        Some(spec.character.ascendancy.as_str())
    };

    let main_roots = main_tree_roots(graph, spec, grants);
    let set0_active: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|nid| !excluded_set0.contains(nid))
        .filter(|&nid| {
            graph
                .node(nid)
                .is_some_and(|n| n.ascendancy_id.is_none() && !n.is_start_node())
        })
        .collect();
    let target_ws_set: BTreeSet<u32> = match target_ws {
        1 => &spec.tree.weapon_set_1,
        2 => &spec.tree.weapon_set_2,
        _ => &spec.tree.weapon_set_3,
    }
    .iter()
    .copied()
    .collect();

    let mut occupied = collect_allocated_passives(spec, None);
    occupied.extend(excluded_set0);

    let mut anchors = collect_connected_subset(graph, &main_roots, &set0_active);
    anchors.extend(&main_roots);
    anchors.extend(collect_connected_subset(graph, &anchors, &target_ws_set));

    let ascendancy_nodes = spec
        .tree
        .nodes
        .iter()
        .filter(|&&nid| graph.node(nid).is_some_and(|n| n.ascendancy_id.is_some()));
    let available_for_constraints: BTreeSet<u32> = main_roots
        .iter()
        .chain(&set0_active)
        .chain(&target_ws_set)
        .chain(ascendancy_nodes)
        .copied()
        .collect();

    let mut dist: BTreeMap<u32, usize> = BTreeMap::new();
    let mut parent: BTreeMap<u32, u32> = BTreeMap::new();
    let mut queue: VecDeque<u32> = VecDeque::new();

    for &anchor in &anchors {
        dist.insert(anchor, 0);
        queue.push_back(anchor);
    }

    while let Some(u) = queue.pop_front() {
        let d = dist[&u];
        if d >= max_bundle_size {
            continue;
        }
        for &v in graph.neighbors(u) {
            if dist.contains_key(&v) || occupied.contains(&v) {
                continue;
            }
            let Some(node) = graph.node(v) else {
                continue;
            };
            if !is_ws_allocatable_candidate(node, &available_for_constraints) {
                continue;
            }
            dist.insert(v, d + 1);
            parent.insert(v, u);
            queue.push_back(v);
        }
    }

    let mut bundles: Vec<WsExpansionBundle> = Vec::new();
    for (&target_id, &d) in &dist {
        if d == 0 {
            continue;
        }
        let Some(resolved) = graph.resolve_node_ref(target_id, Some(&class_info.name), asc_opt)
        else {
            continue;
        };
        if !resolved.is_notable && (d > 1 || resolved.is_generic_attribute) {
            continue;
        }

        let mut path: Vec<u32> = Vec::with_capacity(d);
        let mut cur = target_id;
        while let Some(&p) = parent.get(&cur) {
            path.push(cur);
            cur = p;
        }
        path.sort_unstable();

        let generic_attribute_nodes: Vec<u32> = path
            .iter()
            .copied()
            .filter(|&nid| graph.node(nid).is_some_and(|n| n.is_generic_attribute))
            .collect();

        bundles.push(WsExpansionBundle {
            target_node_id: target_id,
            target_name: resolved.name.clone(),
            is_notable: resolved.is_notable,
            node_ids: path,
            generic_attribute_nodes,
        });
    }

    order_expansion_bundles_for_ws(&mut bundles, None);
    bundles
}

pub(super) fn order_expansion_bundles_for_ws(
    bundles: &mut [WsExpansionBundle],
    deprioritized_targets: Option<&BTreeSet<u32>>,
) {
    bundles.sort_by(|a, b| {
        let a_dep = deprioritized_targets.is_some_and(|s| s.contains(&a.target_node_id));
        let b_dep = deprioritized_targets.is_some_and(|s| s.contains(&b.target_node_id));
        a_dep
            .cmp(&b_dep)
            .then_with(|| b.is_notable.cmp(&a.is_notable))
            .then_with(|| a.node_ids.len().cmp(&b.node_ids.len()))
            .then_with(|| a.target_node_id.cmp(&b.target_node_id))
    });
}

fn is_ws_allocatable_candidate(
    node: &PassiveNode,
    available_for_constraints: &BTreeSet<u32>,
) -> bool {
    if node.is_global_only()
        || node.is_unallocatable()
        || node.is_blighted
        || node.is_multiple_choice_variant
        || node.is_multiple_choice_option
        || node.variant_requirement.is_some()
        || node.unlock_constraint_ascendancy.is_some()
    {
        return false;
    }
    node.unlock_constraint_nodes
        .iter()
        .all(|req| available_for_constraints.contains(req))
}

/// Expansion bundles to score for one weapon set, optionally after moving a Set 0 branch away.
pub(super) struct ExpansionScan<'a> {
    pub(super) round: &'a RoundCtx<'a>,
    pub(super) target_ws: u8,
    pub(super) moved: Option<&'a CleanBranch>,
    /// Snapshot of every active weapon set before the expansion.
    pub(super) base_snapshots: BTreeMap<u8, WsSnapshot>,
    /// Never empty, in scoring order.
    pub(super) bundles: Vec<WsExpansionBundle>,
}

type ChosenAttributes = Vec<BTreeMap<u32, AttributeChoice>>;

impl ExpansionScan<'_> {
    fn window_overrides(
        &self,
        env: &SplitEnv<'_>,
        window: &[WsExpansionBundle],
    ) -> (Vec<DeltaOverride>, ChosenAttributes) {
        window
            .iter()
            .map(|bundle| {
                let (add_nodes, chosen_attributes) = ws_bundle_add_nodes_and_attrs(
                    env.graph,
                    self.round.spec,
                    self.target_ws,
                    bundle,
                    &self.base_snapshots[&self.target_ws],
                );
                let remove_nodes = self.moved.map(|m| m.node_ids.clone());
                let delta = DeltaOverride {
                    add_nodes: Some(add_nodes),
                    ..self.round.delta_override(self.target_ws, remove_nodes)
                };
                (delta, chosen_attributes)
            })
            .unzip()
    }

    /// Plans for the bundles of `window` that pass every check. Updates `deprioritized_targets`.
    fn accept_window(
        &self,
        env: &SplitEnv<'_>,
        window: &[WsExpansionBundle],
        chosen: ChosenAttributes,
        results: &[DeltaResult],
        deprioritized_targets: &mut BTreeSet<u32>,
    ) -> Result<Vec<CandidateMovePlan>> {
        let current = self.round.snapshots;
        let has_mom = has_mind_over_matter_spec(self.round.spec);
        let mut plans = Vec::new();
        for ((bundle, chosen_attributes), res) in window.iter().zip(chosen).zip(results) {
            let cand_snap = WsSnapshot::from_delta(env.keys, res)?;
            let no_ws_dps_gain =
                cand_snap.combined_dps <= self.base_snapshots[&self.target_ws].combined_dps + 1e-9;
            let mut next_snaps = self.base_snapshots.clone();
            next_snaps.insert(self.target_ws, cand_snap);
            let gain_pct = combat_dps_gain_pct(current, &next_snaps, env.combat_sets);
            if check_pass5_snapshots(&next_snaps, current, env, has_mom)
                && gain_pct >= env.opts.min_dps_gain_pct
                && no_combat_set_regressed(current, &next_snaps, env.combat_sets, 0.5)
            {
                deprioritized_targets.remove(&bundle.target_node_id);
                plans.push(CandidateMovePlan {
                    kind: if self.moved.is_some() {
                        WeaponSetMoveKind::SplitAndExpand
                    } else {
                        WeaponSetMoveKind::ExpandWeaponSet
                    },
                    moves: self
                        .moved
                        .iter()
                        .map(|m| (m.target_ws, m.node_ids.clone()))
                        .collect(),
                    priority_score: gain_pct / (bundle.node_ids.len().max(1) as f64),
                    expansion: Some(PlannedExpansion {
                        target_ws: self.target_ws,
                        bundle: bundle.clone(),
                        chosen_attributes,
                    }),
                });
            } else if self.moved.is_none() || no_ws_dps_gain {
                deprioritized_targets.insert(bundle.target_node_id);
            }
        }
        Ok(plans)
    }
}

/// Scores the first window of every scan in one worker batch, then the later windows of each scan
/// that found nothing until one of them does.
pub(super) fn run_expansion_scans(
    sup: &mut PobSupervisor,
    env: &SplitEnv<'_>,
    scans: &[ExpansionScan<'_>],
    deprioritized_expand_targets: &mut BTreeMap<u8, BTreeSet<u32>>,
    batch_label: &str,
) -> Result<Vec<CandidateMovePlan>> {
    if scans.is_empty() {
        return Ok(Vec::new());
    }
    let window_size = env.opts.max_expansion_candidates_per_set;
    let delta_opts = ws_delta_options();
    let mut first_overrides = Vec::new();
    let mut first_windows = Vec::with_capacity(scans.len());
    for scan in scans {
        let window = &scan.bundles[..scan.bundles.len().min(window_size)];
        let (overrides, chosen) = scan.window_overrides(env, window);
        first_overrides.extend(overrides);
        first_windows.push((window, chosen));
    }
    let first_results = sup
        .delta_with_options(&first_overrides, &delta_opts)
        .with_context(|| format!("{batch_label} Tier A delta batch failed"))?;

    let mut candidates = Vec::new();
    let mut remaining_results = first_results.as_slice();
    for (scan, (window, chosen)) in scans.iter().zip(first_windows) {
        let (results, rest) = remaining_results.split_at(window.len());
        remaining_results = rest;
        let deprioritized = deprioritized_expand_targets
            .entry(scan.target_ws)
            .or_default();
        let mut valid = scan.accept_window(env, window, chosen, results, deprioritized)?;
        for window in scan.bundles[window.len()..].chunks(window_size) {
            if !valid.is_empty() {
                break;
            }
            let (overrides, chosen) = scan.window_overrides(env, window);
            valid = sup
                .delta_with_options(&overrides, &delta_opts)
                .map_err(anyhow::Error::from)
                .and_then(|results| {
                    scan.accept_window(env, window, chosen, &results, deprioritized)
                })
                .with_context(|| {
                    format!("{batch_label} WS{} fallback batch failed", scan.target_ws)
                })?;
        }
        candidates.extend(valid);
    }
    Ok(candidates)
}
