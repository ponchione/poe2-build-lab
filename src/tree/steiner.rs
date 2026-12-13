use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::buildspec::{AttributeOverrides, BuildSpec, MilestoneContext};

use super::graph::{
    AscendancyTreeInfo, ClassTreeInfo, PassiveGraph, PassiveNode, VariantRequirement,
};
use super::legality::{ViolationCode, validate_tree_inferred};

/// Structured errors returned by the Kou–Markowsky–Berman Steiner backbone solver (§6.10 step 2).
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SteinerError {
    #[error("unknown or unplayable class '{class}'")]
    UnknownClass { class: String },
    #[error("unknown ascendancy '{ascendancy}'")]
    UnknownAscendancy { ascendancy: String },
    #[error("ascendancy '{ascendancy}' belongs to class '{expected_class}', not '{class}'")]
    AscendancyClassMismatch {
        class: String,
        ascendancy: String,
        expected_class: String,
    },
    #[error("required node {node_id} does not exist in PoE 2 v1.0 passive tree")]
    UnknownRequiredNode { node_id: u32 },
    #[error("required node {node_id} ('{name}') cannot be allocated: {reason}")]
    IllegalRequiredNode {
        node_id: u32,
        name: String,
        reason: String,
    },
    #[error(
        "required node {node_id} ('{name}') is excluded by the non-traversable blocked_nodes mask"
    )]
    BlockedRequiredNode { node_id: u32, name: String },
    #[error(
        "required node {node_id} ('{name}') requires ascendancy '{required_ascendancy}', but build has '{active_ascendancy}'"
    )]
    UnmetUnlockAscendancy {
        node_id: u32,
        name: String,
        required_ascendancy: String,
        active_ascendancy: String,
    },
    #[error(
        "required node {node_id} ('{name}') requires variant node {parent_node_id} set to effect {effect_id}"
    )]
    UnmetVariantRequirement {
        node_id: u32,
        name: String,
        parent_node_id: u32,
        effect_id: u32,
    },
    #[error("terminal node {node_id} is unreachable from start root(s) under traversability mask")]
    UnreachableTerminal { node_id: u32 },
    #[error(
        "Steiner backbone requires {required} {pool} points, exceeding milestone '{milestone}' budget {cap}"
    )]
    BudgetExceeded {
        pool: &'static str,
        milestone: String,
        required: u32,
        cap: u32,
    },
    #[error(
        "internal invariant violation: computed Steiner backbone failed tree legality: {detail}"
    )]
    LegalityInvariantViolated { detail: String },
}

/// Configuration for [`solve_steiner_backbone`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteinerOptions {
    /// Additional node IDs that must not be traversed (non-traversable mask).
    pub blocked_nodes: BTreeSet<u32>,
    /// Keep all valid ascendancy nodes already allocated in `spec.tree.nodes` and connect any
    /// additional required ascendancy nodes from `spec.tree.required` (default `true`).
    pub preserve_existing_ascendancy: bool,
    /// Prevent shortest paths from traversing through unrequested Keystones (default `true`).
    pub avoid_unrequested_keystones: bool,
    /// Enforce §6.4 Rule 3 `strict_ws_pool` when checking main-tree budget (default `false`).
    pub strict_ws_pool: bool,
    /// Reject backbones whose point cost exceeds the milestone's legal budget (default `true`).
    pub enforce_budget: bool,
}

impl Default for SteinerOptions {
    fn default() -> Self {
        Self {
            blocked_nodes: BTreeSet::new(),
            preserve_existing_ascendancy: true,
            avoid_unrequested_keystones: true,
            strict_ws_pool: false,
            enforce_budget: true,
        }
    }
}

