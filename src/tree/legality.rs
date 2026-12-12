use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, MilestoneContext};

use super::graph::{AscendancyTreeInfo, PassiveGraph, PassiveNode, VariantRequirement};

/// Machine-readable violation codes emitted by [`validate_tree`] for all 8 §6.4 legality rules
/// plus structural/identity pre-checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ViolationCode {
    // Structural / identity pre-checks (rule 0)
    UnknownClass,
    UnknownAscendancy,
    AscendancyClassMismatch,
    InvalidLevel,
    UnknownNode,
    DuplicateNode,
    ConflictingNodeWeaponSet,
    UnallocatableNode,
    ForeignStartNode,
    WrongAscendancyNode,
    InvalidJewelSocket,

    // Rule 1: Connectivity
    DisconnectedNode,
    WeaponSetPathViolation,

    // Rule 2: Global nodes
    GlobalNodeInWeaponSet,

    // Rule 3: Point budget
    PassivePointsOverspent,
    WeaponSetPointsOverspent,
    StrictWsPoolOverspent,

    // Rule 4: Weapon Set 3 legality
    WeaponSet3NotUnlocked,

    // Rule 5: Ascendancy points & ascendancy stat-text limits
    AscendancyPointsOverspent,
    WeaponMasteryLimitExceeded,

    // Rule 6: unlockConstraint gates & variant requirements
    UnlockConstraintUnmet,
    VariantRequirementUnmet,

    // Rule 7: Choices (attributes, variants, multiple-choice parents)
    UnassignedAttributeNode,
    ConflictingAttributeChoice,
    InvalidAttributeChoice,
    MissingVariantChoice,
    InvalidVariantChoice,
    MultipleChoiceLimitExceeded,
    MultipleChoiceMissingParent,

    // Rule 8: Item-granted (isBlighted) nodes
    ItemGrantedNodeInTree,
}

impl ViolationCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnknownClass => "UNKNOWN_CLASS",
            Self::UnknownAscendancy => "UNKNOWN_ASCENDANCY",
            Self::AscendancyClassMismatch => "ASCENDANCY_CLASS_MISMATCH",
            Self::InvalidLevel => "INVALID_LEVEL",
            Self::UnknownNode => "UNKNOWN_NODE",
            Self::DuplicateNode => "DUPLICATE_NODE",
            Self::ConflictingNodeWeaponSet => "CONFLICTING_NODE_WEAPON_SET",
            Self::UnallocatableNode => "UNALLOCATABLE_NODE",
            Self::ForeignStartNode => "FOREIGN_START_NODE",
            Self::WrongAscendancyNode => "WRONG_ASCENDANCY_NODE",
            Self::InvalidJewelSocket => "INVALID_JEWEL_SOCKET",
            Self::DisconnectedNode => "DISCONNECTED_NODE",
            Self::WeaponSetPathViolation => "WEAPON_SET_PATH_VIOLATION",
            Self::GlobalNodeInWeaponSet => "GLOBAL_NODE_IN_WEAPON_SET",
            Self::PassivePointsOverspent => "PASSIVE_POINTS_OVERSPENT",
            Self::WeaponSetPointsOverspent => "WEAPON_SET_POINTS_OVERSPENT",
            Self::StrictWsPoolOverspent => "STRICT_WS_POOL_OVERSPENT",
            Self::WeaponSet3NotUnlocked => "WEAPON_SET_3_NOT_UNLOCKED",
            Self::AscendancyPointsOverspent => "ASCENDANCY_POINTS_OVERSPENT",
            Self::WeaponMasteryLimitExceeded => "WEAPON_MASTERY_LIMIT_EXCEEDED",
            Self::UnlockConstraintUnmet => "UNLOCK_CONSTRAINT_UNMET",
            Self::VariantRequirementUnmet => "VARIANT_REQUIREMENT_UNMET",
            Self::UnassignedAttributeNode => "UNASSIGNED_ATTRIBUTE_NODE",
            Self::ConflictingAttributeChoice => "CONFLICTING_ATTRIBUTE_CHOICE",
            Self::InvalidAttributeChoice => "INVALID_ATTRIBUTE_CHOICE",
            Self::MissingVariantChoice => "MISSING_VARIANT_CHOICE",
            Self::InvalidVariantChoice => "INVALID_VARIANT_CHOICE",
            Self::MultipleChoiceLimitExceeded => "MULTIPLE_CHOICE_LIMIT_EXCEEDED",
            Self::MultipleChoiceMissingParent => "MULTIPLE_CHOICE_MISSING_PARENT",
            Self::ItemGrantedNodeInTree => "ITEM_GRANTED_NODE_IN_TREE",
        }
    }
}

/// A single structured tree legality violation with its §6.4 rule number, exact code,
/// affected node IDs, and human-readable explanation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeViolation {
    /// §6.4 rule number (`1..=8`), or `0` for structural/identity pre-checks.
    pub rule: u8,
    pub code: ViolationCode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub node_ids: Vec<u32>,
    pub message: String,
}

/// Tree-affecting grants supplied by the PoB2 engine (`mainOutput.ExtraPoints`,
/// `mainOutput.PassivePointsToWeaponSetPoints`, `AdditionalWeaponSet`, `AlternateClassStart`)
/// or inferred statically from connected allocated passives via [`EngineTreeGrants::infer_from_tree`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineTreeGrants {
    /// Engine `ExtraPoints` (`E` in §6.4 Rule 3), e.g. from `grantedPassivePoints` passives/variants.
    pub extra_points: u32,
    /// Engine `PassivePointsToWeaponSetPoints` (`C` in §6.4 Rule 3), e.g. 100 (Witchhunter), 6 (Manifold Master).
    pub passive_points_to_weapon_set_points: u32,
    /// Whether `AdditionalWeaponSet` is active (§6.4 Rule 4), e.g. Master at Arms Manifold Master (50042).
    pub additional_weapon_set: bool,
    /// Additional class starting node IDs unlocked via `AlternateClassStart`
    /// (e.g. Pathfinder `Path Seeker` variants or Split Personality jewels).
    #[serde(default)]
    pub alternate_class_start_nodes: BTreeSet<u32>,
    /// §6.4 Rule 3 toggle (default `true` until Q5 is answered):
    /// also enforces `m <= max(0, level - 1 + E - C)`.
    pub strict_ws_pool: bool,
}

