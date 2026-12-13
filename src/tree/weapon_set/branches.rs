use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::buildspec::BuildSpec;
use crate::tree::{EngineTreeGrants, PassiveGraph};

use super::types::LeafBranchCandidate;

/// Enumerates all legal Set 0 leaf branches (up to `max_branch_size` nodes) that can move into
/// `target_ws` (`1..=3`) without violating §6.4 Rules 1, 2, 6, or 7.
pub fn enumerate_set0_leaf_branches(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    grants: &EngineTreeGrants,
    target_ws: u8,
    max_branch_size: usize,
    protect_required: bool,
) -> Vec<LeafBranchCandidate> {
    if max_branch_size == 0 || !(1..=3).contains(&target_ws) {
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

    let set0_main: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&nid| {
            graph
                .node(nid)
                .is_some_and(|n| n.ascendancy_id.is_none() && !n.is_start_node())
        })
        .collect();

    let ws_sets: [BTreeSet<u32>; 4] = [
        set0_main.clone(),
        spec.tree.weapon_set_1.iter().copied().collect(),
        spec.tree.weapon_set_2.iter().copied().collect(),
        spec.tree.weapon_set_3.iter().copied().collect(),
    ];

    let all_alloc: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .chain(spec.tree.weapon_set_1.iter())
        .chain(spec.tree.weapon_set_2.iter())
        .chain(spec.tree.weapon_set_3.iter())
        .copied()
        .collect();

    let required_set: BTreeSet<u32> = if protect_required {
        spec.tree.required.iter().copied().collect()
    } else {
        BTreeSet::new()
    };

    let mut external_dependents: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &nid in &all_alloc {
        if let Some(node) = graph.node(nid) {
            for &req in &node.unlock_constraint_nodes {
                external_dependents.entry(req).or_default().push(nid);
            }
            if let Some(vr) = node.variant_requirement {
                external_dependents
                    .entry(vr.parent_node_id)
                    .or_default()
                    .push(nid);
            }
            if let Some(parent) = node.multiple_choice_parent {
                external_dependents.entry(parent).or_default().push(nid);
            }
        }
    }

    let mut seen_branches: BTreeSet<Vec<u32>> = BTreeSet::new();
    let mut out: Vec<LeafBranchCandidate> = Vec::new();

    for &root_u in &set0_main {
        let Some(u_node) = graph.node(root_u) else {
            continue;
        };
        if u_node.is_global_only() {
            continue;
        }

        let reachable_without_u = bfs_reachable(graph, &main_roots, |nid| {
            nid != root_u && set0_main.contains(&nid)
        });
        let branch: Vec<u32> = set0_main
            .iter()
            .copied()
            .filter(|nid| !reachable_without_u.contains(nid))
            .collect();

        if branch.is_empty() || branch.len() > max_branch_size {
            continue;
        }
        if !seen_branches.insert(branch.clone()) {
            continue;
        }

        let branch_set: BTreeSet<u32> = branch.iter().copied().collect();

        let mut valid_branch = true;
        for &nid in &branch {
            let Some(node) = graph.node(nid) else {
                valid_branch = false;
                break;
            };
            if node.is_global_only() || required_set.contains(&nid) {
                valid_branch = false;
                break;
            }
            if let Some(deps) = external_dependents.get(&nid)
                && deps.iter().any(|dep| {
                    !branch_set.contains(dep) && !ws_sets[target_ws as usize].contains(dep)
                })
            {
                valid_branch = false;
                break;
            }
        }
        if !valid_branch {
            continue;
        }

        for (k, ws_set) in ws_sets.iter().enumerate().skip(1) {
            if k == target_ws as usize || ws_set.is_empty() {
                continue;
            }
            let reachable_k = bfs_reachable(graph, &main_roots, |nid| {
                (set0_main.contains(&nid) && !branch_set.contains(&nid)) || ws_set.contains(&nid)
            });
            if !ws_set.iter().all(|nid| reachable_k.contains(nid)) {
                valid_branch = false;
                break;
            }
        }
        if !valid_branch {
            continue;
        }

        let reachable_target = bfs_reachable(graph, &main_roots, |nid| {
            set0_main.contains(&nid) || ws_sets[target_ws as usize].contains(&nid)
        });
        if !branch.iter().all(|nid| reachable_target.contains(nid)) {
            continue;
        }

        let notable_names: Vec<String> = branch
            .iter()
            .filter_map(|&nid| {
                let resolved = graph.resolve_node(nid, Some(&class_info.name), asc_opt)?;
                if resolved.is_notable {
                    Some(resolved.name.clone())
                } else {
                    None
                }
            })
            .collect();

        out.push(LeafBranchCandidate {
            root_node_id: root_u,
            node_ids: branch,
            notable_names,
        });
    }

    out.sort_by(|a, b| {
        a.node_ids
            .len()
            .cmp(&b.node_ids.len())
            .then_with(|| a.node_ids.cmp(&b.node_ids))
    });
    out
}

pub(super) fn collect_main_roots(
    graph: &PassiveGraph,
    class_start_id: u32,
    grants: &EngineTreeGrants,
) -> Vec<u32> {
    let mut roots = vec![class_start_id];
    for &alt in &grants.alternate_class_start_nodes {
        if graph
            .node(alt)
            .is_some_and(crate::tree::PassiveNode::is_class_start)
            && !roots.contains(&alt)
        {
            roots.push(alt);
        }
    }
    roots
}

fn bfs_reachable<F>(graph: &PassiveGraph, roots: &[u32], can_traverse: F) -> BTreeSet<u32>
where
    F: Fn(u32) -> bool,
{
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    for &root in roots {
        if visited.insert(root) {
            queue.push_back(root);
        }
    }
    while let Some(u) = queue.pop_front() {
        for &v in graph.neighbors(u) {
            if !visited.contains(&v) && can_traverse(v) {
                visited.insert(v);
                queue.push_back(v);
            }
        }
    }
    visited
}
