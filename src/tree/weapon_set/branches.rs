use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::buildspec::BuildSpec;
use crate::tree::{EngineTreeGrants, PassiveGraph};

use super::types::LeafBranchCandidate;

struct RawCutBranch {
    root_node_id: u32,
    node_ids: Vec<u32>,
    node_indices: Vec<u16>,
    notable_names: Vec<String>,
    has_required: bool,
}

/// Precomputed Set 0 cut-branches and dense connectivity tables shared across weapon-set
/// split optimization and greedy Set-0 branch removal.
pub(super) struct Set0CutBranchCache<'a> {
    graph: &'a PassiveGraph,
    main_root_indices: Vec<u16>,
    connected_set0_mask: Vec<bool>,
    ws_masks: [Vec<bool>; 4],
    connected_ws_indices: [Vec<u16>; 4],
    ws_sets: [BTreeSet<u32>; 4],
    external_dependents: BTreeMap<u32, Vec<u32>>,
    branches: Vec<RawCutBranch>,
}

impl<'a> Set0CutBranchCache<'a> {
    pub(super) fn build(
        graph: &'a PassiveGraph,
        spec: &BuildSpec,
        grants: &EngineTreeGrants,
        max_branch_size: usize,
        protect_required: bool,
    ) -> Option<Self> {
        Self::build_inner(graph, spec, grants, max_branch_size, protect_required, None)
    }