/// Result of the Kou–Markowsky–Berman Steiner backbone solver (§6.10 step 2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteinerBackbone {
    pub class_name: String,
    pub ascendancy: String,
    pub main_roots: Vec<u32>,
    pub ascendancy_root: Option<u32>,
    /// Sorted Weapon Set 0 main-tree passive node IDs (excluding class start roots).
    pub main_nodes: Vec<u32>,
    /// Sorted ascendancy passive node IDs (excluding ascendancy start root).
    pub ascendancy_nodes: Vec<u32>,
    /// Main-tree required terminals after transitive `unlockConstraint` expansion.
    pub required_main_terminals: Vec<u32>,
    /// Ascendancy required terminals after transitive `unlockConstraint` expansion.
    pub required_ascendancy_terminals: Vec<u32>,
    /// Number of redundant non-terminal vertices pruned from the induced KMB subgraph.
    pub pruned_redundant_count: usize,
    /// Main-tree passive points spent (excluding `isFree` and start nodes).
    pub main_point_cost: u32,
    /// Ascendancy passive points spent (excluding `isFree` and `isMultipleChoiceOption` nodes).
    pub ascendancy_point_cost: u32,
    /// User-socketed main-tree jewel node IDs from `spec.tree.jewels` (outside `spec.tree.required`)
    /// preserved by routing them into the backbone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preserved_jewel_sockets: Vec<u32>,
    /// User-socketed jewel node IDs from `spec.tree.jewels` that could not be allocated in the
    /// backbone (e.g. blocked, over budget, or unselected ascendancy socket) and were removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omitted_jewel_sockets: Vec<u32>,
}

