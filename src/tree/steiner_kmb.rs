use std::cmp::Reverse;
use std::collections::{BTreeSet, VecDeque};

use super::graph::PassiveGraph;
use super::steiner::SteinerError;

/// Core Kou–Markowsky–Berman (1981) Steiner tree heuristic over an undirected unweighted graph
/// with exact iterative redundant-node pruning.
pub fn solve_kmb_steiner_subgraph(
    graph: &PassiveGraph,
    roots: &[u32],
    terminals: &[u32],
    traversable: &BTreeSet<u32>,
) -> Result<(BTreeSet<u32>, usize), SteinerError> {
    let mut mask = vec![false; graph.dense_len()];
    traversable
        .iter()
        .filter_map(|&id| graph.node_idx(id))
        .for_each(|i| mask[i as usize] = true);
    solve_kmb_steiner_dense(graph, roots, terminals, &mask)
}

pub(crate) fn solve_kmb_steiner_dense(
    graph: &PassiveGraph,
    roots: &[u32],
    terminals: &[u32],
    traversable: &[bool],
) -> Result<(BTreeSet<u32>, usize), SteinerError> {
    let terms: Vec<u32> = terminals
        .iter()
        .copied()
        .filter(|t| !roots.contains(t))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if terms.is_empty() {
        return Ok((BTreeSet::new(), 0));
    }
    let pos: Vec<usize> = (0..terms.len()).collect();
    solve_kmb_from_cache(
        graph,
        &mut CachedKmbBfs::new(graph, roots, terms, traversable),
        &pos,
    )
}

pub(crate) struct CachedKmbBfs<'a> {
    pub traversable: &'a [bool],
    pub root_indices: Vec<u16>,
    pub all_terms: Vec<u32>,
    pub all_term_idx: Vec<u16>,
    entries: Vec<Option<(Vec<u32>, Vec<u16>)>>,
    seen_epoch: Vec<u32>,
    dist: Vec<u32>,
    target_epoch: Vec<u32>,
    queue: VecDeque<u16>,
    visited: Vec<u16>,
    epoch: u32,
}

impl<'a> CachedKmbBfs<'a> {
    pub(crate) fn new(
        graph: &PassiveGraph,
        roots: &[u32],
        all_terms: Vec<u32>,
        traversable: &'a [bool],
    ) -> Self {
        let mut root_indices: Vec<u16> = roots.iter().filter_map(|&r| graph.node_idx(r)).collect();
        root_indices.sort_unstable();
        root_indices.dedup();
        let all_term_idx = all_terms
            .iter()
            .map(|&t| graph.node_idx(t).unwrap_or(u16::MAX))
            .collect();
        let n = graph.dense_len();
        Self {
            traversable,
            root_indices,
            entries: (0..all_terms.len()).map(|_| None).collect(),
            all_terms,
            all_term_idx,
            seen_epoch: vec![0; n],
            dist: vec![0; n],
            target_epoch: vec![0; n],
            queue: VecDeque::with_capacity(256),
            visited: Vec::with_capacity(256),
            epoch: 0,
        }
    }