impl Default for EngineTreeGrants {
    fn default() -> Self {
        Self {
            extra_points: 0,
            passive_points_to_weapon_set_points: 0,
            additional_weapon_set: false,
            alternate_class_start_nodes: BTreeSet::new(),
            strict_ws_pool: true,
        }
    }
}

impl EngineTreeGrants {
    /// Infer `E`, `C`, `AdditionalWeaponSet`, and `AlternateClassStart` statically from the
    /// spec's connected, valid passives & variant selections, with `strict_ws_pool = true`.
    pub fn infer_from_tree(graph: &PassiveGraph, spec: &BuildSpec) -> Self {
        Self::infer_from_tree_with_strict(graph, spec, true)
    }

    /// Infer tree grants statically from the spec's connected, valid passives & variant
    /// selections with explicit `strict_ws_pool` control.
    pub fn infer_from_tree_with_strict(
        graph: &PassiveGraph,
        spec: &BuildSpec,
        strict_ws_pool: bool,
    ) -> Self {
        let mut grants = Self {
            strict_ws_pool,
            ..Self::default()
        };

        let Some(class_info) = graph.class(&spec.character.class) else {
            return grants;
        };

        let asc_info = if spec.character.ascendancy.is_empty() {
            None
        } else {
            graph
                .ascendancy(&spec.character.ascendancy)
                .filter(|a| a.class_name == class_info.name)
        };

        // Collect Set 0 allocated node IDs that aren't conflicting with WS1..3.
        let ws_non_zero: BTreeSet<u32> = spec
            .tree
            .weapon_set_1
            .iter()
            .chain(spec.tree.weapon_set_2.iter())
            .chain(spec.tree.weapon_set_3.iter())
            .copied()
            .collect();
        let set0_nodes: BTreeSet<u32> = spec
            .tree
            .nodes
            .iter()
            .copied()
            .filter(|id| !ws_non_zero.contains(id))
            .collect();

        // 1. Inspect connected valid ascendancy nodes first (all 1.0 ExtraPoints,
        //    PassivePointsToWeaponSetPoints, AdditionalWeaponSet, and Path Seeker
        //    AlternateClassStart nodes live in ascendancy trees).
        let mut granted_node_ids: BTreeSet<u32> = BTreeSet::new();
        if let Some(asc) = asc_info {
            let asc_alloc: BTreeSet<u32> = set0_nodes
                .iter()
                .copied()
                .filter(|&id| {
                    graph.node(id).is_some_and(|n| {
                        !n.is_unallocatable()
                            && !n.is_blighted
                            && graph.node_belongs_to_ascendancy(n, asc)
                    })
                })
                .collect();
            let reachable_asc = bfs_reachable(graph, &[asc.start_node_id], |nid| {
                asc_alloc.contains(&nid)
            });
            for nid in reachable_asc {
                if nid == asc.start_node_id {
                    continue;
                }
                if let Some(node) =
                    graph.resolve_node(nid, Some(&class_info.name), Some(&asc.id))
                {
                    apply_node_grants(graph, spec, &node, &mut grants);
                    granted_node_ids.insert(nid);
                }
            }
        }

        // 2. Also inspect connected main-tree nodes (in case any main-tree node grants
        //    points or weapon-set conversions in future patches).
        let main_alloc: BTreeSet<u32> = set0_nodes
            .iter()
            .copied()
            .chain(ws_non_zero.iter().copied())
            .filter(|&id| {
                graph.node(id).is_some_and(|n| {
                    !n.is_unallocatable()
                        && !n.is_blighted
                        && n.ascendancy_id.is_none()
                        && !n.is_start_node()
                })
            })
            .collect();
        let mut roots = vec![class_info.start_node_id];
        roots.extend(grants.alternate_class_start_nodes.iter().copied());
        let reachable_main = bfs_reachable(graph, &roots, |nid| main_alloc.contains(&nid));
        for nid in reachable_main {
            if roots.contains(&nid) || granted_node_ids.contains(&nid) {
                continue;
            }
            if let Some(node) = graph.resolve_node(
                nid,
                Some(&class_info.name),
                asc_info.map(|a| a.id.as_str()),
            ) {
                apply_node_grants(graph, spec, &node, &mut grants);
            }
        }

        grants
    }

    /// Construct grants from explicit PoB2 engine outputs (for M3.2 guardrail integration).
    pub fn from_engine_outputs(
        extra_points: u32,
        passive_points_to_weapon_set_points: u32,
        additional_weapon_set: bool,
        strict_ws_pool: bool,
    ) -> Self {
        Self {
            extra_points,
            passive_points_to_weapon_set_points,
            additional_weapon_set,
            alternate_class_start_nodes: BTreeSet::new(),
            strict_ws_pool,
        }
    }
}

fn apply_node_grants(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    node: &PassiveNode,
    grants: &mut EngineTreeGrants,
) {
    grants.extra_points += node.granted_passive_points;
    grants.passive_points_to_weapon_set_points += node.weapon_passive_points_granted;
    if node.grants_additional_weapon_set {
        grants.additional_weapon_set = true;
    }
    for cls_name in &node.alternate_class_starts {
        if let Some(start_id) = graph.start_node_for_class_name(cls_name) {
            grants.alternate_class_start_nodes.insert(start_id);
        }
    }

    // Apply active variant effect grants (e.g. Pathfinder `Path Seeker` -> +4 passive points
    // and AlternateClassStart for Sorceress/Warrior).
    if node.is_multiple_choice_variant
        && let Some(&effect_id) = spec.tree.variants.get(&node.skill_id)
        && let Some(eff) = node.variant_effect(effect_id)
    {
        grants.extra_points += eff.granted_passive_points;
        for cls_name in &eff.alternate_class_starts {
            if let Some(start_id) = graph.start_node_for_class_name(cls_name) {
                grants.alternate_class_start_nodes.insert(start_id);
            }
        }
    }
}

