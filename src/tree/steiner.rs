use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::buildspec::{AttributeOverrides, BuildSpec, MilestoneContext};

use super::graph::{AscendancyTreeInfo, PassiveGraph, PassiveNode, VariantRequirement};
use super::legality::{EngineTreeGrants, validate_tree};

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

    #[error("internal invariant violation: computed Steiner backbone failed tree legality: {detail}")]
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
        let mut combined: BTreeSet<u32> = BTreeSet::new();
        combined.extend(self.main_nodes.iter().copied());
        combined.extend(self.ascendancy_nodes.iter().copied());
        combined.into_iter().collect()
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

        // Preserve existing generic attribute choices for allocated nodes, drop unallocated ones,
        // and deterministically assign default choices for any new generic attribute nodes.
        let mut str_set: BTreeSet<u32> = base_spec
            .tree
            .attributes
            .str
            .iter()
            .copied()
            .filter(|id| {
                alloc_set.contains(id)
                    && graph.node(*id).is_some_and(|n| n.is_generic_attribute)
            })
            .collect();
        let mut dex_set: BTreeSet<u32> = base_spec
            .tree
            .attributes
            .dex
            .iter()
            .copied()
            .filter(|id| {
                alloc_set.contains(id)
                    && !str_set.contains(id)
                    && graph.node(*id).is_some_and(|n| n.is_generic_attribute)
            })
            .collect();
        let mut int_set: BTreeSet<u32> = base_spec
            .tree
            .attributes
            .int
            .iter()
            .copied()
            .filter(|id| {
                alloc_set.contains(id)
                    && !str_set.contains(id)
                    && !dex_set.contains(id)
                    && graph.node(*id).is_some_and(|n| n.is_generic_attribute)
            })
            .collect();

        let default_attr = default_attr_bucket(graph, &self.class_name);
        for &nid in &alloc_set {
            if graph.node(nid).is_some_and(|n| n.is_generic_attribute)
                && !str_set.contains(&nid)
                && !dex_set.contains(&nid)
                && !int_set.contains(&nid)
            {
                match default_attr {
                    0 => {
                        str_set.insert(nid);
                    }
                    1 => {
                        dex_set.insert(nid);
                    }
                    _ => {
                        int_set.insert(nid);
                    }
                }
            }
        }

        spec.tree.attributes = AttributeOverrides {
            str: str_set.into_iter().collect(),
            dex: dex_set.into_iter().collect(),
            int: int_set.into_iter().collect(),
        };

        // Keep variant choices for allocated variant nodes; default any newly allocated variant
        // node to its first valid effect ID (sorted by effect_id).
        let mut variants: BTreeMap<u32, u32> = base_spec
            .tree
            .variants
            .iter()
            .filter(|&(&nid, _)| alloc_set.contains(&nid))
            .map(|(&k, &v)| (k, v))
            .collect();
        for &nid in &alloc_set {
            if let Some(node) = graph.node(nid)
                && node.is_multiple_choice_variant
                && !variants.contains_key(&nid)
                && let Some(first_eff) = node.variant_effects.iter().min_by_key(|e| e.effect_id)
            {
                variants.insert(nid, first_eff.effect_id);
            }
        }
        spec.tree.variants = variants;

        // Keep only jewels whose socket is allocated in the backbone (or is a blighted socket).
        spec.tree.jewels.retain(|&socket_id, _| {
            alloc_set.contains(&socket_id)
                || graph.node(socket_id).is_some_and(|n| n.is_blighted)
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
    let class_info = graph
        .class(&spec.character.class)
        .ok_or_else(|| SteinerError::UnknownClass {
            class: spec.character.class.clone(),
        })?;

    let asc_info: Option<&AscendancyTreeInfo> = if spec.character.ascendancy.is_empty() {
        None
    } else {
        let info = graph.ascendancy(&spec.character.ascendancy).ok_or_else(|| {
            SteinerError::UnknownAscendancy {
                ascendancy: spec.character.ascendancy.clone(),
            }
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

    // 1. Collect seed terminals (optional existing ascendancy nodes + spec.tree.required),
    //    allowing `spec.tree.required` to replace an existing `isMultipleChoiceOption` under the
    //    same `multiple_choice_parent` without triggering Rule 7 conflict (M14).
    let mut base_main_terminals: BTreeSet<u32> = BTreeSet::new();
    let mut base_asc_terminals: BTreeSet<u32> = BTreeSet::new();

    let req_set: BTreeSet<u32> = spec.tree.required.iter().copied().collect();
    let mut req_mc_parents: BTreeSet<u32> = BTreeSet::new();
    for &nid in &req_set {
        if let Some(node) = graph.resolve_node(
            nid,
            Some(&class_info.name),
            asc_info.map(|a| a.id.as_str()),
        ) && node.is_multiple_choice_option
            && let Some(parent) = node.multiple_choice_parent
        {
            req_mc_parents.insert(parent);
        }
    }

    if options.preserve_existing_ascendancy
        && let Some(asc) = asc_info
    {
        for &nid in &spec.tree.nodes {
            if let Some(node) = graph.resolve_node(nid, Some(&class_info.name), Some(asc.id.as_str()))
                && !node.is_unallocatable()
                && !node.is_blighted
                && !node.is_ascendancy_start
                && graph.node_belongs_to_ascendancy(&node, asc)
            {
                if !req_set.contains(&nid)
                    && node.is_multiple_choice_option
                    && node
                        .multiple_choice_parent
                        .is_some_and(|p| req_mc_parents.contains(&p))
                {
                    continue;
                }
                base_asc_terminals.insert(nid);
            }
        }
    }

    for &nid in &spec.tree.required {
        classify_and_insert_terminal(
            graph,
            nid,
            class_info.start_node_id,
            asc_info,
            &options.blocked_nodes,
            &mut base_main_terminals,
            &mut base_asc_terminals,
        )?;
    }

    // Collect user-socketed jewel nodes from `spec.tree.jewels` that are not already in
    // `required` / `base_*_terminals` so user jewels are preserved whenever legal & in budget,
    // or explicitly flagged in `omitted_jewel_sockets` when they cannot be preserved (M14).
    let mut extra_jewel_sockets: Vec<u32> = Vec::new();
    let mut permanently_omitted_jewels: BTreeSet<u32> = BTreeSet::new();
    for &socket_id in spec.tree.jewels.keys() {
        if base_main_terminals.contains(&socket_id) || base_asc_terminals.contains(&socket_id) {
            continue;
        }
        let Some(node) = graph.node(socket_id) else {
            permanently_omitted_jewels.insert(socket_id);
            continue;
        };
        // `isBlighted` Sinister Jewel Sockets are granted by Voices/Zarokh's Gift, not tree routing.
        if node.is_blighted {
            continue;
        }
        if !node.is_jewel_socket
            || node.is_unallocatable()
            || node.is_start_node()
            || options.blocked_nodes.contains(&socket_id)
        {
            permanently_omitted_jewels.insert(socket_id);
            continue;
        }
        if node.ascendancy_id.is_some() {
            // Ascendancy sockets (e.g. Lich 17788) are only kept if preserved/selected by Stage 1.
            permanently_omitted_jewels.insert(socket_id);
            continue;
        }
        extra_jewel_sockets.push(socket_id);
    }

    if extra_jewel_sockets.is_empty() {
        let mut backbone = solve_steiner_with_terminals(
            graph,
            spec,
            milestone,
            options,
            class_info,
            asc_info,
            base_main_terminals,
            base_asc_terminals,
        )?;
        backbone.omitted_jewel_sockets = permanently_omitted_jewels.into_iter().collect();
        return Ok(backbone);
    }

    // Fast path: try preserving all extra user jewel sockets together.
    let mut all_main = base_main_terminals.clone();
    all_main.extend(extra_jewel_sockets.iter().copied());
    if let Ok(mut backbone) = solve_steiner_with_terminals(
        graph,
        spec,
        milestone,
        options,
        class_info,
        asc_info,
        all_main,
        base_asc_terminals.clone(),
    ) {
        backbone.preserved_jewel_sockets = extra_jewel_sockets;
        backbone.omitted_jewel_sockets = permanently_omitted_jewels.into_iter().collect();
        return Ok(backbone);
    }

    // Fallback: solve mandatory `required` terminals first, then greedily preserve as many
    // user jewel sockets as fit within budget & legality; warn via `omitted_jewel_sockets`.
    let mut best_backbone = solve_steiner_with_terminals(
        graph,
        spec,
        milestone,
        options,
        class_info,
        asc_info,
        base_main_terminals.clone(),
        base_asc_terminals.clone(),
    )?;
    let mut kept_extras: Vec<u32> = Vec::new();
    let mut trial_main = base_main_terminals;
    for socket_id in extra_jewel_sockets {
        trial_main.insert(socket_id);
        match solve_steiner_with_terminals(
            graph,
            spec,
            milestone,
            options,
            class_info,
            asc_info,
            trial_main.clone(),
            base_asc_terminals.clone(),
        ) {
            Ok(bb) => {
                best_backbone = bb;
                kept_extras.push(socket_id);
            }
            Err(_) => {
                trial_main.remove(&socket_id);
                permanently_omitted_jewels.insert(socket_id);
            }
        }
    }
    best_backbone.preserved_jewel_sockets = kept_extras;
    best_backbone.omitted_jewel_sockets = permanently_omitted_jewels.into_iter().collect();
    Ok(best_backbone)
}

#[allow(clippy::too_many_arguments)]
fn solve_steiner_with_terminals(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    milestone: &MilestoneContext,
    options: &SteinerOptions,
    class_info: &super::graph::ClassTreeInfo,
    asc_info: Option<&AscendancyTreeInfo>,
    mut main_terminals: BTreeSet<u32>,
    mut asc_terminals: BTreeSet<u32>,
) -> Result<SteinerBackbone, SteinerError> {

    // 2. Transitively expand `unlockConstraint`, `variant_requirement`, and `multiple_choice_parent`.
    let mut worklist: VecDeque<u32> = VecDeque::new();
    worklist.extend(main_terminals.iter().copied());
    worklist.extend(asc_terminals.iter().copied());

    while let Some(nid) = worklist.pop_front() {
        let node = graph
            .resolve_node(
                nid,
                Some(&class_info.name),
                asc_info.map(|a| a.id.as_str()),
            )
            .ok_or(SteinerError::UnknownRequiredNode { node_id: nid })?;

        if let Some(ref req_asc) = node.unlock_constraint_ascendancy {
            let matches = asc_info
                .is_some_and(|a| a.id == *req_asc || a.base_ascendancy_id == *req_asc);
            if !matches {
                return Err(SteinerError::UnmetUnlockAscendancy {
                    node_id: nid,
                    name: node.name.clone(),
                    required_ascendancy: req_asc.clone(),
                    active_ascendancy: spec.character.ascendancy.clone(),
                });
            }
        }

        if let Some(VariantRequirement {
            parent_node_id,
            effect_id,
        }) = node.variant_requirement
        {
            if spec.tree.variants.get(&parent_node_id).copied() != Some(effect_id) {
                return Err(SteinerError::UnmetVariantRequirement {
                    node_id: nid,
                    name: node.name.clone(),
                    parent_node_id,
                    effect_id,
                });
            }
            if classify_and_insert_terminal(
                graph,
                parent_node_id,
                class_info.start_node_id,
                asc_info,
                &options.blocked_nodes,
                &mut main_terminals,
                &mut asc_terminals,
            )? {
                worklist.push_back(parent_node_id);
            }
        }

        if let Some(parent_id) = node.multiple_choice_parent
            && classify_and_insert_terminal(
                graph,
                parent_id,
                class_info.start_node_id,
                asc_info,
                &options.blocked_nodes,
                &mut main_terminals,
                &mut asc_terminals,
            )?
        {
            worklist.push_back(parent_id);
        }

        for &req_id in &node.unlock_constraint_nodes {
            if classify_and_insert_terminal(
                graph,
                req_id,
                class_info.start_node_id,
                asc_info,
                &options.blocked_nodes,
                &mut main_terminals,
                &mut asc_terminals,
            )? {
                worklist.push_back(req_id);
            }
        }
    }

    // 3. Solve Ascendancy Steiner subgraph first so ascendancy grants (AlternateClassStart,
    //    ExtraPoints, PassivePointsToWeaponSetPoints, AdditionalWeaponSet) feed main-tree routing.
    let mut total_pruned = 0usize;
    let ascendancy_nodes: Vec<u32> = if let Some(asc) = asc_info {
        if asc_terminals.is_empty() {
            Vec::new()
        } else {
            let asc_traversable = build_ascendancy_traversable_mask(
                graph,
                asc,
                spec,
                &asc_terminals,
                &options.blocked_nodes,
            );
            let asc_term_vec: Vec<u32> = asc_terminals.iter().copied().collect();
            let (alloc_asc, pruned_asc) = solve_kmb_steiner_subgraph(
                graph,
                &[asc.start_node_id],
                &asc_term_vec,
                &asc_traversable,
            )?;
            total_pruned += pruned_asc;
            alloc_asc.into_iter().collect()
        }
    } else {
        Vec::new()
    };

    // Infer grants from the resolved ascendancy nodes + variant selections (defaulting newly
    // allocated variant nodes first so AlternateClassStart / ExtraPoints feed main routing, M14).
    let mut asc_only_spec = spec.clone();
    asc_only_spec.tree.nodes = ascendancy_nodes.clone();
    asc_only_spec.tree.weapon_set_1.clear();
    asc_only_spec.tree.weapon_set_2.clear();
    asc_only_spec.tree.weapon_set_3.clear();
    for &nid in &ascendancy_nodes {
        if let Some(node) = graph.node(nid)
            && node.is_multiple_choice_variant
            && !asc_only_spec.tree.variants.contains_key(&nid)
            && let Some(first_eff) = node.variant_effects.iter().min_by_key(|e| e.effect_id)
        {
            asc_only_spec.tree.variants.insert(nid, first_eff.effect_id);
        }
    }
    let asc_grants =
        EngineTreeGrants::infer_from_tree_with_strict(graph, &asc_only_spec, options.strict_ws_pool);

    let mut main_roots: Vec<u32> = vec![class_info.start_node_id];
    for &alt_start in &asc_grants.alternate_class_start_nodes {
        if graph.node(alt_start).is_some_and(PassiveNode::is_class_start)
            && !main_roots.contains(&alt_start)
        {
            main_roots.push(alt_start);
        }
    }

    // 4. Build main-tree non-traversable mask & solve KMB Steiner over main_terminals.
    let main_nodes: Vec<u32> = if main_terminals.is_empty() {
        Vec::new()
    } else {
        let mut guaranteed: BTreeSet<u32> = BTreeSet::new();
        guaranteed.extend(main_roots.iter().copied());
        if let Some(asc) = asc_info {
            guaranteed.insert(asc.start_node_id);
        }
        guaranteed.extend(ascendancy_nodes.iter().copied());
        guaranteed.extend(main_terminals.iter().copied());

        let main_traversable = build_main_traversable_mask(
            graph,
            &main_roots,
            asc_info,
            spec,
            &main_terminals,
            &guaranteed,
            &options.blocked_nodes,
            options.avoid_unrequested_keystones,
        );
        let main_term_vec: Vec<u32> = main_terminals.iter().copied().collect();
        let (alloc_main, pruned_main) =
            solve_kmb_steiner_subgraph(graph, &main_roots, &main_term_vec, &main_traversable)?;
        total_pruned += pruned_main;
        alloc_main.into_iter().collect()
    };

    // 5. Compute point costs and check milestone budgets + §6.4 tree legality.
    let main_point_cost = main_nodes
        .iter()
        .filter(|&&nid| graph.node(nid).is_some_and(|n| !n.is_free && !n.is_start_node()))
        .count() as u32;
    let ascendancy_point_cost = ascendancy_nodes
        .iter()
        .filter(|&&nid| {
            graph
                .node(nid)
                .is_some_and(|n| !n.is_free && !n.is_multiple_choice_option && !n.is_start_node())
        })
        .count() as u32;

    let backbone = SteinerBackbone {
        class_name: class_info.name.clone(),
        ascendancy: asc_info.map_or_else(String::new, |a| a.id.clone()),
        main_roots,
        ascendancy_root: asc_info.map(|a| a.start_node_id),
        main_nodes,
        ascendancy_nodes,
        required_main_terminals: main_terminals.into_iter().collect(),
        required_ascendancy_terminals: asc_terminals.into_iter().collect(),
        pruned_redundant_count: total_pruned,
        main_point_cost,
        ascendancy_point_cost,
        preserved_jewel_sockets: Vec::new(),
        omitted_jewel_sockets: Vec::new(),
    };

    let applied_spec = backbone.apply_to_spec(spec, graph);
    let final_grants =
        EngineTreeGrants::infer_from_tree_with_strict(graph, &applied_spec, options.strict_ws_pool);
    let validation = validate_tree(graph, &applied_spec, milestone, &final_grants);

    if options.enforce_budget {
        let asc_cap = validation.budget.ascendancy_points_cap;
        if backbone.ascendancy_point_cost > asc_cap {
            return Err(SteinerError::BudgetExceeded {
                pool: "ascendancy",
                milestone: milestone.name.clone(),
                required: backbone.ascendancy_point_cost,
                cap: asc_cap,
            });
        }
        let main_cap = if options.strict_ws_pool {
            validation
                .budget
                .total_points_cap
                .min(validation.budget.strict_main_set0_cap)
        } else {
            validation.budget.total_points_cap
        };
        if backbone.main_point_cost > main_cap {
            return Err(SteinerError::BudgetExceeded {
                pool: "main-tree Set 0",
                milestone: milestone.name.clone(),
                required: backbone.main_point_cost,
                cap: main_cap,
            });
        }
    }

    // Verify all non-budget legality rules unconditionally (connectivity, unlock constraints, etc.).
    let non_budget_violations: Vec<String> = validation
        .violations
        .iter()
        .filter(|v| {
            options.enforce_budget
                || !matches!(
                    v.code,
                    super::legality::ViolationCode::PassivePointsOverspent
                        | super::legality::ViolationCode::StrictWsPoolOverspent
                        | super::legality::ViolationCode::AscendancyPointsOverspent
                )
        })
        .map(|v| format!("[Rule {} {}] {}", v.rule, v.code.as_str(), v.message))
        .collect();

    if !non_budget_violations.is_empty() {
        return Err(SteinerError::LegalityInvariantViolated {
            detail: non_budget_violations.join("; "),
        });
    }

    Ok(backbone)
}

/// Core Kou–Markowsky–Berman (1981) Steiner tree heuristic over an undirected unweighted graph
/// with exact iterative redundant-node pruning.
///
/// - `roots`: implied starting root node(s) (treated as a zero-cost super-terminal; excluded from
///   the returned allocated node set).
/// - `terminals`: required node IDs (excluding `roots`) that must be connected to `roots`.
/// - `traversable`: mask of allowed vertices (must contain `roots` and all reachable `terminals`).
///
/// Returns `(allocated_nodes_excluding_roots, pruned_redundant_count)`.
pub fn solve_kmb_steiner_subgraph(
    graph: &PassiveGraph,
    roots: &[u32],
    terminals: &[u32],
    traversable: &BTreeSet<u32>,
) -> Result<(BTreeSet<u32>, usize), SteinerError> {
    let root_set: BTreeSet<u32> = roots.iter().copied().collect();
    let term_vec: Vec<u32> = terminals
        .iter()
        .copied()
        .filter(|t| !root_set.contains(t))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    if term_vec.is_empty() {
        return Ok((BTreeSet::new(), 0));
    }

    for &t in &term_vec {
        if !traversable.contains(&t) {
            return Err(SteinerError::UnreachableTerminal { node_id: t });
        }
    }

    // Index 0 = super-terminal representing `roots`; indices 1..=k = sorted `term_vec`.
    let k = term_vec.len();
    let num_super = k + 1;

    // 1. Metric closure via deterministic BFS from each terminal (0..=k).
    let mut bfs_results: Vec<BfsTree> = Vec::with_capacity(num_super);
    bfs_results.push(bfs_shortest_paths(graph, roots, traversable));
    for &t in &term_vec {
        if !bfs_results[0].dist.contains_key(&t) {
            return Err(SteinerError::UnreachableTerminal { node_id: t });
        }
        bfs_results.push(bfs_shortest_paths(graph, &[t], traversable));
    }

    // 2. Build metric-closure edges (weight, i, j) for Kruskal's MST with deterministic tie-breaking.
    let mut closure_edges: Vec<(u32, usize, usize)> =
        Vec::with_capacity((num_super * (num_super - 1)) / 2);
    for (i, bfs_i) in bfs_results.iter().enumerate() {
        for j in (i + 1)..num_super {
            let target_node = term_vec[j - 1];
            if let Some(&d) = bfs_i.dist.get(&target_node) {
                closure_edges.push((d, i, j));
            }
        }
    }
    closure_edges.sort_unstable();

    let mut uf = UnionFind::new(num_super);
    let mut mst_edges: Vec<(usize, usize)> = Vec::with_capacity(k);
    for (_w, i, j) in closure_edges {
        if uf.union(i, j) {
            mst_edges.push((i, j));
            if mst_edges.len() == k {
                break;
            }
        }
    }
    if mst_edges.len() < k {
        // Fallback safety check: identify first unreachable terminal.
        for &t in &term_vec {
            if !bfs_results[0].dist.contains_key(&t) {
                return Err(SteinerError::UnreachableTerminal { node_id: t });
            }
        }
        return Err(SteinerError::UnreachableTerminal {
            node_id: term_vec[0],
        });
    }

    // 3. Expand MST edges into shortest paths in G -> induced vertex set V_S.
    let mut v_s: BTreeSet<u32> = BTreeSet::new();
    v_s.extend(root_set.iter().copied());
    v_s.extend(term_vec.iter().copied());

    for (i, j) in mst_edges {
        let target_node = term_vec[j - 1];
        reconstruct_path(&bfs_results[i], target_node, &mut v_s);
    }

    // 4. Induced subgraph G[V_S] + exact iterative redundant-node pruning.
    //    This strictly subsumes standard KMB non-terminal leaf pruning AND also removes
    //    cycle-redundant Steiner vertices that arise when metric-closure paths form shortcuts.
    let term_set: BTreeSet<u32> = term_vec.iter().copied().collect();
    let mut pruned_count = 0usize;

    loop {
        let depths = bfs_depths_within(graph, roots, &v_s, None);
        let mut non_terminals: Vec<(Reverse<u32>, Reverse<u32>, u32)> = v_s
            .iter()
            .copied()
            .filter(|nid| !root_set.contains(nid) && !term_set.contains(nid))
            .map(|nid| {
                let d = depths.get(&nid).copied().unwrap_or(u32::MAX);
                (Reverse(d), Reverse(nid), nid)
            })
            .collect();
        non_terminals.sort_unstable();

        let mut removed_any = false;
        for (_, _, cand) in non_terminals {
            let reachable = bfs_depths_within(graph, roots, &v_s, Some(cand));
            if term_set.iter().all(|t| reachable.contains_key(t)) {
                let prev_len = v_s.len();
                v_s = reachable.into_keys().collect();
                pruned_count += prev_len.saturating_sub(v_s.len());
                removed_any = true;
                break;
            }
        }

        if !removed_any {
            break;
        }
    }

    for r in &root_set {
        v_s.remove(r);
    }

    Ok((v_s, pruned_count))
}

fn classify_and_insert_terminal(
    graph: &PassiveGraph,
    nid: u32,
    class_start_id: u32,
    asc_info: Option<&AscendancyTreeInfo>,
    blocked_nodes: &BTreeSet<u32>,
    main_terminals: &mut BTreeSet<u32>,
    asc_terminals: &mut BTreeSet<u32>,
) -> Result<bool, SteinerError> {
    let Some(node) = graph.node(nid) else {
        return Err(SteinerError::UnknownRequiredNode { node_id: nid });
    };

    if nid == class_start_id || asc_info.is_some_and(|a| nid == a.start_node_id) {
        return Ok(false);
    }

    if node.is_blighted {
        return Err(SteinerError::IllegalRequiredNode {
            node_id: nid,
            name: node.name.clone(),
            reason: "item-granted (isBlighted) node cannot be allocated on the tree".to_string(),
        });
    }
    if node.is_unallocatable() {
        return Err(SteinerError::IllegalRequiredNode {
            node_id: nid,
            name: node.name.clone(),
            reason: "mastery or blank placeholder node is unallocatable".to_string(),
        });
    }
    if node.is_class_start() {
        return Err(SteinerError::IllegalRequiredNode {
            node_id: nid,
            name: node.name.clone(),
            reason: "foreign class start node cannot be allocated".to_string(),
        });
    }
    if blocked_nodes.contains(&nid) {
        return Err(SteinerError::BlockedRequiredNode {
            node_id: nid,
            name: node.name.clone(),
        });
    }

    if node.is_ascendancy_start {
        return Err(SteinerError::IllegalRequiredNode {
            node_id: nid,
            name: node.name.clone(),
            reason: "foreign ascendancy start node cannot be allocated".to_string(),
        });
    }

    if node.ascendancy_id.is_some() {
        if asc_info.is_none_or(|a| !graph.node_belongs_to_ascendancy(node, a)) {
            return Err(SteinerError::IllegalRequiredNode {
                node_id: nid,
                name: node.name.clone(),
                reason: format!(
                    "ascendancy node ({:?}) does not belong to active ascendancy",
                    node.ascendancy_id
                ),
            });
        }
        return Ok(asc_terminals.insert(nid));
    }

    Ok(main_terminals.insert(nid))
}

fn build_ascendancy_traversable_mask(
    graph: &PassiveGraph,
    asc: &AscendancyTreeInfo,
    spec: &BuildSpec,
    asc_terminals: &BTreeSet<u32>,
    blocked_nodes: &BTreeSet<u32>,
) -> BTreeSet<u32> {
    let mut allowed = BTreeSet::new();
    allowed.insert(asc.start_node_id);

    for (&nid, node) in graph.nodes() {
        if nid == asc.start_node_id {
            continue;
        }
        if !graph.node_belongs_to_ascendancy(node, asc) {
            continue;
        }
        if node.is_unallocatable() || node.is_blighted || blocked_nodes.contains(&nid) {
            continue;
        }
        // Never traverse through multiple-choice options that weren't explicitly requested.
        if node.is_multiple_choice_option && !asc_terminals.contains(&nid) {
            continue;
        }
        if let Some(VariantRequirement {
            parent_node_id,
            effect_id,
        }) = node.variant_requirement
            && (!asc_terminals.contains(&parent_node_id)
                || spec.tree.variants.get(&parent_node_id).copied() != Some(effect_id))
        {
            continue;
        }
        let reqs_ok = node
            .unlock_constraint_nodes
            .iter()
            .all(|req| *req == asc.start_node_id || asc_terminals.contains(req));
        if !reqs_ok {
            continue;
        }
        allowed.insert(nid);
    }

    allowed
}

#[allow(clippy::too_many_arguments)]
fn build_main_traversable_mask(
    graph: &PassiveGraph,
    main_roots: &[u32],
    asc_info: Option<&AscendancyTreeInfo>,
    spec: &BuildSpec,
    main_terminals: &BTreeSet<u32>,
    guaranteed_allocated: &BTreeSet<u32>,
    blocked_nodes: &BTreeSet<u32>,
    avoid_unrequested_keystones: bool,
) -> BTreeSet<u32> {
    let root_set: BTreeSet<u32> = main_roots.iter().copied().collect();
    let mut allowed = root_set.clone();

    for (&nid, node) in graph.nodes() {
        if root_set.contains(&nid) {
            continue;
        }
        if node.ascendancy_id.is_some()
            || node.is_unallocatable()
            || node.is_blighted
            || node.is_start_node()
            || blocked_nodes.contains(&nid)
        {
            continue;
        }
        if avoid_unrequested_keystones && node.is_keystone && !main_terminals.contains(&nid) {
            continue;
        }
        if let Some(ref req_asc) = node.unlock_constraint_ascendancy
            && asc_info.is_none_or(|a| a.id != *req_asc && a.base_ascendancy_id != *req_asc)
        {
            continue;
        }
        if let Some(VariantRequirement {
            parent_node_id,
            effect_id,
        }) = node.variant_requirement
            && (!guaranteed_allocated.contains(&parent_node_id)
                || spec.tree.variants.get(&parent_node_id).copied() != Some(effect_id))
        {
            continue;
        }
        if !node
            .unlock_constraint_nodes
            .iter()
            .all(|req| guaranteed_allocated.contains(req))
        {
            continue;
        }
        allowed.insert(nid);
    }

    allowed
}

struct BfsTree {
    dist: HashMap<u32, u32>,
    parent: HashMap<u32, u32>,
}

fn bfs_shortest_paths(
    graph: &PassiveGraph,
    sources: &[u32],
    traversable: &BTreeSet<u32>,
) -> BfsTree {
    let mut dist: HashMap<u32, u32> = HashMap::new();
    let mut parent: HashMap<u32, u32> = HashMap::new();
    let mut queue: VecDeque<u32> = VecDeque::new();

    let mut sorted_sources: Vec<u32> = sources.to_vec();
    sorted_sources.sort_unstable();
    sorted_sources.dedup();

    for s in sorted_sources {
        if traversable.contains(&s) && !dist.contains_key(&s) {
            dist.insert(s, 0);
            queue.push_back(s);
        }
    }

    while let Some(u) = queue.pop_front() {
        let du = dist[&u];
        // `graph.neighbors(u)` is sorted ascending, making BFS parent selection deterministic.
        for &v in graph.neighbors(u) {
            if traversable.contains(&v) && !dist.contains_key(&v) {
                dist.insert(v, du + 1);
                parent.insert(v, u);
                queue.push_back(v);
            }
        }
    }

    BfsTree { dist, parent }
}

fn reconstruct_path(tree: &BfsTree, mut curr: u32, out: &mut BTreeSet<u32>) {
    out.insert(curr);
    while let Some(&prev) = tree.parent.get(&curr) {
        out.insert(prev);
        curr = prev;
    }
}

fn bfs_depths_within(
    graph: &PassiveGraph,
    roots: &[u32],
    allowed: &BTreeSet<u32>,
    excluded: Option<u32>,
) -> HashMap<u32, u32> {
    let mut depths: HashMap<u32, u32> = HashMap::with_capacity(allowed.len());
    let mut queue: VecDeque<u32> = VecDeque::new();

    for &r in roots {
        if Some(r) != excluded && allowed.contains(&r) && !depths.contains_key(&r) {
            depths.insert(r, 0);
            queue.push_back(r);
        }
    }

    while let Some(u) = queue.pop_front() {
        let du = depths[&u];
        for &v in graph.neighbors(u) {
            if Some(v) != excluded && allowed.contains(&v) && !depths.contains_key(&v) {
                depths.insert(v, du + 1);
                queue.push_back(v);
            }
        }
    }

    depths
}

struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
            rank: vec![0; n],
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) -> bool {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return false;
        }
        if self.rank[ra] < self.rank[rb] {
            self.parent[ra] = rb;
        } else if self.rank[ra] > self.rank[rb] {
            self.parent[rb] = ra;
        } else {
            self.parent[rb] = ra;
            self.rank[ra] += 1;
        }
        true
    }
}

/// Deterministic default attribute bucket (0 = Str, 1 = Dex, 2 = Int) based on class base stats.
fn default_attr_bucket(graph: &PassiveGraph, class_name: &str) -> u8 {
    let Some(cls) = graph.class(class_name) else {
        return 0;
    };
    if cls.base_int >= cls.base_str && cls.base_int >= cls.base_dex {
        2
    } else if cls.base_dex >= cls.base_str {
        1
    } else {
        0
    }
}