    fn next_epoch(&mut self) -> u32 {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.seen_epoch.fill(0);
            self.target_epoch.fill(0);
            self.epoch = 1;
        }
        self.epoch
    }

    fn ensure_slot(&mut self, graph: &PassiveGraph, slot: usize) {
        if self.entries[slot].is_some() {
            return;
        }
        let mut parent = vec![u16::MAX; graph.dense_len()];
        let epoch = self.next_epoch();
        self.queue.clear();
        let mut remaining = 0usize;
        for &ti in &self.all_term_idx[slot..] {
            if ti != u16::MAX
                && self.traversable[ti as usize]
                && self.target_epoch[ti as usize] != epoch
            {
                self.target_epoch[ti as usize] = epoch;
                remaining += 1;
            }
        }
        for &s in if slot == 0 {
            &self.root_indices[..]
        } else {
            &[]
        }
        .iter()
        .chain(
            self.all_term_idx
                .get(slot.wrapping_sub(1))
                .filter(|&&i| slot > 0 && i != u16::MAX),
        ) {
            let si = s as usize;
            if self.traversable[si] && self.seen_epoch[si] != epoch {
                (self.seen_epoch[si], self.dist[si]) = (epoch, 0);
                remaining -= usize::from(self.target_epoch[si] == epoch && remaining > 0);
                self.queue.push_back(s);
            }
        }
        while remaining > 0
            && let Some(u) = self.queue.pop_front()
        {
            let du1 = self.dist[u as usize] + 1;
            for &v in graph.neighbor_indices(u) {
                let vi = v as usize;
                if self.traversable[vi] && self.seen_epoch[vi] != epoch {
                    (self.seen_epoch[vi], self.dist[vi], parent[vi]) = (epoch, du1, u);
                    if self.target_epoch[vi] == epoch {
                        remaining -= 1;
                        if remaining == 0 {
                            break;
                        }
                    }
                    self.queue.push_back(v);
                }
            }
        }
        let term_dists = self
            .all_term_idx
            .iter()
            .enumerate()
            .map(|(p, &ti)| {
                if p >= slot && ti != u16::MAX && self.seen_epoch[ti as usize] == epoch {
                    self.dist[ti as usize]
                } else {
                    u32::MAX
                }
            })
            .collect();
        self.entries[slot] = Some((term_dists, parent));
    }

    fn bfs_within(&mut self, graph: &PassiveGraph, allowed: &[bool], excluded: u16) -> u32 {
        let epoch = self.next_epoch();
        self.queue.clear();
        self.visited.clear();
        for &r in &self.root_indices {
            let ri = r as usize;
            if r != excluded && allowed[ri] && self.seen_epoch[ri] != epoch {
                (self.seen_epoch[ri], self.dist[ri]) = (epoch, 0);
                self.visited.push(r);
                self.queue.push_back(r);
            }
        }
        while let Some(u) = self.queue.pop_front() {
            let du1 = self.dist[u as usize] + 1;
            for &v in graph.neighbor_indices(u) {
                let vi = v as usize;
                if v != excluded && allowed[vi] && self.seen_epoch[vi] != epoch {
                    (self.seen_epoch[vi], self.dist[vi]) = (epoch, du1);
                    self.visited.push(v);
                    self.queue.push_back(v);
                }
            }
        }
        epoch
    }
}