/// Breakdown of passive and ascendancy point usage against milestone & engine caps (§6.4 Rules 3 & 5).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointBudgetSummary {
    pub level: u8,
    pub milestone: String,
    pub strict_ws_pool: bool,
    pub main_set0_used: u32,
    pub weapon_set_1_used: u32,
    pub weapon_set_2_used: u32,
    pub weapon_set_3_used: u32,
    pub max_weapon_set_used: u32,
    pub total_points_used: u32,
    pub total_points_cap: u32,
    pub quest_ws_points: u32,
    pub extra_points: u32,
    pub converted_ws_points: u32,
    pub weapon_set_cap: u32,
    pub strict_main_set0_cap: u32,
    pub ascendancy_points_used: u32,
    pub ascendancy_points_cap: u32,
    pub additional_weapon_set: bool,
    pub free_nodes_allocated: u32,
    pub multiple_choice_options_allocated: u32,
}

/// Structured output returned by [`validate_tree`] and `poe2lab check-tree`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeValidationReport {
    pub legal: bool,
    pub class: String,
    pub ascendancy: String,
    pub milestone: String,
    pub budget: PointBudgetSummary,
    pub violations: Vec<TreeViolation>,
}

impl TreeValidationReport {
    pub fn is_legal(&self) -> bool {
        self.legal
    }

    pub fn has_code(&self, code: ViolationCode) -> bool {
        self.violations.iter().any(|v| v.code == code)
    }

    pub fn violation_codes(&self) -> Vec<ViolationCode> {
        self.violations.iter().map(|v| v.code).collect()
    }
}