    fn build_inner(
        graph: &'a PassiveGraph,
        spec: &BuildSpec,
        grants: &EngineTreeGrants,
        max_branch_size: usize,
        protect_required: bool,
        removal_protected: Option<&BTreeSet<u32>>,
    ) -> Option<Self> {
        if max_branch_size == 0 {
            return None;
        }
        let class_info = graph.class(&spec.character.class)?;
        let asc_opt =
            (!spec.character.ascendancy.is_empty()).then_some(spec.character.ascendancy.as_str());
        let main_roots = graph.main_roots(
            class_info.start_node_id,
            &grants.alternate_class_start_nodes,
        );
        let dense_len = graph.node_count();
        let main_root_indices: Vec<u16> = main_roots
            .iter()
            .filter_map(|&nid| graph.node_idx(nid))
            .collect();

        let ws1: BTreeSet<u32> = spec.tree.weapon_set_1.iter().copied().collect();
        let ws2: BTreeSet<u32> = spec.tree.weapon_set_2.iter().copied().collect();
        let ws3: BTreeSet<u32> = spec.tree.weapon_set_3.iter().copied().collect();
        let is_removal = removal_protected.is_some();

        let set0_main: BTreeSet<u32> = spec
            .tree
            .nodes
            .iter()
            .copied()
            .filter(|&nid| {
                (!is_removal || (!ws1.contains(&nid) && !ws2.contains(&nid) && !ws3.contains(&nid)))
                    && graph.node(nid).is_some_and(|n| {
                        n.ascendancy_id.is_none()
                            && !n.is_start_node()
                            && (!is_removal || !n.is_blighted)
                    })
            })
            .collect();

        let mut set0_main_mask = vec![false; dense_len];
        let mut set0_main_pairs = Vec::with_capacity(set0_main.len());
        for &nid in &set0_main {
            if let Some(idx) = graph.node_idx(nid) {
                set0_main_mask[idx as usize] = true;
                set0_main_pairs.push((nid, idx));
            }
        }

        let ws_sets = [set0_main, ws1, ws2, ws3];
        let mut ws_masks = [
            Vec::new(),
            vec![false; dense_len],
            vec![false; dense_len],
            vec![false; dense_len],
        ];
        let mut ws_indices: [Vec<u16>; 4] = Default::default();
        for k in 1..=3 {
            for &nid in &ws_sets[k] {
                if let Some(idx) = graph.node_idx(nid) {
                    ws_masks[k][idx as usize] = true;
                    ws_indices[k].push(idx);
                }
            }
        }

        let mut external_dependents: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        let mut seen_alloc = BTreeSet::new();
        for &nid in spec
            .tree
            .nodes
            .iter()
            .chain(spec.tree.weapon_set_1.iter())
            .chain(spec.tree.weapon_set_2.iter())
            .chain(spec.tree.weapon_set_3.iter())
        {
            if seen_alloc.insert(nid)
                && let Some(node) = graph.node(nid)
            {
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

        let mut stamps = vec![0u32; dense_len];
        let mut cur_stamp = 1u32;
        let mut queue = VecDeque::with_capacity(set0_main_pairs.len() + 8);
        dense_bfs_reachable(
            graph,
            &main_root_indices,
            &mut stamps,
            cur_stamp,
            &mut queue,
            |idx| set0_main_mask[idx as usize],
        );
        let mut connected_set0_mask = vec![false; dense_len];
        let mut connected_set0_pairs = Vec::with_capacity(set0_main_pairs.len());
        let mut unconnected_set0_pairs = Vec::new();
        for &(nid, idx) in &set0_main_pairs {
            if stamps[idx as usize] == cur_stamp {
                connected_set0_mask[idx as usize] = true;
                connected_set0_pairs.push((nid, idx));
            } else {
                unconnected_set0_pairs.push((nid, idx));
            }
        }

        let mut connected_ws_indices: [Vec<u16>; 4] = Default::default();
        for k in 1..=3 {
            if ws_indices[k].is_empty() {
                continue;
            }
            cur_stamp += 1;
            let ws_mask = &ws_masks[k];
            dense_bfs_reachable(
                graph,
                &main_root_indices,
                &mut stamps,
                cur_stamp,
                &mut queue,
                |idx| connected_set0_mask[idx as usize] || ws_mask[idx as usize],
            );
            connected_ws_indices[k] = ws_indices[k]
                .iter()
                .copied()
                .filter(|&idx| stamps[idx as usize] == cur_stamp)
                .collect();
        }

        let required_set: BTreeSet<u32> = if protect_required && !is_removal {
            spec.tree.required.iter().copied().collect()
        } else {
            BTreeSet::new()
        };
        let is_blocked = |nid: u32| match removal_protected {
            Some(prot) => prot.contains(&nid),
            None => graph.node(nid).is_none_or(|n| n.is_global_only()),
        };
        let resolve_notables = |ids: &[u32]| {
            if is_removal {
                Vec::new()
            } else {
                ids.iter()
                    .filter_map(|&nid| {
                        graph
                            .resolve_node_ref(nid, Some(&class_info.name), asc_opt)
                            .filter(|r| r.is_notable)
                            .map(|r| r.name.clone())
                    })
                    .collect()
            }
        };

        let mut seen_branches: BTreeSet<Vec<u32>> = BTreeSet::new();
        let mut branches = Vec::new();

        for &(root_u, root_idx) in &connected_set0_pairs {
            if is_blocked(root_u) {
                continue;
            }
            cur_stamp += 1;
            dense_bfs_reachable(
                graph,
                &main_root_indices,
                &mut stamps,
                cur_stamp,
                &mut queue,
                |idx| idx != root_idx && connected_set0_mask[idx as usize],
            );

            let (mut branch_ids, mut branch_indices) = (Vec::new(), Vec::new());
            let (mut bad, mut has_required) = (false, false);
            for &(nid, idx) in &connected_set0_pairs {
                if stamps[idx as usize] != cur_stamp {
                    if branch_ids.len() >= max_branch_size || is_blocked(nid) {
                        bad = true;
                        break;
                    }
                    has_required |= required_set.contains(&nid);
                    branch_ids.push(nid);
                    branch_indices.push(idx);
                }
            }
            if !bad && !branch_ids.is_empty() && seen_branches.insert(branch_ids.clone()) {
                branches.push(RawCutBranch {
                    root_node_id: root_u,
                    notable_names: resolve_notables(&branch_ids),
                    node_ids: branch_ids,
                    node_indices: branch_indices,
                    has_required,
                });
            }
        }
        for &(nid, idx) in &unconnected_set0_pairs {
            let branch_ids = vec![nid];
            if !is_blocked(nid) && seen_branches.insert(branch_ids.clone()) {
                branches.push(RawCutBranch {
                    root_node_id: nid,
                    notable_names: resolve_notables(&branch_ids),
                    node_ids: branch_ids,
                    node_indices: vec![idx],
                    has_required: required_set.contains(&nid),
                });
            }
        }

        Some(Self {
            graph,
            main_root_indices,
            connected_set0_mask,
            ws_masks,
            connected_ws_indices,
            ws_sets,
            external_dependents,
            branches,
        })
    }

    fn filter_valid_branches(
        &self,
        skip_ws: Option<usize>,
        max_branch_size: usize,
        protect_required: bool,
    ) -> Vec<&RawCutBranch> {
        let dense_len = self.graph.node_count();
        let mut stamps = vec![0u32; dense_len];
        let mut cur_stamp = 0u32;
        let mut branch_mask = vec![false; dense_len];
        let mut queue = VecDeque::with_capacity(256);
        let target_set = skip_ws.map(|k| &self.ws_sets[k]);
        let mut out = Vec::new();

        for raw in &self.branches {
            if raw.node_ids.len() > max_branch_size || (protect_required && raw.has_required) {
                continue;
            }
            for &idx in &raw.node_indices {
                branch_mask[idx as usize] = true;
            }
            let mut valid = !raw.node_ids.iter().any(|nid| {
                self.external_dependents.get(nid).is_some_and(|deps| {
                    deps.iter().any(|dep| {
                        let in_branch = self
                            .graph
                            .node_idx(*dep)
                            .is_some_and(|i| branch_mask[i as usize]);
                        !in_branch && !target_set.is_some_and(|s| s.contains(dep))
                    })
                })
            });
            if valid {
                for k in 1..=3 {
                    if Some(k) == skip_ws || self.connected_ws_indices[k].is_empty() {
                        continue;
                    }
                    cur_stamp += 1;
                    let ws_mask = &self.ws_masks[k];
                    dense_bfs_reachable(
                        self.graph,
                        &self.main_root_indices,
                        &mut stamps,
                        cur_stamp,
                        &mut queue,
                        |idx| {
                            (self.connected_set0_mask[idx as usize] && !branch_mask[idx as usize])
                                || ws_mask[idx as usize]
                        },
                    );
                    if !self.connected_ws_indices[k]
                        .iter()
                        .all(|&idx| stamps[idx as usize] == cur_stamp)
                    {
                        valid = false;
                        break;
                    }
                }
            }
            for &idx in &raw.node_indices {
                branch_mask[idx as usize] = false;
            }
            if valid {
                out.push(raw);
            }
        }
        out
    }

    pub(super) fn enumerate_for_ws(
        &self,
        grants: &EngineTreeGrants,
        target_ws: u8,
        max_branch_size: usize,
        protect_required: bool,
    ) -> Vec<LeafBranchCandidate> {
        if max_branch_size == 0
            || !(1..=3).contains(&target_ws)
            || (target_ws == 3 && !grants.additional_weapon_set)
        {
            return Vec::new();
        }
        let mut out: Vec<LeafBranchCandidate> = self
            .filter_valid_branches(Some(target_ws as usize), max_branch_size, protect_required)
            .into_iter()
            .map(|raw| LeafBranchCandidate {
                root_node_id: raw.root_node_id,
                node_ids: raw.node_ids.clone(),
                notable_names: raw.notable_names.clone(),
            })
            .collect();
        out.sort_by(|a, b| {
            a.node_ids
                .len()
                .cmp(&b.node_ids.len())
                .then_with(|| a.node_ids.cmp(&b.node_ids))
        });
        out
    }
}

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
    if max_branch_size == 0
        || !(1..=3).contains(&target_ws)
        || (target_ws == 3 && !grants.additional_weapon_set)
    {
        return Vec::new();
    }
    Set0CutBranchCache::build(graph, spec, grants, max_branch_size, protect_required)
        .map(|cache| cache.enumerate_for_ws(grants, target_ws, max_branch_size, protect_required))
        .unwrap_or_default()
}

/// Enumerates Set 0 cut-branches removable without violating connectivity, weapon-set
/// dependencies, unlock/variant constraints, or `protected_nodes`.
pub(crate) fn enumerate_removable_set0_branches(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    grants: &EngineTreeGrants,
    protected_nodes: &BTreeSet<u32>,
    max_branch_size: usize,
) -> Vec<(u32, Vec<u32>, u32)> {
    let Some(cache) = Set0CutBranchCache::build_inner(
        graph,
        spec,
        grants,
        max_branch_size,
        false,
        Some(protected_nodes),
    ) else {
        return Vec::new();
    };
    let mut out: Vec<(u32, Vec<u32>, u32)> = cache
        .filter_valid_branches(None, max_branch_size, false)
        .into_iter()
        .filter_map(|raw| {
            let point_cost = graph.paid_main_node_count(raw.node_ids.iter().copied());
            (point_cost > 0).then(|| (raw.root_node_id, raw.node_ids.clone(), point_cost))
        })
        .collect();
    out.sort_by(|a, b| a.1.len().cmp(&b.1.len()).then_with(|| a.1.cmp(&b.1)));
    out
}

fn dense_bfs_reachable<F>(
    graph: &PassiveGraph,
    root_indices: &[u16],
    stamps: &mut [u32],
    stamp: u32,
    queue: &mut VecDeque<u16>,
    can_traverse: F,
) where
    F: Fn(u16) -> bool,
{
    queue.clear();
    for &root in root_indices {
        if stamps[root as usize] != stamp {
            stamps[root as usize] = stamp;
            queue.push_back(root);
        }
    }
    while let Some(u) = queue.pop_front() {
        for &v in graph.neighbor_indices(u) {
            if stamps[v as usize] != stamp && can_traverse(v) {
                stamps[v as usize] = stamp;
                queue.push_back(v);
            }
        }
    }
}