pub(crate) fn solve_kmb_from_cache(
    graph: &PassiveGraph,
    cache: &mut CachedKmbBfs<'_>,
    positions: &[usize],
) -> Result<(BTreeSet<u32>, usize), SteinerError> {
    if positions.is_empty() {
        return Ok((BTreeSet::new(), 0));
    }
    let mut term_indices = Vec::with_capacity(positions.len());
    for &p in positions {
        let ti = cache.all_term_idx[p];
        if let Some(tid) =
            (ti == u16::MAX || !cache.traversable[ti as usize]).then_some(cache.all_terms[p])
        {
            return Err(SteinerError::UnreachableTerminal { node_id: tid });
        }
        term_indices.push(ti);
    }
    let k = positions.len();
    cache.ensure_slot(graph, 0);
    let mut closure_edges = Vec::with_capacity(((k + 1) * k) / 2);
    for (a, &pos) in positions.iter().enumerate() {
        let d = cache.entries[0].as_ref().expect("slot 0").0[pos];
        if d == u32::MAX {
            return Err(SteinerError::UnreachableTerminal {
                node_id: cache.all_terms[pos],
            });
        }
        closure_edges.push((d, 0, a + 1));
    }
    for a in 0..k.saturating_sub(1) {
        let slot = positions[a] + 1;
        cache.ensure_slot(graph, slot);
        let ea = &cache.entries[slot].as_ref().expect("slot").0;
        for (b, &pos_b) in positions.iter().enumerate().skip(a + 1) {
            if ea[pos_b] != u32::MAX {
                closure_edges.push((ea[pos_b], a + 1, b + 1));
            }
        }
    }
    closure_edges.sort_unstable();

    let mut uf: Vec<usize> = (0..=k).collect();
    let mut mst_edges = Vec::with_capacity(k);
    for (_, i, j) in closure_edges {
        let (mut ra, mut rb) = (i, j);
        while uf[ra] != ra {
            (uf[ra], ra) = (uf[uf[ra]], uf[ra]);
        }
        while uf[rb] != rb {
            (uf[rb], rb) = (uf[uf[rb]], uf[rb]);
        }
        if ra != rb {
            uf[rb] = ra;
            mst_edges.push((i, j));
            if mst_edges.len() == k {
                break;
            }
        }
    }
    if mst_edges.len() < k {
        return Err(SteinerError::UnreachableTerminal {
            node_id: cache.all_terms[positions[0]],
        });
    }
    let n = graph.dense_len();
    let (mut v_s_mask, mut is_protected, mut known_essential) =
        (vec![false; n], vec![false; n], vec![false; n]);
    let mut v_s_members = Vec::with_capacity(k * 8);
    let mut add_vs = |idx: u16| {
        if !v_s_mask[idx as usize] {
            v_s_mask[idx as usize] = true;
            v_s_members.push(idx);
        }
    };
    for &idx in cache.root_indices.iter().chain(term_indices.iter()) {
        add_vs(idx);
        is_protected[idx as usize] = true;
    }
    for (i, j) in mst_edges {
        let parent = &cache.entries[if i == 0 { 0 } else { positions[i - 1] + 1 }]
            .as_ref()
            .expect("mst")
            .1;
        let mut curr = term_indices[j - 1];
        while curr != u16::MAX {
            add_vs(curr);
            curr = parent[curr as usize];
        }
    }
    let (mut pruned_count, mut non_terminals) = (0usize, Vec::new());
    {
        let mut deg = vec![0u16; graph.node_count()];
        let mut leaf_q = VecDeque::new();
        for &idx in &v_s_members {
            let d = graph
                .neighbor_indices(idx)
                .iter()
                .filter(|&&v| v_s_mask[v as usize])
                .count() as u16;
            deg[idx as usize] = d;
            if d <= 1 && !is_protected[idx as usize] {
                leaf_q.push_back(idx);
            }
        }
        while let Some(cand) = leaf_q.pop_front() {
            if !v_s_mask[cand as usize] || is_protected[cand as usize] {
                continue;
            }
            v_s_mask[cand as usize] = false;
            pruned_count += 1;
            for &nb in graph.neighbor_indices(cand) {
                let ni = nb as usize;
                if v_s_mask[ni] {
                    deg[ni] = deg[ni].saturating_sub(1);
                    if deg[ni] <= 1 && !is_protected[ni] {
                        leaf_q.push_back(nb);
                    }
                }
            }
        }
        if pruned_count > 0 {
            v_s_members.retain(|&idx| v_s_mask[idx as usize]);
        }
    }
    loop {
        let depoch = cache.bfs_within(graph, &v_s_mask, u16::MAX);
        non_terminals.clear();
        for &idx in &v_s_members {
            let i = idx as usize;
            if !is_protected[i] && !known_essential[i] {
                let d = if cache.seen_epoch[i] == depoch {
                    cache.dist[i]
                } else {
                    u32::MAX
                };
                non_terminals.push((Reverse(d), Reverse(graph.node_by_idx(idx).skill_id), idx));
            }
        }
        non_terminals.sort_unstable();
        let Some(_) = non_terminals.iter().find(|&&(_, _, cand)| {
            let deg_in_vs = graph
                .neighbor_indices(cand)
                .iter()
                .filter(|&&v| v_s_mask[v as usize])
                .count();
            if deg_in_vs <= 1 {
                v_s_mask[cand as usize] = false;
                if let Some(p) = v_s_members.iter().position(|&x| x == cand) {
                    v_s_members.swap_remove(p);
                }
                pruned_count += 1;
                return true;
            }
            let repoch = cache.bfs_within(graph, &v_s_mask, cand);
            if term_indices
                .iter()
                .all(|&t| cache.seen_epoch[t as usize] == repoch)
            {
                let prev = v_s_members.len();
                v_s_members
                    .drain(..)
                    .for_each(|i| v_s_mask[i as usize] = false);
                for &idx in &cache.visited {
                    v_s_mask[idx as usize] = true;
                    v_s_members.push(idx);
                }
                pruned_count += prev.saturating_sub(v_s_members.len());
                true
            } else {
                known_essential[cand as usize] = true;
                false
            }
        }) else {
            break;
        };
    }
    cache
        .root_indices
        .iter()
        .for_each(|&r| v_s_mask[r as usize] = false);
    let out = v_s_members
        .iter()
        .filter(|&&i| v_s_mask[i as usize])
        .map(|&i| graph.node_by_idx(i).skill_id)
        .collect();
    Ok((out, pruned_count))
}