/// Validates a `BuildSpec`'s passive tree against all **8 legality rules** in `docs/SPEC.md` §6.4
/// (mirroring PoB2's `PassiveSpec.lua` and `Build.lua` rules, plus strict enforcement of rules
/// PoB2 only warns on or silently drops).
pub fn validate_tree(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    milestone: &MilestoneContext,
    engine_grants: &EngineTreeGrants,
) -> TreeValidationReport {
    let mut violations: Vec<TreeViolation> = Vec::new();

    let level_points = u32::from(spec.character.level).saturating_sub(1);
    let q = u32::from(milestone.quest_weapon_set_points);
    let e = engine_grants.extra_points;
    let c = engine_grants.passive_points_to_weapon_set_points;
    let total_cap = level_points + q + e;
    let ws_cap = q + c;
    let strict_main_cap = (level_points + e).saturating_sub(c);
    let asc_cap = u32::from(milestone.ascendancy_points.min(8));

    let mut budget = PointBudgetSummary {
        level: spec.character.level,
        milestone: milestone.name.clone(),
        strict_ws_pool: engine_grants.strict_ws_pool,
        total_points_cap: total_cap,
        quest_ws_points: q,
        extra_points: e,
        converted_ws_points: c,
        weapon_set_cap: ws_cap,
        strict_main_set0_cap: strict_main_cap,
        ascendancy_points_cap: asc_cap,
        additional_weapon_set: engine_grants.additional_weapon_set,
        ..Default::default()
    };

    // -----------------------------------------------------------------------
    // 0. Identity & level pre-checks
    // -----------------------------------------------------------------------
    if spec.character.level == 0 || spec.character.level > 100 {
        violations.push(TreeViolation {
            rule: 0,
            code: ViolationCode::InvalidLevel,
            node_ids: Vec::new(),
            message: format!(
                "character level {} is out of range (must be 1..=100)",
                spec.character.level
            ),
        });
    }

    let Some(class_info) = graph.class(&spec.character.class) else {
        violations.push(TreeViolation {
            rule: 0,
            code: ViolationCode::UnknownClass,
            node_ids: Vec::new(),
            message: format!(
                "class '{}' is unknown or unplayable in PoE 2 v1.0",
                spec.character.class
            ),
        });
        return TreeValidationReport {
            legal: false,
            class: spec.character.class.clone(),
            ascendancy: spec.character.ascendancy.clone(),
            milestone: milestone.name.clone(),
            budget,
            violations,
        };
    };

    let asc_info: Option<&AscendancyTreeInfo> = if spec.character.ascendancy.is_empty() {
        None
    } else {
        match graph.ascendancy(&spec.character.ascendancy) {
            None => {
                violations.push(TreeViolation {
                    rule: 0,
                    code: ViolationCode::UnknownAscendancy,
                    node_ids: Vec::new(),
                    message: format!(
                        "ascendancy '{}' is unknown or unnamed in PoE 2 v1.0",
                        spec.character.ascendancy
                    ),
                });
                None
            }
            Some(info) if info.class_name != class_info.name => {
                violations.push(TreeViolation {
                    rule: 0,
                    code: ViolationCode::AscendancyClassMismatch,
                    node_ids: Vec::new(),
                    message: format!(
                        "ascendancy '{}' ({}) belongs to class '{}', not '{}'",
                        info.id, info.name, info.class_name, class_info.name
                    ),
                });
                None
            }
            Some(info) => Some(info),
        }
    };

    // -----------------------------------------------------------------------
    // Collect & classify all requested nodes across Set 0 and Weapon Sets 1-3
    // -----------------------------------------------------------------------
    let mut alloc_mode: BTreeMap<u32, u8> = BTreeMap::new();
    let mut conflicting_nodes: BTreeMap<u32, BTreeSet<u8>> = BTreeMap::new();
    let mut duplicate_nodes: BTreeSet<(u32, u8)> = BTreeSet::new();

    for (mode, list) in [
        (0u8, &spec.tree.nodes),
        (1u8, &spec.tree.weapon_set_1),
        (2u8, &spec.tree.weapon_set_2),
        (3u8, &spec.tree.weapon_set_3),
    ] {
        let mut seen_in_list = BTreeSet::new();
        for &nid in list {
            if !seen_in_list.insert(nid) {
                duplicate_nodes.insert((nid, mode));
                continue;
            }
            if let Some(&prev_mode) = alloc_mode.get(&nid) {
                let entry = conflicting_nodes.entry(nid).or_default();
                entry.insert(prev_mode);
                entry.insert(mode);
            } else {
                alloc_mode.insert(nid, mode);
            }
        }
    }

    for (nid, mode) in duplicate_nodes {
        violations.push(TreeViolation {
            rule: 0,
            code: ViolationCode::DuplicateNode,
            node_ids: vec![nid],
            message: format!(
                "passive node {nid} appears multiple times in {}",
                weapon_set_label(mode)
            ),
        });
    }

    for (nid, modes) in conflicting_nodes {
        let mode_list: Vec<String> = modes.iter().map(|&m| weapon_set_label(m)).collect();
        violations.push(TreeViolation {
            rule: 0,
            code: ViolationCode::ConflictingNodeWeaponSet,
            node_ids: vec![nid],
            message: format!(
                "passive node {nid} is assigned to multiple sets: {}",
                mode_list.join(", ")
            ),
        });
    }

    // Separate valid, class-legal nodes from unknown / blighted / mastery / foreign nodes.
    let mut valid_alloc: BTreeMap<u32, u8> = BTreeMap::new();
    let mut blighted_in_tree: Vec<u32> = Vec::new();

    for (&nid, &mode) in &alloc_mode {
        let Some(node) = graph.node(nid) else {
            violations.push(TreeViolation {
                rule: 0,
                code: ViolationCode::UnknownNode,
                node_ids: vec![nid],
                message: format!("passive node {nid} does not exist in PoE 2 v1.0 tree"),
            });
            continue;
        };

        // Rule 8: Item-granted (`isBlighted`) nodes never appear in `tree.nodes` / weapon sets.
        if node.is_blighted {
            blighted_in_tree.push(nid);
            continue;
        }

        // Unallocatable mastery (`OnlyImage`) or blank placeholder notables.
        if node.is_unallocatable() {
            let kind_desc = if node.is_mastery {
                "mastery (OnlyImage)"
            } else {
                "unallocatable Warband placeholder"
            };
            violations.push(TreeViolation {
                rule: 0,
                code: ViolationCode::UnallocatableNode,
                node_ids: vec![nid],
                message: format!(
                    "node {nid} ('{}') is a {kind_desc} node and cannot be allocated",
                    node.name
                ),
            });
            continue;
        }

        // Foreign class start node.
        if node.is_class_start() && nid != class_info.start_node_id {
            violations.push(TreeViolation {
                rule: 0,
                code: ViolationCode::ForeignStartNode,
                node_ids: vec![nid],
                message: format!(
                    "node {nid} ('{}') is another class's starting node (expected {} start {})",
                    node.name, class_info.name, class_info.start_node_id
                ),
            });
            continue;
        }

        // Ascendancy start or ascendancy node belonging to no/wrong ascendancy.
        if node.is_ascendancy_start {
            if asc_info.is_none_or(|a| nid != a.start_node_id) {
                violations.push(TreeViolation {
                    rule: 0,
                    code: ViolationCode::ForeignStartNode,
                    node_ids: vec![nid],
                    message: format!(
                        "node {nid} ('{}') is an ascendancy start node that does not match active ascendancy '{}'",
                        node.name, spec.character.ascendancy
                    ),
                });
                continue;
            }
        } else if node.ascendancy_id.is_some()
            && asc_info.is_none_or(|a| !graph.node_belongs_to_ascendancy(node, a))
        {
            violations.push(TreeViolation {
                rule: 0,
                code: ViolationCode::WrongAscendancyNode,
                node_ids: vec![nid],
                message: format!(
                    "ascendancy node {nid} ('{}', ascendancy={:?}) does not belong to active ascendancy '{}'",
                    node.name, node.ascendancy_id, spec.character.ascendancy
                ),
            });
            continue;
        }

        valid_alloc.insert(nid, mode);
    }

    // Emit Rule 8 violations cleanly.
    if !blighted_in_tree.is_empty() {
        for nid in blighted_in_tree {
            let name = graph.node(nid).map_or("?", |n| n.name.as_str());
            violations.push(TreeViolation {
                rule: 8,
                code: ViolationCode::ItemGrantedNodeInTree,
                node_ids: vec![nid],
                message: format!(
                    "item-granted (isBlighted) node {nid} ('{name}') must not appear in passive tree allocations"
                ),
            });
        }
    }

    // -----------------------------------------------------------------------
    // Rule 2: Global nodes (keystones, jewel sockets, ascendancy nodes always Set 0)
    // -----------------------------------------------------------------------
    for (&nid, &mode) in &valid_alloc {
        if mode > 0 {
            let node = graph.node(nid).expect("validated node exists");
            if node.is_global_only() {
                let kind = if node.is_keystone {
                    "keystone"
                } else if node.is_jewel_socket {
                    "jewel socket"
                } else if node.ascendancy_id.is_some() {
                    "ascendancy node"
                } else {
                    "start node"
                };
                violations.push(TreeViolation {
                    rule: 2,
                    code: ViolationCode::GlobalNodeInWeaponSet,
                    node_ids: vec![nid],
                    message: format!(
                        "{kind} {nid} ('{}') must be allocated in Weapon Set 0, not Weapon Set {mode}",
                        node.name
                    ),
                });
            }
        }
    }

    // -----------------------------------------------------------------------
    // Rule 4: Weapon Set 3 legality (requires AdditionalWeaponSet)
    // -----------------------------------------------------------------------
    let ws3_nodes: Vec<u32> = spec
        .tree
        .weapon_set_3
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if !engine_grants.additional_weapon_set {
        if !ws3_nodes.is_empty() {
            violations.push(TreeViolation {
                rule: 4,
                code: ViolationCode::WeaponSet3NotUnlocked,
                node_ids: ws3_nodes,
                message: "Weapon Set 3 passives require 'Gain an additional Weapon Set' (AdditionalWeaponSet, e.g. Master at Arms Manifold Master 50042)".to_string(),
            });
        } else if spec.character.weapon_set == 3 {
            violations.push(TreeViolation {
                rule: 4,
                code: ViolationCode::WeaponSet3NotUnlocked,
                node_ids: Vec::new(),
                message: "character.weapon_set is 3 without 'Gain an additional Weapon Set' (AdditionalWeaponSet)".to_string(),
            });
        }
    }

    // -----------------------------------------------------------------------
    // Rule 1: Connectivity (Set 0 through Set 0; Set i through Set 0 ∪ Set i;
    //         ascendancy nodes from ascendancy start)
    // -----------------------------------------------------------------------
    {
        let mut main_roots: Vec<u32> = vec![class_info.start_node_id];
        for &alt_start in &engine_grants.alternate_class_start_nodes {
            if graph.node(alt_start).is_some_and(PassiveNode::is_class_start)
                && !main_roots.contains(&alt_start)
            {
                main_roots.push(alt_start);
            }
        }

        let is_alloc_main = |nid: u32| -> bool {
            valid_alloc.contains_key(&nid)
                && graph
                    .node(nid)
                    .is_some_and(|n| n.ascendancy_id.is_none() && !n.is_start_node())
        };

        let reachable_any_main = bfs_reachable(graph, &main_roots, is_alloc_main);
        let reachable_set0 = bfs_reachable(graph, &main_roots, |nid| {
            is_alloc_main(nid) && valid_alloc.get(&nid) == Some(&0)
        });

        let reachable_ws1 = bfs_reachable(graph, &main_roots, |nid| {
            is_alloc_main(nid)
                && (reachable_set0.contains(&nid) || valid_alloc.get(&nid) == Some(&1))
        });
        let reachable_ws2 = bfs_reachable(graph, &main_roots, |nid| {
            is_alloc_main(nid)
                && (reachable_set0.contains(&nid) || valid_alloc.get(&nid) == Some(&2))
        });
        let reachable_ws3 = bfs_reachable(graph, &main_roots, |nid| {
            is_alloc_main(nid)
                && (reachable_set0.contains(&nid) || valid_alloc.get(&nid) == Some(&3))
        });

        let mut disconnected_main = Vec::new();
        let mut ws_path_bad: BTreeMap<u8, Vec<u32>> = BTreeMap::new();

        for (&nid, &mode) in &valid_alloc {
            let node = graph.node(nid).expect("validated node");
            if node.ascendancy_id.is_some() || node.is_start_node() {
                continue;
            }
            let reachable_for_mode = match mode {
                0 => reachable_set0.contains(&nid),
                1 => reachable_ws1.contains(&nid),
                2 => reachable_ws2.contains(&nid),
                3 => reachable_ws3.contains(&nid),
                _ => false,
            };
            if !reachable_for_mode {
                if reachable_any_main.contains(&nid) {
                    ws_path_bad.entry(mode).or_default().push(nid);
                } else {
                    disconnected_main.push(nid);
                }
            }
        }

        if !disconnected_main.is_empty() {
            violations.push(TreeViolation {
                rule: 1,
                code: ViolationCode::DisconnectedNode,
                node_ids: disconnected_main.clone(),
                message: format!(
                    "{} main-tree passive(s) are disconnected from {} start ({}): {:?}",
                    disconnected_main.len(),
                    class_info.name,
                    class_info.start_node_id,
                    disconnected_main
                ),
            });
        }

        for (mode, bad_ids) in ws_path_bad {
            let detail = if mode == 0 {
                format!(
                    "{} Weapon Set 0 passive(s) cannot reach class start through Set 0 nodes alone (path depends on weapon-set nodes): {:?}",
                    bad_ids.len(),
                    bad_ids
                )
            } else {
                format!(
                    "{} Weapon Set {mode} passive(s) cannot reach class start through Set 0 ∪ Set {mode} nodes (CanPathThroughAllocMode violation): {:?}",
                    bad_ids.len(),
                    bad_ids
                )
            };
            violations.push(TreeViolation {
                rule: 1,
                code: ViolationCode::WeaponSetPathViolation,
                node_ids: bad_ids,
                message: detail,
            });
        }

        // Ascendancy subgraph connectivity from ascendancy start.
        if let Some(asc) = asc_info {
            let reachable_asc = bfs_reachable(graph, &[asc.start_node_id], |nid| {
                valid_alloc.contains_key(&nid)
                    && graph.node(nid).is_some_and(|n| {
                        !n.is_ascendancy_start && graph.node_belongs_to_ascendancy(n, asc)
                    })
            });
            let mut disconnected_asc = Vec::new();
            for &nid in valid_alloc.keys() {
                let node = graph.node(nid).expect("validated node");
                if !node.is_ascendancy_start
                    && graph.node_belongs_to_ascendancy(node, asc)
                    && !reachable_asc.contains(&nid)
                {
                    disconnected_asc.push(nid);
                }
            }
            if !disconnected_asc.is_empty() {
                violations.push(TreeViolation {
                    rule: 1,
                    code: ViolationCode::DisconnectedNode,
                    node_ids: disconnected_asc.clone(),
                    message: format!(
                        "{} ascendancy passive(s) are disconnected from {} ({}) start ({}): {:?}",
                        disconnected_asc.len(),
                        asc.name,
                        asc.id,
                        asc.start_node_id,
                        disconnected_asc
                    ),
                });
            }
        }
    }

    // -----------------------------------------------------------------------
    // Rules 3 & 5: Passive point budget & Ascendancy point budget
    // -----------------------------------------------------------------------
    let mut main_set0_used = 0u32;
    let mut ws1_used = 0u32;
    let mut ws2_used = 0u32;
    let mut ws3_used = 0u32;
    let mut asc_used = 0u32;
    let mut free_allocated = 0u32;
    let mut mc_opts_allocated = 0u32;
    let mut duelist_weapon_masteries: Vec<u32> = Vec::new();

    for (&nid, &mode) in &valid_alloc {
        let node = graph.node(nid).expect("validated node");
        if node.is_start_node() {
            continue;
        }
        if node.is_free {
            free_allocated += 1;
            if node.ascendancy_id.as_deref() == Some("Duelist1")
                && node.name.starts_with("Weapon Mastery:")
            {
                duelist_weapon_masteries.push(nid);
            }
            continue;
        }
        if node.ascendancy_id.is_some() {
            if node.is_multiple_choice_option {
                mc_opts_allocated += 1;
            } else {
                asc_used += 1;
            }
        } else {
            match mode {
                0 => main_set0_used += 1,
                1 => ws1_used += 1,
                2 => ws2_used += 1,
                3 => ws3_used += 1,
                _ => {}
            }
        }
    }

    let max_ws_used = ws1_used.max(ws2_used).max(ws3_used);
    let total_used = main_set0_used + max_ws_used;

    budget.main_set0_used = main_set0_used;
    budget.weapon_set_1_used = ws1_used;
    budget.weapon_set_2_used = ws2_used;
    budget.weapon_set_3_used = ws3_used;
    budget.max_weapon_set_used = max_ws_used;
    budget.total_points_used = total_used;
    budget.ascendancy_points_used = asc_used;
    budget.free_nodes_allocated = free_allocated;
    budget.multiple_choice_options_allocated = mc_opts_allocated;

    // Rule 3a: m + max(w_i) <= (level - 1) + Q + E
    if total_used > total_cap {
        violations.push(TreeViolation {
            rule: 3,
            code: ViolationCode::PassivePointsOverspent,
            node_ids: Vec::new(),
            message: format!(
                "allocated {total_used} passive points (m={main_set0_used} + max_ws={max_ws_used}), exceeding budget {total_cap} ((level {}-1) + Q={q} + E={e})",
                spec.character.level
            ),
        });
    }

    // Rule 3b: each w_i <= Q + C
    for (set_num, used, raw_nodes) in [
        (1u8, ws1_used, &spec.tree.weapon_set_1),
        (2u8, ws2_used, &spec.tree.weapon_set_2),
        (3u8, ws3_used, &spec.tree.weapon_set_3),
    ] {
        if used > ws_cap {
            let mut ids: Vec<u32> = raw_nodes.clone();
            ids.sort_unstable();
            ids.dedup();
            violations.push(TreeViolation {
                rule: 3,
                code: ViolationCode::WeaponSetPointsOverspent,
                node_ids: ids,
                message: format!(
                    "Weapon Set {set_num} allocates {used} passives, exceeding cap {ws_cap} (Q={q} + C={c})"
                ),
            });
        }
    }

    // Rule 3c: strict_ws_pool -> m <= max(0, level - 1 + E - C)
    if engine_grants.strict_ws_pool && main_set0_used > strict_main_cap {
        violations.push(TreeViolation {
            rule: 3,
            code: ViolationCode::StrictWsPoolOverspent,
            node_ids: Vec::new(),
            message: format!(
                "strict_ws_pool: allocated {main_set0_used} Weapon Set 0 main-tree passives, exceeding cap {strict_main_cap} (max(0, level {}-1 + E={e} - C={c}))",
                spec.character.level
            ),
        });
    }

    // Rule 5a: Ascendancy points <= min(milestone.ascendancy_points, 8)
    if asc_used > asc_cap {
        violations.push(TreeViolation {
            rule: 5,
            code: ViolationCode::AscendancyPointsOverspent,
            node_ids: Vec::new(),
            message: format!(
                "allocated {asc_used} ascendancy points, exceeding milestone '{}' allowance {asc_cap} (max 8)",
                milestone.name
            ),
        });
    }

    // Rule 5b (§6.4 stat-text count limit for Master at Arms):
    // Manifold Master (50042): "Select 1 free Weapon Mastery for each Weapon Set" -> at most 3
    // with AdditionalWeaponSet (or 2 otherwise).
    let max_weapon_masteries = if engine_grants.additional_weapon_set {
        3usize
    } else {
        2usize
    };
    if duelist_weapon_masteries.len() > max_weapon_masteries {
        violations.push(TreeViolation {
            rule: 5,
            code: ViolationCode::WeaponMasteryLimitExceeded,
            node_ids: duelist_weapon_masteries.clone(),
            message: format!(
                "allocated {} free Master at Arms Weapon Mastery nodes, exceeding limit of {max_weapon_masteries} (1 per Weapon Set)",
                duelist_weapon_masteries.len()
            ),
        });
    }

    // -----------------------------------------------------------------------
    // Rule 6: unlockConstraint gates & variant requirements
    // -----------------------------------------------------------------------
    for &nid in valid_alloc.keys() {
        let node = graph.node(nid).expect("validated node");

        if !node.unlock_constraint_nodes.is_empty() || node.unlock_constraint_ascendancy.is_some() {
            let missing_reqs: Vec<u32> = node
                .unlock_constraint_nodes
                .iter()
                .copied()
                .filter(|&req_id| {
                    !valid_alloc.contains_key(&req_id)
                        && req_id != class_info.start_node_id
                        && asc_info.is_none_or(|a| req_id != a.start_node_id)
                })
                .collect();
            let asc_unmet = node.unlock_constraint_ascendancy.as_deref().is_some_and(|req_asc| {
                asc_info.is_none_or(|a| a.id != req_asc && a.base_ascendancy_id != req_asc)
            });

            if !missing_reqs.is_empty() || asc_unmet {
                let mut detail_parts = Vec::new();
                if !missing_reqs.is_empty() {
                    let req_desc: Vec<String> = missing_reqs
                        .iter()
                        .map(|&rid| match graph.node(rid) {
                            Some(rn) => format!("{rid} ('{}')", rn.name),
                            None => rid.to_string(),
                        })
                        .collect();
                    detail_parts.push(format!("missing required node(s) {}", req_desc.join(", ")));
                }
                if asc_unmet && let Some(ref req_asc) = node.unlock_constraint_ascendancy {
                    detail_parts.push(format!("requires ascendancy '{req_asc}'"));
                }
                violations.push(TreeViolation {
                    rule: 6,
                    code: ViolationCode::UnlockConstraintUnmet,
                    node_ids: vec![nid],
                    message: format!(
                        "unlockConstraint unmet for node {nid} ('{}'): {}",
                        node.name,
                        detail_parts.join("; ")
                    ),
                });
            }
        }

        if let Some(VariantRequirement {
            parent_node_id,
            effect_id,
        }) = node.variant_requirement
        {
            let parent_alloc = valid_alloc.contains_key(&parent_node_id);
            let chosen_eff = spec.tree.variants.get(&parent_node_id).copied();
            if !parent_alloc || chosen_eff != Some(effect_id) {
                let eff_name = graph
                    .skill_override(effect_id)
                    .map_or("?", |o| o.name.as_str());
                violations.push(TreeViolation {
                    rule: 6,
                    code: ViolationCode::VariantRequirementUnmet,
                    node_ids: vec![nid, parent_node_id],
                    message: format!(
                        "node {nid} ('{}') requires parent variant node {parent_node_id} allocated with effect {effect_id} ('{eff_name}') (parent_allocated={parent_alloc}, selected={chosen_eff:?})",
                        node.name
                    ),
                });
            }
        }
    }

    // -----------------------------------------------------------------------
    // Rule 7: Choices (generic attributes, variant nodes, multiple-choice parents)
    // -----------------------------------------------------------------------
    // 7a. Generic attributes
    let mut attr_choices: BTreeMap<u32, &'static str> = BTreeMap::new();
    let mut conflicting_attrs: BTreeMap<u32, Vec<&'static str>> = BTreeMap::new();
    for (attr_name, list) in [
        ("Strength", &spec.tree.attributes.str),
        ("Dexterity", &spec.tree.attributes.dex),
        ("Intelligence", &spec.tree.attributes.int),
    ] {
        let mut seen_here = BTreeSet::new();
        for &nid in list {
            if !seen_here.insert(nid) {
                conflicting_attrs.entry(nid).or_default().push(attr_name);
                continue;
            }
            if let Some(prev) = attr_choices.get(&nid) {
                let entry = conflicting_attrs.entry(nid).or_default();
                if !entry.contains(prev) {
                    entry.push(prev);
                }
                entry.push(attr_name);
            } else {
                attr_choices.insert(nid, attr_name);
            }
        }
    }

    for (nid, attrs) in conflicting_attrs {
        violations.push(TreeViolation {
            rule: 7,
            code: ViolationCode::ConflictingAttributeChoice,
            node_ids: vec![nid],
            message: format!(
                "generic attribute node {nid} has multiple/duplicate attribute assignments: {}",
                attrs.join(", ")
            ),
        });
    }

    for (&nid, &attr_name) in &attr_choices {
        match graph.node(nid) {
            None => {
                violations.push(TreeViolation {
                    rule: 7,
                    code: ViolationCode::InvalidAttributeChoice,
                    node_ids: vec![nid],
                    message: format!(
                        "attribute override ({attr_name}) references unknown node {nid}"
                    ),
                });
            }
            Some(node) if !node.is_generic_attribute => {
                violations.push(TreeViolation {
                    rule: 7,
                    code: ViolationCode::InvalidAttributeChoice,
                    node_ids: vec![nid],
                    message: format!(
                        "attribute override ({attr_name}) targets node {nid} ('{}') which is not a generic attribute node",
                        node.name
                    ),
                });
            }
            Some(node) if !valid_alloc.contains_key(&nid) => {
                violations.push(TreeViolation {
                    rule: 7,
                    code: ViolationCode::InvalidAttributeChoice,
                    node_ids: vec![nid],
                    message: format!(
                        "attribute override ({attr_name}) targets unallocated attribute node {nid} ('{}')",
                        node.name
                    ),
                });
            }
            Some(_) => {}
        }
    }

    for &nid in valid_alloc.keys() {
        let node = graph.node(nid).expect("validated node");
        if node.is_generic_attribute && !attr_choices.contains_key(&nid) {
            violations.push(TreeViolation {
                rule: 7,
                code: ViolationCode::UnassignedAttributeNode,
                node_ids: vec![nid],
                message: format!(
                    "allocated generic attribute node {nid} ('{}') has no Strength/Dexterity/Intelligence choice assigned",
                    node.name
                ),
            });
        }
    }

    // 7b. Variant nodes (`isMultipleChoiceVariant`)
    for &nid in valid_alloc.keys() {
        let node = graph.node(nid).expect("validated node");
        if node.is_multiple_choice_variant {
            match spec.tree.variants.get(&nid) {
                None => {
                    let valid_ids: Vec<u32> =
                        node.variant_effects.iter().map(|e| e.effect_id).collect();
                    violations.push(TreeViolation {
                        rule: 7,
                        code: ViolationCode::MissingVariantChoice,
                        node_ids: vec![nid],
                        message: format!(
                            "allocated variant node {nid} ('{}') has no effect selected in tree.variants (valid effect IDs: {:?})",
                            node.name, valid_ids
                        ),
                    });
                }
                Some(&eff_id) if node.variant_effect(eff_id).is_none() => {
                    let valid_ids: Vec<u32> =
                        node.variant_effects.iter().map(|e| e.effect_id).collect();
                    violations.push(TreeViolation {
                        rule: 7,
                        code: ViolationCode::InvalidVariantChoice,
                        node_ids: vec![nid],
                        message: format!(
                            "variant node {nid} ('{}') has invalid effect ID {eff_id} (valid effect IDs: {:?})",
                            node.name, valid_ids
                        ),
                    });
                }
                Some(_) => {}
            }
        }
    }

    for (&nid, &eff_id) in &spec.tree.variants {
        match graph.node(nid) {
            None => {
                violations.push(TreeViolation {
                    rule: 7,
                    code: ViolationCode::InvalidVariantChoice,
                    node_ids: vec![nid],
                    message: format!(
                        "variant override (effect {eff_id}) references unknown node {nid}"
                    ),
                });
            }
            Some(node) if !node.is_multiple_choice_variant => {
                violations.push(TreeViolation {
                    rule: 7,
                    code: ViolationCode::InvalidVariantChoice,
                    node_ids: vec![nid],
                    message: format!(
                        "variant override (effect {eff_id}) targets node {nid} ('{}') which is not a variant node",
                        node.name
                    ),
                });
            }
            Some(node) if !valid_alloc.contains_key(&nid) => {
                violations.push(TreeViolation {
                    rule: 7,
                    code: ViolationCode::InvalidVariantChoice,
                    node_ids: vec![nid],
                    message: format!(
                        "variant override (effect {eff_id}) targets unallocated variant node {nid} ('{}')",
                        node.name
                    ),
                });
            }
            Some(_) => {}
        }
    }

    // 7c. Multiple-choice parents & options (`isMultipleChoice` / `isMultipleChoiceOption`)
    for &nid in valid_alloc.keys() {
        let node = graph.node(nid).expect("validated node");
        if node.is_multiple_choice {
            let alloc_opts: Vec<u32> = graph
                .multiple_choice_options(nid)
                .iter()
                .copied()
                .filter(|opt_id| valid_alloc.contains_key(opt_id))
                .collect();
            if alloc_opts.len() > 1 {
                let mut ids = vec![nid];
                ids.extend(&alloc_opts);
                violations.push(TreeViolation {
                    rule: 7,
                    code: ViolationCode::MultipleChoiceLimitExceeded,
                    node_ids: ids,
                    message: format!(
                        "multiple-choice parent {nid} ('{}') allows at most 1 option allocated, found {}: {:?}",
                        node.name,
                        alloc_opts.len(),
                        alloc_opts
                    ),
                });
            }
        }
        if node.is_multiple_choice_option
            && let Some(parent_id) = node.multiple_choice_parent
            && !valid_alloc.contains_key(&parent_id)
        {
            violations.push(TreeViolation {
                rule: 7,
                code: ViolationCode::MultipleChoiceMissingParent,
                node_ids: vec![nid, parent_id],
                message: format!(
                    "multiple-choice option {nid} ('{}') requires parent node {parent_id} to be allocated",
                    node.name
                ),
            });
        }
    }

    // -----------------------------------------------------------------------
    // Jewel socket sanity check
    // -----------------------------------------------------------------------
    for (&socket_id, item_key) in &spec.tree.jewels {
        match graph.node(socket_id) {
            None => {
                violations.push(TreeViolation {
                    rule: 0,
                    code: ViolationCode::InvalidJewelSocket,
                    node_ids: vec![socket_id],
                    message: format!(
                        "jewel '{item_key}' references unknown passive socket node {socket_id}"
                    ),
                });
            }
            Some(node) if !node.is_jewel_socket => {
                violations.push(TreeViolation {
                    rule: 0,
                    code: ViolationCode::InvalidJewelSocket,
                    node_ids: vec![socket_id],
                    message: format!(
                        "jewel '{item_key}' references node {socket_id} ('{}') which is not a jewel socket",
                        node.name
                    ),
                });
            }
            Some(node) if !node.is_blighted && !valid_alloc.contains_key(&socket_id) => {
                violations.push(TreeViolation {
                    rule: 0,
                    code: ViolationCode::InvalidJewelSocket,
                    node_ids: vec![socket_id],
                    message: format!(
                        "jewel '{item_key}' is socketed in unallocated jewel socket {socket_id} ('{}')",
                        node.name
                    ),
                });
            }
            Some(_) => {}
        }
    }

    TreeValidationReport {
        legal: violations.is_empty(),
        class: class_info.name.clone(),
        ascendancy: asc_info
            .map(|a| a.id.clone())
            .unwrap_or_else(|| spec.character.ascendancy.clone()),
        milestone: milestone.name.clone(),
        budget,
        violations,
    }
}

fn bfs_reachable<F>(graph: &PassiveGraph, roots: &[u32], can_visit: F) -> BTreeSet<u32>
where
    F: Fn(u32) -> bool,
{
    let mut visited: BTreeSet<u32> = BTreeSet::new();
    let mut queue: VecDeque<u32> = VecDeque::new();

    for &root in roots {
        if visited.insert(root) {
            queue.push_back(root);
        }
    }

    while let Some(curr) = queue.pop_front() {
        for &nbr in graph.neighbors(curr) {
            if !visited.contains(&nbr) && can_visit(nbr) {
                visited.insert(nbr);
                queue.push_back(nbr);
            }
        }
    }

    visited
}

fn weapon_set_label(mode: u8) -> String {
    match mode {
        0 => "Weapon Set 0 (tree.nodes)".to_string(),
        n => format!("Weapon Set {n}"),
    }
}