impl SteinerBackbone {
    /// Returns the combined sorted Set-0 node list (`main_nodes ∪ ascendancy_nodes`).
    pub fn all_set0_nodes(&self) -> Vec<u32> {
        self.main_nodes
            .iter()
            .chain(&self.ascendancy_nodes)
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// Materializes this backbone onto a clone of `base_spec`, producing a 100% legal Set-0
    /// `BuildSpec` ready for Step 3 greedy fill (clears weapon-set splits, preserves existing
    /// attribute/variant/jewel selections for kept nodes, assigns deterministic default attributes
    /// to newly introduced generic attribute nodes, and drops jewels for unallocated sockets).
    pub fn apply_to_spec(&self, base_spec: &BuildSpec, graph: &PassiveGraph) -> BuildSpec {
        let mut spec = base_spec.clone();
        let all_nodes = self.all_set0_nodes();
        let alloc_set: BTreeSet<u32> = all_nodes.iter().copied().collect();
        spec.tree.nodes = all_nodes;
        spec.tree.weapon_set_1.clear();
        spec.tree.weapon_set_2.clear();
        spec.tree.weapon_set_3.clear();

        let mut buckets: [BTreeSet<u32>; 3] = Default::default();
        for (i, src) in [
            &base_spec.tree.attributes.str,
            &base_spec.tree.attributes.dex,
            &base_spec.tree.attributes.int,
        ]
        .into_iter()
        .enumerate()
        {
            for &id in src {
                if alloc_set.contains(&id)
                    && graph.node(id).is_some_and(|n| n.is_generic_attribute)
                    && !buckets[..i].iter().any(|b| b.contains(&id))
                {
                    buckets[i].insert(id);
                }
            }
        }
        let def = default_attr_bucket(graph, &self.class_name) as usize;
        let mut variants: BTreeMap<u32, u32> = base_spec
            .tree
            .variants
            .iter()
            .filter_map(|(&k, &v)| alloc_set.contains(&k).then_some((k, v)))
            .collect();
        for &nid in &alloc_set {
            let Some(n) = graph.node(nid) else { continue };
            if n.is_generic_attribute && !buckets.iter().any(|b| b.contains(&nid)) {
                buckets[def].insert(nid);
            }
            if n.is_multiple_choice_variant
                && !variants.contains_key(&nid)
                && let Some(e) = n.variant_effects.iter().min_by_key(|e| e.effect_id)
            {
                variants.insert(nid, e.effect_id);
            }
        }
        let [s, d, i] = buckets;
        spec.tree.attributes = AttributeOverrides {
            str: s.into_iter().collect(),
            dex: d.into_iter().collect(),
            int: i.into_iter().collect(),
        };
        spec.tree.variants = variants;
        spec.tree.jewels.retain(|&sid, _| {
            alloc_set.contains(&sid) || graph.node(sid).is_some_and(|n| n.is_blighted)
        });
        spec
    }
}

/// Computes a minimum-point connected subgraph over `spec.tree.required` nodes from the character's
/// class start (and ascendancy start when applicable) using the Kou–Markowsky–Berman metric-closure
/// MST heuristic + iterative redundant-node pruning, respecting `unlockConstraint` chains and
/// non-traversable masks (§6.10 step 2).
pub fn solve_steiner_backbone(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    milestone: &MilestoneContext,
    options: &SteinerOptions,
) -> Result<SteinerBackbone, SteinerError> {
    let class_info =
        graph
            .class(&spec.character.class)
            .ok_or_else(|| SteinerError::UnknownClass {
                class: spec.character.class.clone(),
            })?;
    let asc_info: Option<&AscendancyTreeInfo> = if spec.character.ascendancy.is_empty() {
        None
    } else {
        let info = graph
            .ascendancy(&spec.character.ascendancy)
            .ok_or_else(|| SteinerError::UnknownAscendancy {
                ascendancy: spec.character.ascendancy.clone(),
            })?;
        if info.class_name != class_info.name {
            return Err(SteinerError::AscendancyClassMismatch {
                class: class_info.name.clone(),
                ascendancy: spec.character.ascendancy.clone(),
                expected_class: info.class_name.clone(),
            });
        }
        Some(info)
    };
    let env = SolveEnv {
        graph,
        spec,
        milestone,
        options,
        class_info,
        asc_info,
    };

    let (mut base_main, mut base_asc) = (BTreeSet::new(), BTreeSet::new());
    let req_set: BTreeSet<u32> = spec.tree.required.iter().copied().collect();
    let req_mc_parents: BTreeSet<u32> = req_set
        .iter()
        .filter_map(|&nid| env.resolve(nid))
        .filter(|n| n.is_multiple_choice_option)
        .filter_map(|n| n.multiple_choice_parent)
        .collect();
    if options.preserve_existing_ascendancy
        && let Some(asc) = asc_info
    {
        for &nid in &spec.tree.nodes {
            if let Some(node) = env.resolve(nid)
                && !node.is_unallocatable()
                && !node.is_blighted
                && !node.is_ascendancy_start
                && graph.node_belongs_to_ascendancy(node, asc)
                && !(!req_set.contains(&nid)
                    && node.is_multiple_choice_option
                    && node
                        .multiple_choice_parent
                        .is_some_and(|p| req_mc_parents.contains(&p)))
            {
                base_asc.insert(nid);
            }
        }
    }
    for &nid in &spec.tree.required {
        env.classify_and_insert(nid, &mut base_main, &mut base_asc)?;
    }

    let (mut extra_jewels, mut omitted_jewels) = (Vec::new(), BTreeSet::new());
    for &sid in spec.tree.jewels.keys() {
        if base_main.contains(&sid) || base_asc.contains(&sid) {
            continue;
        }
        match graph.node(sid) {
            Some(n) if n.is_blighted => {}
            Some(n)
                if n.is_jewel_socket
                    && !n.is_unallocatable()
                    && !n.is_start_node()
                    && !options.blocked_nodes.contains(&sid)
                    && n.ascendancy_id.is_none() =>
            {
                extra_jewels.push(sid);
            }
            _ => {
                omitted_jewels.insert(sid);
            }
        }
    }
    let extras_simple = extra_jewels.iter().all(|&sid| {
        env.resolve(sid).is_some_and(|n| {
            !n.is_keystone
                && n.unlock_constraint_nodes.is_empty()
                && n.unlock_constraint_ascendancy.is_none()
                && n.variant_requirement.is_none()
                && n.multiple_choice_parent.is_none()
        })
    });
    env.expand_required(&mut base_main, &mut base_asc)?;
    let (asc_nodes, pruned_asc, asc_cost, main_roots) =
        env.solve_ascendancy_and_roots(&base_asc)?;
    let extra_set: BTreeSet<u32> = extra_jewels.iter().copied().collect();
    let (base_trav, touches_extra) = env.build_main_traversable(
        &main_roots,
        &base_main,
        &asc_nodes,
        (!extra_set.is_empty()).then_some(&extra_set),
    );
    let mut all_candidates = base_main.clone();
    all_candidates.extend(extra_jewels.iter().copied());
    let mut cache_opt = (extra_jewels.is_empty() || (extras_simple && !touches_extra)).then(|| {
        let all_terms = all_candidates
            .iter()
            .copied()
            .filter(|t| !main_roots.contains(t))
            .collect();
        CachedKmbBfs::new(graph, &main_roots, all_terms, &base_trav)
    });

    let mut run_trial = |trial: &BTreeSet<u32>| -> Result<SteinerBackbone, SteinerError> {
        let (mut m_terms, mut a_terms) = (trial.clone(), base_asc.clone());
        let (mr, an, pa, ac, mn, pm) = if let Some(cache) = cache_opt.as_mut() {
            let (mn, pm) = if trial.is_empty() {
                (Vec::new(), 0)
            } else {
                let pos: Vec<usize> = cache
                    .all_terms
                    .iter()
                    .enumerate()
                    .filter_map(|(i, nid)| trial.contains(nid).then_some(i))
                    .collect();
                let (a, p) = solve_kmb_from_cache(graph, cache, &pos)?;
                (a.into_iter().collect(), p)
            };
            (
                main_roots.clone(),
                asc_nodes.clone(),
                pruned_asc,
                asc_cost,
                mn,
                pm,
            )
        } else {
            env.expand_required(&mut m_terms, &mut a_terms)?;
            let (an, pa, ac, mr) = env.solve_ascendancy_and_roots(&a_terms)?;
            let (mn, pm) = if m_terms.is_empty() {
                (Vec::new(), 0)
            } else {
                let (trav, _) = env.build_main_traversable(&mr, &m_terms, &an, None);
                let tv: Vec<u32> = m_terms.iter().copied().collect();
                let (a, p) = solve_kmb_steiner_dense(graph, &mr, &tv, &trav)?;
                (a.into_iter().collect(), p)
            };
            (mr, an, pa, ac, mn, pm)
        };
        let main_point_cost = mn
            .iter()
            .filter(|&&id| {
                graph
                    .node(id)
                    .is_some_and(|n| !n.is_free && !n.is_start_node())
            })
            .count() as u32;
        env.validate_backbone(SteinerBackbone {
            class_name: class_info.name.clone(),
            ascendancy: asc_info.map_or_else(String::new, |a| a.id.clone()),
            main_roots: mr,
            ascendancy_root: asc_info.map(|a| a.start_node_id),
            main_nodes: mn,
            ascendancy_nodes: an,
            required_main_terminals: m_terms.into_iter().collect(),
            required_ascendancy_terminals: a_terms.into_iter().collect(),
            pruned_redundant_count: pa + pm,
            main_point_cost,
            ascendancy_point_cost: ac,
            preserved_jewel_sockets: Vec::new(),
            omitted_jewel_sockets: Vec::new(),
        })
    };
    let finish = |mut bb: SteinerBackbone, kept: Vec<u32>, omitted: BTreeSet<u32>| {
        bb.preserved_jewel_sockets = kept;
        bb.omitted_jewel_sockets = omitted.into_iter().collect();
        Ok(bb)
    };
    if extra_jewels.is_empty() {
        return finish(run_trial(&base_main)?, Vec::new(), omitted_jewels);
    }
    if let Ok(bb) = run_trial(&all_candidates) {
        return finish(bb, extra_jewels, omitted_jewels);
    }
    let (mut best, mut kept_extras, mut trial_main) =
        (run_trial(&base_main)?, Vec::new(), base_main);
    for sid in extra_jewels {
        trial_main.insert(sid);
        if let Ok(bb) = run_trial(&trial_main) {
            best = bb;
            kept_extras.push(sid);
        } else {
            trial_main.remove(&sid);
            omitted_jewels.insert(sid);
        }
    }
    finish(best, kept_extras, omitted_jewels)
}

struct SolveEnv<'a> {
    graph: &'a PassiveGraph,
    spec: &'a BuildSpec,
    milestone: &'a MilestoneContext,
    options: &'a SteinerOptions,
    class_info: &'a ClassTreeInfo,
    asc_info: Option<&'a AscendancyTreeInfo>,
}

