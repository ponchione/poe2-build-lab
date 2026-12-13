use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::tree::{AscendancyTreeInfo, PassiveGraph};

use super::branches::{is_duelist_weapon_mastery, max_duelist_weapon_masteries};
use super::{AscCandidate, ascendancy_point_cost};

pub(super) fn expand_skeleton_phase_b(
    graph: &PassiveGraph,
    asc: &AscendancyTreeInfo,
    allowed: &BTreeSet<u32>,
    locked_variants: &BTreeMap<u32, u32>,
    skel: &AscCandidate,
    per_skel_cap: usize,
) -> VecDeque<AscCandidate> {
    let base_alloc: BTreeSet<u32> = skel.nodes.iter().copied().collect();

    let mut existing_mc_parents: BTreeSet<u32> = BTreeSet::new();
    for &nid in &base_alloc {
        if let Some(node) = graph.node(nid)
            && let Some(p) = node.multiple_choice_parent
        {
            existing_mc_parents.insert(p);
        }
    }
    let mut mc_option_groups: Vec<Vec<u32>> = Vec::new();
    for &pid in &base_alloc {
        let Some(pnode) = graph.node(pid) else {
            continue;
        };
        if !pnode.is_multiple_choice || existing_mc_parents.contains(&pid) {
            continue;
        }
        let mut opts: Vec<u32> = graph
            .neighbors(pid)
            .iter()
            .copied()
            .filter(|&oid| {
                allowed.contains(&oid)
                    && graph.node(oid).is_some_and(|on| {
                        on.is_multiple_choice_option
                            && on.multiple_choice_parent == Some(pid)
                            && on.variant_requirement.is_none_or(|vr| {
                                base_alloc.contains(&vr.parent_node_id)
                                    && skel.variants.get(&vr.parent_node_id).copied()
                                        == Some(vr.effect_id)
                            })
                            && on
                                .unlock_constraint_nodes
                                .iter()
                                .all(|req| *req == asc.start_node_id || base_alloc.contains(req))
                    })
            })
            .collect();
        opts.sort_unstable();
        opts.dedup();
        if !opts.is_empty() {
            mc_option_groups.push(opts);
        }
    }

    let existing_masteries: usize = base_alloc
        .iter()
        .filter(|&&nid| is_duelist_weapon_mastery(graph, nid))
        .count();
    let cap_masteries = max_duelist_weapon_masteries(graph, &base_alloc);
    let extra_mastery_slots = cap_masteries.saturating_sub(existing_masteries);
    let mut eligible_masteries: Vec<u32> = Vec::new();
    if extra_mastery_slots > 0 {
        for &nid in allowed {
            if base_alloc.contains(&nid) || !is_duelist_weapon_mastery(graph, nid) {
                continue;
            }
            let Some(node) = graph.node(nid) else {
                continue;
            };
            let connected = graph
                .neighbors(nid)
                .iter()
                .any(|nbr| *nbr == asc.start_node_id || base_alloc.contains(nbr));
            let constraints_ok = node
                .unlock_constraint_nodes
                .iter()
                .all(|req| *req == asc.start_node_id || base_alloc.contains(req));
            let variant_ok = node.variant_requirement.is_none_or(|vr| {
                base_alloc.contains(&vr.parent_node_id)
                    && skel.variants.get(&vr.parent_node_id).copied() == Some(vr.effect_id)
            });
            if connected && constraints_ok && variant_ok {
                eligible_masteries.push(nid);
            }
        }
        eligible_masteries.sort_unstable();
    }
    let mastery_k = extra_mastery_slots.min(eligible_masteries.len());
    let mastery_combos = combinations_k(&eligible_masteries, mastery_k, per_skel_cap);
    let default_masteries = mastery_combos.first().cloned().unwrap_or_default();

    let mut variant_choices: Vec<(u32, Vec<u32>)> = Vec::new();
    for &nid in &base_alloc {
        if locked_variants.contains_key(&nid) {
            continue;
        }
        let Some(node) = graph.node(nid) else {
            continue;
        };
        if !node.is_multiple_choice_variant {
            continue;
        }
        let mut effects: Vec<u32> = node
            .variant_effects
            .iter()
            .map(|e| e.effect_id)
            .filter(|&eff_id| {
                !base_alloc.iter().any(|&cid| {
                    graph
                        .node(cid)
                        .and_then(|cn| cn.variant_requirement)
                        .is_some_and(|vr| vr.parent_node_id == nid && vr.effect_id != eff_id)
                })
            })
            .collect();
        effects.sort_unstable();
        effects.dedup();
        if effects.len() > 1 {
            variant_choices.push((nid, effects));
        }
    }

    let make_candidate = |mc_picks: &[u32], masteries: &[u32], vmap: BTreeMap<u32, u32>| {
        let mut nodes_set = base_alloc.clone();
        nodes_set.extend(mc_picks.iter().copied());
        nodes_set.extend(masteries.iter().copied());
        let nodes: Vec<u32> = nodes_set.into_iter().collect();
        let points_used = ascendancy_point_cost(graph, &nodes);
        AscCandidate {
            nodes,
            variants: vmap,
            points_used,
        }
    };

    let default_mc: Vec<u32> = mc_option_groups.iter().map(|g| g[0]).collect();
    let mut out = VecDeque::new();
    out.push_back(make_candidate(
        &default_mc,
        &default_masteries,
        skel.variants.clone(),
    ));

    for (nid, effs) in &variant_choices {
        if out.len() >= per_skel_cap {
            break;
        }
        let cur = skel.variants.get(nid).copied();
        for &eff_id in effs {
            if Some(eff_id) == cur {
                continue;
            }
            let mut vmap = skel.variants.clone();
            vmap.insert(*nid, eff_id);
            out.push_back(make_candidate(&default_mc, &default_masteries, vmap));
            if out.len() >= per_skel_cap {
                break;
            }
        }
    }

    for (g_idx, group) in mc_option_groups.iter().enumerate() {
        if out.len() >= per_skel_cap {
            break;
        }
        for &opt_id in group.iter().skip(1) {
            let mut mc = default_mc.clone();
            mc[g_idx] = opt_id;
            out.push_back(make_candidate(
                &mc,
                &default_masteries,
                skel.variants.clone(),
            ));
            if out.len() >= per_skel_cap {
                break;
            }
        }
    }

    for combo in mastery_combos.iter().skip(1) {
        if out.len() >= per_skel_cap {
            break;
        }
        out.push_back(make_candidate(&default_mc, combo, skel.variants.clone()));
    }

    out
}

fn combinations_k(items: &[u32], k: usize, cap: usize) -> Vec<Vec<u32>> {
    if k == 0 {
        return vec![Vec::new()];
    }
    if items.len() < k {
        return vec![items.to_vec()];
    }
    fn rec(
        items: &[u32],
        start: usize,
        k: usize,
        cap: usize,
        cur: &mut Vec<u32>,
        out: &mut Vec<Vec<u32>>,
    ) {
        if out.len() >= cap {
            return;
        }
        if cur.len() == k {
            out.push(cur.clone());
            return;
        }
        let need = k - cur.len();
        for idx in start..=(items.len() - need) {
            cur.push(items[idx]);
            rec(items, idx + 1, k, cap, cur, out);
            cur.pop();
            if out.len() >= cap {
                break;
            }
        }
    }
    let mut out = Vec::new();
    let mut cur = Vec::with_capacity(k);
    rec(items, 0, k, cap, &mut cur, &mut out);
    out
}
