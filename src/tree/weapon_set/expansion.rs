use std::collections::{BTreeMap, BTreeSet, VecDeque};

use anyhow::Result;

use crate::buildspec::BuildSpec;
use crate::pob::{AttributeChoice, DeltaOverride, DeltaResult, PobSupervisor};
use crate::tree::{EngineTreeGrants, PassiveGraph};

use super::branches::collect_main_roots;
use super::budget::ws_bundle_add_nodes_and_attrs;
use super::eval::{check_pass5_snapshots, combat_dps_gain_pct, no_combat_set_regressed};
use super::snapshot::{WsSnapshot, ws_delta_options};
use super::types::{CandidateMovePlan, SplitEnv, WsExpansionBundle};

/// Enumerates unallocated shortest-path leaf bundles attached to `(Set 0 \ excluded_set0) ∪ WS[target_ws]`
/// that can legally be allocated into `target_ws` within `max_bundle_size` points.
pub fn enumerate_ws_expansion_bundles(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    grants: &EngineTreeGrants,
    target_ws: u8,
    excluded_set0: &BTreeSet<u32>,
    max_bundle_size: usize,
    max_candidates: usize,
) -> Vec<WsExpansionBundle> {
    if max_candidates == 0 {
        return Vec::new();
    }
    let mut bundles = enumerate_all_ws_expansion_bundles(
        graph,
        spec,
        grants,
        target_ws,
        excluded_set0,
        max_bundle_size,
    );
    bundles.truncate(max_candidates);
    bundles
}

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

    let main_roots = collect_main_roots(graph, class_info.start_node_id, grants);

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
        1 => spec.tree.weapon_set_1.iter().copied().collect(),
        2 => spec.tree.weapon_set_2.iter().copied().collect(),
        3 => spec.tree.weapon_set_3.iter().copied().collect(),
        _ => BTreeSet::new(),
    };

    let mut occupied: BTreeSet<u32> = BTreeSet::new();
    occupied.extend(spec.tree.nodes.iter().copied());
    occupied.extend(spec.tree.weapon_set_1.iter().copied());
    occupied.extend(spec.tree.weapon_set_2.iter().copied());
    occupied.extend(spec.tree.weapon_set_3.iter().copied());
    occupied.extend(excluded_set0.iter().copied());

    let mut anchors: BTreeSet<u32> = BTreeSet::new();
    anchors.extend(main_roots.iter().copied());
    anchors.extend(set0_active.iter().copied());
    anchors.extend(target_ws_set.iter().copied());

    let mut available_for_constraints: BTreeSet<u32> = anchors.clone();
    for &nid in &spec.tree.nodes {
        if graph.node(nid).is_some_and(|n| n.ascendancy_id.is_some()) {
            available_for_constraints.insert(nid);
        }
    }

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
        while !anchors.contains(&cur) {
            path.push(cur);
            let Some(&p) = parent.get(&cur) else {
                path.clear();
                break;
            };
            cur = p;
        }
        if path.is_empty() || path.len() > max_bundle_size {
            continue;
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
    node: &crate::tree::PassiveNode,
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

pub(super) struct ExpansionScanRequest<'a> {
    pub(super) spec: &'a BuildSpec,
    pub(super) grants: &'a EngineTreeGrants,
    pub(super) target_ws: u8,
    pub(super) ws_group: usize,
    pub(super) excluded_set0: &'a BTreeSet<u32>,
    pub(super) remove_nodes: Option<&'a [u32]>,
    pub(super) base_ws_snap: &'a WsSnapshot,
    pub(super) base_snapshots_for_check: BTreeMap<u8, WsSnapshot>,
    pub(super) current_snapshots: &'a BTreeMap<u8, WsSnapshot>,
    pub(super) max_len: usize,
    pub(super) blocked_targets: Option<&'a BTreeSet<u32>>,
    pub(super) record_all_rejects_as_deprioritized: bool,
}

pub(super) fn build_expansion_window_overrides(
    env: &SplitEnv<'_>,
    req: &ExpansionScanRequest<'_>,
    window: &[WsExpansionBundle],
) -> (Vec<DeltaOverride>, Vec<BTreeMap<u32, AttributeChoice>>) {
    let mut overrides: Vec<DeltaOverride> = Vec::with_capacity(window.len());
    let mut chosen_attr_list: Vec<BTreeMap<u32, AttributeChoice>> =
        Vec::with_capacity(window.len());
    for b in window {
        let (add_nodes, chosen_attrs) =
            ws_bundle_add_nodes_and_attrs(env.graph, req.spec, req.target_ws, b, req.base_ws_snap);
        chosen_attr_list.push(chosen_attrs);
        overrides.push(DeltaOverride {
            remove_nodes: req.remove_nodes.map(ToOwned::to_owned),
            add_nodes: Some(add_nodes),
            weapon_set: Some(req.target_ws),
            main_socket_group: Some(req.ws_group),
            use_full_dps: Some(false),
            skip_ehp: Some(false),
            ..Default::default()
        });
    }
    (overrides, chosen_attr_list)
}