impl<'a> SolveEnv<'a> {
    #[inline]
    fn resolve(&self, nid: u32) -> Option<&'a PassiveNode> {
        self.graph.resolve_node_ref(
            nid,
            Some(&self.class_info.name),
            self.asc_info.map(|a| a.id.as_str()),
        )
    }

    fn classify_and_insert(
        &self,
        nid: u32,
        main_terms: &mut BTreeSet<u32>,
        asc_terms: &mut BTreeSet<u32>,
    ) -> Result<bool, SteinerError> {
        let Some(node) = self.graph.node(nid) else {
            return Err(SteinerError::UnknownRequiredNode { node_id: nid });
        };
        if nid == self.class_info.start_node_id
            || self.asc_info.is_some_and(|a| nid == a.start_node_id)
        {
            return Ok(false);
        }
        let bad_reason: Option<String> = if node.is_blighted {
            Some("item-granted (isBlighted) node cannot be allocated on the tree".into())
        } else if node.is_unallocatable() {
            Some("mastery or blank placeholder node is unallocatable".into())
        } else if node.is_class_start() {
            Some("foreign class start node cannot be allocated".into())
        } else if self.options.blocked_nodes.contains(&nid) {
            return Err(SteinerError::BlockedRequiredNode {
                node_id: nid,
                name: node.name.clone(),
            });
        } else if node.is_ascendancy_start {
            Some("foreign ascendancy start node cannot be allocated".into())
        } else if node.ascendancy_id.is_some()
            && self
                .asc_info
                .is_none_or(|a| !self.graph.node_belongs_to_ascendancy(node, a))
        {
            Some(format!(
                "ascendancy node ({:?}) does not belong to active ascendancy",
                node.ascendancy_id
            ))
        } else {
            None
        };
        if let Some(reason) = bad_reason {
            return Err(SteinerError::IllegalRequiredNode {
                node_id: nid,
                name: node.name.clone(),
                reason,
            });
        }
        Ok(if node.ascendancy_id.is_some() {
            asc_terms.insert(nid)
        } else {
            main_terms.insert(nid)
        })
    }

    fn expand_required(
        &self,
        main_terms: &mut BTreeSet<u32>,
        asc_terms: &mut BTreeSet<u32>,
    ) -> Result<(), SteinerError> {
        let mut worklist: VecDeque<u32> =
            main_terms.iter().chain(asc_terms.iter()).copied().collect();
        while let Some(nid) = worklist.pop_front() {
            let node = self
                .resolve(nid)
                .ok_or(SteinerError::UnknownRequiredNode { node_id: nid })?;
            if let Some(ref req_asc) = node.unlock_constraint_ascendancy
                && self
                    .asc_info
                    .is_none_or(|a| a.id != *req_asc && a.base_ascendancy_id != *req_asc)
            {
                return Err(SteinerError::UnmetUnlockAscendancy {
                    node_id: nid,
                    name: node.name.clone(),
                    required_ascendancy: req_asc.clone(),
                    active_ascendancy: self.spec.character.ascendancy.clone(),
                });
            }
            if let Some(VariantRequirement {
                parent_node_id,
                effect_id,
            }) = node.variant_requirement
            {
                if self.spec.tree.variants.get(&parent_node_id).copied() != Some(effect_id) {
                    return Err(SteinerError::UnmetVariantRequirement {
                        node_id: nid,
                        name: node.name.clone(),
                        parent_node_id,
                        effect_id,
                    });
                }
                if self.classify_and_insert(parent_node_id, main_terms, asc_terms)? {
                    worklist.push_back(parent_node_id);
                }
            }
            for dep_id in node
                .multiple_choice_parent
                .into_iter()
                .chain(node.unlock_constraint_nodes.iter().copied())
            {
                if self.classify_and_insert(dep_id, main_terms, asc_terms)? {
                    worklist.push_back(dep_id);
                }
            }
        }
        Ok(())
    }

    fn solve_ascendancy_and_roots(
        &self,
        asc_terms: &BTreeSet<u32>,
    ) -> Result<(Vec<u32>, usize, u32, Vec<u32>), SteinerError> {
        let (asc_nodes, pruned_asc) = if let Some(asc) = self.asc_info
            && !asc_terms.is_empty()
        {
            let trav = self.build_asc_traversable(asc, asc_terms);
            let term_vec: Vec<u32> = asc_terms.iter().copied().collect();
            let (alloc, pruned) =
                solve_kmb_steiner_dense(self.graph, &[asc.start_node_id], &term_vec, &trav)?;
            (alloc.into_iter().collect::<Vec<_>>(), pruned)
        } else {
            (Vec::new(), 0)
        };
        let mut alt_starts = BTreeSet::new();
        for &nid in &asc_nodes {
            let Some(node) = self.resolve(nid) else {
                continue;
            };
            let var_starts = node
                .is_multiple_choice_variant
                .then(|| {
                    self.spec.tree.variants.get(&nid).copied().or_else(|| {
                        node.variant_effects
                            .iter()
                            .min_by_key(|e| e.effect_id)
                            .map(|e| e.effect_id)
                    })
                })
                .flatten()
                .and_then(|eid| node.variant_effect(eid))
                .map(|e| e.alternate_class_starts.as_slice())
                .unwrap_or(&[]);
            for cls in node.alternate_class_starts.iter().chain(var_starts.iter()) {
                if let Some(sid) = self.graph.start_node_for_class_name(cls) {
                    alt_starts.insert(sid);
                }
            }
        }
        let mut main_roots = vec![self.class_info.start_node_id];
        for sid in alt_starts {
            if self
                .graph
                .node(sid)
                .is_some_and(PassiveNode::is_class_start)
                && !main_roots.contains(&sid)
            {
                main_roots.push(sid);
            }
        }
        let asc_cost = asc_nodes
            .iter()
            .filter(|&&id| {
                self.graph.node(id).is_some_and(|n| {
                    !n.is_free && !n.is_multiple_choice_option && !n.is_start_node()
                })
            })
            .count() as u32;
        Ok((asc_nodes, pruned_asc, asc_cost, main_roots))
    }

    fn build_asc_traversable(
        &self,
        asc: &AscendancyTreeInfo,
        asc_terms: &BTreeSet<u32>,
    ) -> Vec<bool> {
        let mut allowed = vec![false; self.graph.dense_len()];
        if let Some(sidx) = self.graph.node_idx(asc.start_node_id) {
            allowed[sidx as usize] = true;
        }
        for &nid in self.graph.ascendancy_nodes(&asc.id) {
            if nid == asc.start_node_id {
                continue;
            }
            let Some(idx) = self.graph.node_idx(nid) else {
                continue;
            };
            let n = self.graph.node_by_idx(idx);
            if !self.graph.node_belongs_to_ascendancy(n, asc)
                || n.is_unallocatable()
                || n.is_blighted
                || self.options.blocked_nodes.contains(&nid)
                || (n.is_multiple_choice_option && !asc_terms.contains(&nid))
                || n.variant_requirement.is_some_and(|vr| {
                    !asc_terms.contains(&vr.parent_node_id)
                        || self.spec.tree.variants.get(&vr.parent_node_id) != Some(&vr.effect_id)
                })
                || !n
                    .unlock_constraint_nodes
                    .iter()
                    .all(|r| *r == asc.start_node_id || asc_terms.contains(r))
            {
                continue;
            }
            allowed[idx as usize] = true;
        }
        allowed
    }

    fn build_main_traversable(
        &self,
        main_roots: &[u32],
        main_terms: &BTreeSet<u32>,
        asc_nodes: &[u32],
        extra_check: Option<&BTreeSet<u32>>,
    ) -> (Vec<bool>, bool) {
        let (g, n) = (self.graph, self.graph.dense_len());
        let (mut allowed, mut guaranteed, mut is_term, mut blocked) = (
            vec![false; n],
            vec![false; n],
            vec![false; n],
            vec![false; n],
        );
        let mark = |dst: &mut [bool], id: u32| {
            if let Some(i) = g.node_idx(id) {
                dst[i as usize] = true;
            }
        };
        for &r in main_roots {
            mark(&mut allowed, r);
            mark(&mut guaranteed, r);
        }
        for id in self
            .asc_info
            .map(|a| a.start_node_id)
            .into_iter()
            .chain(asc_nodes.iter().copied())
        {
            mark(&mut guaranteed, id);
        }
        for &id in main_terms {
            mark(&mut guaranteed, id);
            mark(&mut is_term, id);
        }
        for &id in &self.options.blocked_nodes {
            mark(&mut blocked, id);
        }
        let mut touches_extra = false;
        for idx in 0..n {
            if allowed[idx] {
                continue;
            }
            let node = g.node_by_idx(idx as u16);
            if node.ascendancy_id.is_some()
                || node.is_unallocatable()
                || node.is_blighted
                || node.is_start_node()
                || blocked[idx]
                || (self.options.avoid_unrequested_keystones && node.is_keystone && !is_term[idx])
                || node
                    .unlock_constraint_ascendancy
                    .as_deref()
                    .is_some_and(|r| {
                        self.asc_info
                            .is_none_or(|a| a.id != r && a.base_ascendancy_id != r)
                    })
            {
                continue;
            }
            if let Some(vr) = node.variant_requirement {
                touches_extra |= extra_check.is_some_and(|ex| ex.contains(&vr.parent_node_id));
                if g.node_idx(vr.parent_node_id)
                    .is_none_or(|pi| !guaranteed[pi as usize])
                    || self.spec.tree.variants.get(&vr.parent_node_id) != Some(&vr.effect_id)
                {
                    continue;
                }
            }
            if !node.unlock_constraint_nodes.is_empty() {
                touches_extra |= extra_check
                    .is_some_and(|ex| node.unlock_constraint_nodes.iter().any(|r| ex.contains(r)));
                if !node
                    .unlock_constraint_nodes
                    .iter()
                    .all(|&req| g.node_idx(req).is_some_and(|ri| guaranteed[ri as usize]))
                {
                    continue;
                }
            }
            allowed[idx] = true;
        }
        (allowed, touches_extra)
    }

    fn validate_backbone(
        &self,
        backbone: SteinerBackbone,
    ) -> Result<SteinerBackbone, SteinerError> {
        let applied = backbone.apply_to_spec(self.spec, self.graph);
        let (_, val) = validate_tree_inferred(
            self.graph,
            &applied,
            self.milestone,
            self.options.strict_ws_pool,
        );
        if self.options.enforce_budget {
            let asc_cap = val.budget.ascendancy_points_cap;
            if backbone.ascendancy_point_cost > asc_cap {
                return Err(SteinerError::BudgetExceeded {
                    pool: "ascendancy",
                    milestone: self.milestone.name.clone(),
                    required: backbone.ascendancy_point_cost,
                    cap: asc_cap,
                });
            }
            let main_cap = if self.options.strict_ws_pool {
                val.budget
                    .total_points_cap
                    .min(val.budget.strict_main_set0_cap)
            } else {
                val.budget.total_points_cap
            };
            if backbone.main_point_cost > main_cap {
                return Err(SteinerError::BudgetExceeded {
                    pool: "main-tree Set 0",
                    milestone: self.milestone.name.clone(),
                    required: backbone.main_point_cost,
                    cap: main_cap,
                });
            }
        }
        if let Some(detail) = Some(
            val.violations
                .iter()
                .filter(|v| {
                    self.options.enforce_budget
                        || !matches!(
                            v.code,
                            ViolationCode::PassivePointsOverspent
                                | ViolationCode::StrictWsPoolOverspent
                                | ViolationCode::AscendancyPointsOverspent
                        )
                })
                .map(|v| format!("[Rule {} {}] {}", v.rule, v.code.as_str(), v.message))
                .collect::<Vec<_>>()
                .join("; "),
        )
        .filter(|s| !s.is_empty())
        {
            return Err(SteinerError::LegalityInvariantViolated { detail });
        }
        Ok(backbone)
    }
}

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

fn solve_kmb_steiner_dense(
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

struct CachedKmbBfs<'a> {
    traversable: &'a [bool],
    root_indices: Vec<u16>,
    all_terms: Vec<u32>,
    all_term_idx: Vec<u16>,
    entries: Vec<Option<(Vec<u32>, Vec<u16>)>>,
    seen_epoch: Vec<u32>,
    dist: Vec<u32>,
    target_epoch: Vec<u32>,
    queue: VecDeque<u16>,
    visited: Vec<u16>,
    epoch: u32,
}

impl<'a> CachedKmbBfs<'a> {
    fn new(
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

fn solve_kmb_from_cache(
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

/// Deterministic default attribute bucket (0 = Str, 1 = Dex, 2 = Int) based on class base stats.
fn default_attr_bucket(graph: &PassiveGraph, class_name: &str) -> u8 {
    match graph.class(class_name) {
        Some(c) if c.base_int >= c.base_str && c.base_int >= c.base_dex => 2,
        Some(c) if c.base_dex >= c.base_str => 1,
        _ => 0,
    }
}