pub(super) fn evaluate_expansion_window_results<F>(
    env: &SplitEnv<'_>,
    req: &ExpansionScanRequest<'_>,
    window: &[WsExpansionBundle],
    chosen_attr_list: Vec<BTreeMap<u32, AttributeChoice>>,
    results: &[DeltaResult],
    deprioritized_targets: &mut BTreeSet<u32>,
    mut make_plan: F,
) -> Result<Vec<CandidateMovePlan>>
where
    F: FnMut(WsExpansionBundle, BTreeMap<u32, AttributeChoice>, f64) -> CandidateMovePlan,
{
    let mut window_valid: Vec<CandidateMovePlan> = Vec::new();
    for ((bundle, chosen_attributes), res) in window
        .iter()
        .cloned()
        .zip(chosen_attr_list)
        .zip(results.iter())
    {
        let cand_snap = WsSnapshot::from_delta(env.keys, res)?;
        let no_ws_dps_gain = cand_snap.combined_dps <= req.base_ws_snap.combined_dps + 1e-9;
        let mut next_snaps = req.base_snapshots_for_check.clone();
        next_snaps.insert(req.target_ws, cand_snap);
        let swap_check = check_pass5_snapshots(
            &next_snaps,
            req.current_snapshots,
            env.has_claimed_mana_sustain,
            env.has_claimed_life_sustain,
            env.profile,
            env.floors,
        );
        let gain_pct = combat_dps_gain_pct(req.current_snapshots, &next_snaps, env.combat_sets);
        if swap_check.safe
            && gain_pct >= env.opts.min_dps_gain_pct
            && no_combat_set_regressed(req.current_snapshots, &next_snaps, env.combat_sets, 0.5)
        {
            deprioritized_targets.remove(&bundle.target_node_id);
            let per_point = gain_pct / (bundle.node_ids.len().max(1) as f64);
            window_valid.push(make_plan(bundle, chosen_attributes, per_point));
        } else if req.record_all_rejects_as_deprioritized || no_ws_dps_gain {
            deprioritized_targets.insert(bundle.target_node_id);
        }
    }
    Ok(window_valid)
}

pub(super) fn scan_expansion_windows_for_ws<F>(
    sup: &mut PobSupervisor,
    env: &SplitEnv<'_>,
    req: ExpansionScanRequest<'_>,
    deprioritized_targets: &mut BTreeSet<u32>,
    mut make_plan: F,
) -> Result<Vec<CandidateMovePlan>>
where
    F: FnMut(WsExpansionBundle, BTreeMap<u32, AttributeChoice>, f64) -> CandidateMovePlan,
{
    let window_size = env.opts.max_expansion_candidates_per_set;
    if req.max_len == 0 || window_size == 0 {
        return Ok(Vec::new());
    }
    let mut bundles = enumerate_all_ws_expansion_bundles(
        env.graph,
        req.spec,
        req.grants,
        req.target_ws,
        req.excluded_set0,
        req.max_len,
    );
    if let Some(blocked) = req.blocked_targets {
        bundles.retain(|b| !blocked.contains(&b.target_node_id));
    }
    if bundles.is_empty() {
        return Ok(Vec::new());
    }
    order_expansion_bundles_for_ws(&mut bundles, Some(deprioritized_targets));
    scan_preordered_expansion_windows(
        sup,
        env,
        &req,
        &bundles,
        window_size,
        deprioritized_targets,
        &mut make_plan,
    )
}

pub(super) fn scan_preordered_expansion_windows<F>(
    sup: &mut PobSupervisor,
    env: &SplitEnv<'_>,
    req: &ExpansionScanRequest<'_>,
    bundles: &[WsExpansionBundle],
    window_size: usize,
    deprioritized_targets: &mut BTreeSet<u32>,
    make_plan: &mut F,
) -> Result<Vec<CandidateMovePlan>>
where
    F: FnMut(WsExpansionBundle, BTreeMap<u32, AttributeChoice>, f64) -> CandidateMovePlan,
{
    let delta_opts = ws_delta_options();
    for window in bundles.chunks(window_size) {
        let (overrides, chosen_attr_list) = build_expansion_window_overrides(env, req, window);
        let results = sup.delta_with_options(&overrides, &delta_opts)?;
        let window_valid = evaluate_expansion_window_results(
            env,
            req,
            window,
            chosen_attr_list,
            &results,
            deprioritized_targets,
            &mut *make_plan,
        )?;
        if !window_valid.is_empty() {
            return Ok(window_valid);
        }
    }

    Ok(Vec::new())
}
