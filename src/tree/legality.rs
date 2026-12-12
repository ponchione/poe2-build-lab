use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, ItemSpec, MilestoneContext};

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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    /// §6.4 Rule 3 opt-in toggle (default `false`, matching PoB2 `Build.lua:1060-1078`):
    /// when `true`, also enforces `m <= level - 1 + E` (never subtracting converted `C`).
    pub strict_ws_pool: bool,
}

impl EngineTreeGrants {
    /// Infer `E`, `C`, `AdditionalWeaponSet`, and `AlternateClassStart` statically from the
    /// spec's connected, constraint-valid passives, variant selections, and socketed
    /// `Split Personality` jewels, with `strict_ws_pool = false`.
    pub fn infer_from_tree(graph: &PassiveGraph, spec: &BuildSpec) -> Self {
        Self::infer_from_tree_with_strict(graph, spec, false)
    }

    /// Infer tree grants statically from the spec's connected, constraint-valid passives,
    /// variant selections, and socketed `Split Personality` jewels with explicit
    /// `strict_ws_pool` control.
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

        // Collect uniquely-assigned node allocations, excluding nodes that conflict across
        // weapon sets or violate Rule 2 (global nodes in WS1..3) so illegal nodes cannot grant.
        let mut alloc_mode: BTreeMap<u32, u8> = BTreeMap::new();
        let mut conflicted: BTreeSet<u32> = BTreeSet::new();
        for (mode, list) in [
            (0u8, &spec.tree.nodes),
            (1u8, &spec.tree.weapon_set_1),
            (2u8, &spec.tree.weapon_set_2),
            (3u8, &spec.tree.weapon_set_3),
        ] {
            for &nid in list {
                if let Some(&prev) = alloc_mode.get(&nid) {
                    if prev != mode {
                        conflicted.insert(nid);
                    }
                } else {
                    alloc_mode.insert(nid, mode);
                }
            }
        }
        for nid in conflicted {
            alloc_mode.remove(&nid);
        }

        let valid_alloc: BTreeMap<u32, u8> = alloc_mode
            .into_iter()
            .filter(|&(nid, mode)| {
                let Some(node) = graph.node(nid) else {
                    return false;
                };
                if node.is_unallocatable() || node.is_blighted {
                    return false;
                }
                if node.is_class_start() && nid != class_info.start_node_id {
                    return false;
                }
                if node.is_ascendancy_start {
                    if asc_info.is_none_or(|a| nid != a.start_node_id) {
                        return false;
                    }
                } else if node.ascendancy_id.is_some()
                    && asc_info.is_none_or(|a| !graph.node_belongs_to_ascendancy(node, a))
                {
                    return false;
                }
                !(mode > 0 && node.is_global_only())
            })
            .collect();

        let items_by_key: HashMap<&str, &ItemSpec> = spec
            .items
            .iter()
            .map(|it| (it.key.as_str(), it))
            .collect();

        // 1. Fixed-point reachability over Set-0 ascendancy nodes, enforcing unlockConstraint,
        //    variantRequirement, and multipleChoiceParent (L2).
        let mut reachable_asc: BTreeSet<u32> = BTreeSet::new();
        let mut granted_node_ids: BTreeSet<u32> = BTreeSet::new();
        let mut entwined_keystone_radii: Vec<usize> = Vec::new();
        if let Some(asc) = asc_info {
            reachable_asc = compute_reachable_asc_strict(graph, spec, asc, &valid_alloc);
            for &nid in &reachable_asc {
                if nid == asc.start_node_id {
                    continue;
                }
                if let Some(node) =
                    graph.resolve_node(nid, Some(&class_info.name), Some(&asc.id))
                {
                    apply_node_grants(graph, spec, &node, &mut grants);
                    if let Some(ri) = node.allocate_from_keystone_radius_index
                        && !entwined_keystone_radii.contains(&ri)
                    {
                        entwined_keystone_radii.push(ri);
                    }
                    granted_node_ids.insert(nid);
                }
            }
        }

        // 2. Fixed-point reachability over main-tree Set 0 nodes, respecting WS0-only paths,
        //    unlockConstraint, Split Personality alternate class starts, and PoB2 radius
        //    allocators (Entwined Realities, From Nothing, Controlled Metamorphosis).
        let mut main_roots: Vec<u32> = vec![class_info.start_node_id];
        for &alt_start in &grants.alternate_class_start_nodes {
            if graph.node(alt_start).is_some_and(PassiveNode::is_class_start)
                && !main_roots.contains(&alt_start)
            {
                main_roots.push(alt_start);
            }
        }

        let asc_id_opt = asc_info.map(|a| a.id.as_str());
        let mut reachable_set0: BTreeSet<u32> = BTreeSet::new();
        let mut radius_allocatable: BTreeSet<u32> = BTreeSet::new();

        for _ in 0..8 {
            let prev_roots_len = main_roots.len();
            let prev_set0_len = reachable_set0.len();
            let prev_rad_len = radius_allocatable.len();

            // Fixed-point Set-0 BFS respecting unlockConstraint & variantRequirement.
            let mut set0_next = reachable_set0.clone();
            for _ in 0..8 {
                let bfs_set0 = bfs_reachable(graph, &main_roots, |nid| {
                    valid_alloc.get(&nid) == Some(&0)
                        && graph.node(nid).is_some_and(|n| {
                            n.ascendancy_id.is_none()
                                && !n.is_start_node()
                                && node_constraints_met_in_sets(
                                    n,
                                    spec,
                                    class_info.start_node_id,
                                    asc_info,
                                    &reachable_asc,
                                    &set0_next,
                                    None,
                                )
                        })
                });
                let mut combined = bfs_set0;
                for &nid in &radius_allocatable {
                    if valid_alloc.get(&nid) == Some(&0)
                        && graph.node(nid).is_some_and(|n| {
                            n.ascendancy_id.is_none()
                                && !n.is_start_node()
                                && node_constraints_met_in_sets(
                                    n,
                                    spec,
                                    class_info.start_node_id,
                                    asc_info,
                                    &reachable_asc,
                                    &set0_next,
                                    None,
                                )
                        })
                    {
                        combined.insert(nid);
                    }
                }
                if combined == set0_next {
                    break;
                }
                set0_next = combined;
            }
            reachable_set0 = set0_next;

            // Evaluate active jewels in connected Set-0 ordinary jewel sockets (H12).
            let active_jewels = collect_active_socketed_jewels(
                graph,
                spec,
                &items_by_key,
                &reachable_set0,
                &reachable_asc,
            );
            for (socket_id, parsed) in &active_jewels {
                for cls_name in &parsed.alternate_class_starts {
                    if let Some(alt_start) = graph.start_node_for_class_name(cls_name)
                        && graph.node(alt_start).is_some_and(PassiveNode::is_class_start)
                    {
                        grants.alternate_class_start_nodes.insert(alt_start);
                        if !main_roots.contains(&alt_start) {
                            main_roots.push(alt_start);
                        }
                    }
                }
                collect_jewel_radius_nodes(graph, *socket_id, parsed, &mut radius_allocatable);
            }

            // Evaluate Entwined Realities (`AllocateFromNodeRadius` on allocated Keystones).
            let mut keystone_radii = entwined_keystone_radii.clone();
            for &nid in &reachable_set0 {
                if let Some(node) = graph.resolve_node(nid, Some(&class_info.name), asc_id_opt)
                    && let Some(ri) = node.allocate_from_keystone_radius_index
                    && !keystone_radii.contains(&ri)
                {
                    keystone_radii.push(ri);
                }
            }
            collect_entwined_keystone_radius_nodes(
                graph,
                &reachable_set0,
                &keystone_radii,
                &mut radius_allocatable,
            );

            if main_roots.len() == prev_roots_len
                && reachable_set0.len() == prev_set0_len
                && radius_allocatable.len() == prev_rad_len
            {
                break;
            }
        }

        // Apply grants from connected Set-0 main-tree nodes first.
        for &nid in &reachable_set0 {
            if main_roots.contains(&nid) || granted_node_ids.contains(&nid) {
                continue;
            }
            if let Some(node) = graph.resolve_node(nid, Some(&class_info.name), asc_id_opt) {
                apply_node_grants(graph, spec, &node, &mut grants);
                granted_node_ids.insert(nid);
            }
        }

        // Also inspect legal WS1..3 main-tree nodes (Set 0 ∪ Set i, with WS-compatible
        // unlockConstraint and AdditionalWeaponSet guard for WS3) in case a main-tree
        // non-global node grants points in future patches.
        let max_ws: u8 = if grants.additional_weapon_set { 3 } else { 2 };
        for ws_mode in 1..=max_ws {
            let mut ws_set: BTreeSet<u32> = BTreeSet::new();
            for _ in 0..8 {
                let bfs_ws = bfs_reachable(graph, &main_roots, |nid| {
                    reachable_set0.contains(&nid)
                        || (valid_alloc.get(&nid) == Some(&ws_mode)
                            && graph.node(nid).is_some_and(|n| {
                                n.ascendancy_id.is_none()
                                    && !n.is_start_node()
                                    && node_constraints_met_in_sets(
                                        n,
                                        spec,
                                        class_info.start_node_id,
                                        asc_info,
                                        &reachable_asc,
                                        &reachable_set0,
                                        Some(&ws_set),
                                    )
                            }))
                });
                let mut next_ws: BTreeSet<u32> = bfs_ws
                    .into_iter()
                    .filter(|nid| valid_alloc.get(nid) == Some(&ws_mode))
                    .collect();
                for &nid in &radius_allocatable {
                    if valid_alloc.get(&nid) == Some(&ws_mode)
                        && graph.node(nid).is_some_and(|n| {
                            n.ascendancy_id.is_none()
                                && !n.is_start_node()
                                && node_constraints_met_in_sets(
                                    n,
                                    spec,
                                    class_info.start_node_id,
                                    asc_info,
                                    &reachable_asc,
                                    &reachable_set0,
                                    Some(&ws_set),
                                )
                        })
                    {
                        next_ws.insert(nid);
                    }
                }
                if next_ws == ws_set {
                    break;
                }
                ws_set = next_ws;
            }
            for nid in ws_set {
                if main_roots.contains(&nid) || granted_node_ids.contains(&nid) {
                    continue;
                }
                if let Some(node) = graph.resolve_node(nid, Some(&class_info.name), asc_id_opt) {
                    apply_node_grants(graph, spec, &node, &mut grants);
                    granted_node_ids.insert(nid);
                }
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
    // H14: Never subtract converted `C` (e.g. Witchhunter Weapon Master C=100, Manifold Master C=6)
    // from Set 0 cap; converted points remain usable in Set 0 per PoB2 `Build.lua:1060-1078`.
    let strict_main_cap = level_points + e;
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

    let asc_id_opt = asc_info.map(|a| a.id.as_str());
    let resolved_node_name = |nid: u32| -> String {
        graph
            .resolve_node(nid, Some(&class_info.name), asc_id_opt)
            .map(|n| n.name.clone())
            .unwrap_or_else(|| "?".to_string())
    };
    let items_by_key: HashMap<&str, &ItemSpec> = spec
        .items
        .iter()
        .map(|it| (it.key.as_str(), it))
        .collect();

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
                    resolved_node_name(nid)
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
                    resolved_node_name(nid),
                    class_info.name,
                    class_info.start_node_id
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
                        resolved_node_name(nid),
                        spec.character.ascendancy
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
                    resolved_node_name(nid),
                    node.ascendancy_id,
                    spec.character.ascendancy
                ),
            });
            continue;
        }

        valid_alloc.insert(nid, mode);
    }

    // Emit Rule 8 violations cleanly.
    if !blighted_in_tree.is_empty() {
        for nid in blighted_in_tree {
            let name = resolved_node_name(nid);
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
                        resolved_node_name(nid)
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
    //         ascendancy nodes from ascendancy start; plus Split Personality
    //         alternate starts and PoB2 radius allocation: Entwined Realities,
    //         From Nothing, Controlled Metamorphosis — H12)
    // -----------------------------------------------------------------------
    let reachable_asc_strict: BTreeSet<u32> = asc_info
        .map(|asc| compute_reachable_asc_strict(graph, spec, asc, &valid_alloc))
        .unwrap_or_default();

    let mut entwined_keystone_radii: Vec<usize> = Vec::new();
    for &nid in &reachable_asc_strict {
        if asc_info.is_some_and(|a| nid == a.start_node_id) {
            continue;
        }
        if let Some(node) = graph.resolve_node(nid, Some(&class_info.name), asc_id_opt)
            && let Some(ri) = node.allocate_from_keystone_radius_index
            && !entwined_keystone_radii.contains(&ri)
        {
            entwined_keystone_radii.push(ri);
        }
    }

    let reachable_set0_main: BTreeSet<u32>;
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

        let mut reachable_set0: BTreeSet<u32> = BTreeSet::new();
        let mut radius_allocatable: BTreeSet<u32> = BTreeSet::new();

        for _ in 0..8 {
            let prev_roots_len = main_roots.len();
            let prev_set0_len = reachable_set0.len();
            let prev_rad_len = radius_allocatable.len();

            reachable_set0 = bfs_reachable(graph, &main_roots, |nid| {
                is_alloc_main(nid) && valid_alloc.get(&nid) == Some(&0)
            });

            let mut active_set0 = reachable_set0.clone();
            for &nid in &radius_allocatable {
                if is_alloc_main(nid) && valid_alloc.get(&nid) == Some(&0) {
                    active_set0.insert(nid);
                }
            }

            let active_jewels = collect_active_socketed_jewels(
                graph,
                spec,
                &items_by_key,
                &reachable_set0,
                &reachable_asc_strict,
            );
            for (socket_id, parsed) in &active_jewels {
                for cls_name in &parsed.alternate_class_starts {
                    if let Some(alt_start) = graph.start_node_for_class_name(cls_name)
                        && graph.node(alt_start).is_some_and(PassiveNode::is_class_start)
                        && !main_roots.contains(&alt_start)
                    {
                        main_roots.push(alt_start);
                    }
                }
                collect_jewel_radius_nodes(graph, *socket_id, parsed, &mut radius_allocatable);
            }

            let mut keystone_radii = entwined_keystone_radii.clone();
            for &nid in &active_set0 {
                if let Some(node) = graph.resolve_node(nid, Some(&class_info.name), asc_id_opt)
                    && let Some(ri) = node.allocate_from_keystone_radius_index
                    && !keystone_radii.contains(&ri)
                {
                    keystone_radii.push(ri);
                }
            }
            collect_entwined_keystone_radius_nodes(
                graph,
                &active_set0,
                &keystone_radii,
                &mut radius_allocatable,
            );

            if main_roots.len() == prev_roots_len
                && reachable_set0.len() == prev_set0_len
                && radius_allocatable.len() == prev_rad_len
            {
                break;
            }
        }
        reachable_set0_main = reachable_set0.clone();

        let reachable_any_main = bfs_reachable(graph, &main_roots, is_alloc_main);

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
            let reachable_for_mode = radius_allocatable.contains(&nid)
                || match mode {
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

    // Rule 3c: opt-in strict_ws_pool -> m <= level - 1 + E (never subtracting converted C, H14)
    if engine_grants.strict_ws_pool && main_set0_used > strict_main_cap {
        violations.push(TreeViolation {
            rule: 3,
            code: ViolationCode::StrictWsPoolOverspent,
            node_ids: Vec::new(),
            message: format!(
                "strict_ws_pool: allocated {main_set0_used} Weapon Set 0 main-tree passives, exceeding cap {strict_main_cap} (level {}-1 + E={e})",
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
    // Rule 6: unlockConstraint gates (WS-mode aware, H13) & variant requirements
    // -----------------------------------------------------------------------
    for (&nid, &node_mode) in &valid_alloc {
        let node = graph.node(nid).expect("validated node");

        if !node.unlock_constraint_nodes.is_empty() || node.unlock_constraint_ascendancy.is_some() {
            let mut missing_reqs: Vec<u32> = Vec::new();
            let mut ws_incompatible_reqs: Vec<(u32, u8)> = Vec::new();

            for &req_id in &node.unlock_constraint_nodes {
                if req_id == class_info.start_node_id
                    || asc_info.is_some_and(|a| req_id == a.start_node_id)
                {
                    continue;
                }
                match valid_alloc.get(&req_id).copied() {
                    None => missing_reqs.push(req_id),
                    Some(req_mode) => {
                        let compatible =
                            req_mode == 0 || (node_mode > 0 && req_mode == node_mode);
                        if !compatible {
                            ws_incompatible_reqs.push((req_id, req_mode));
                        }
                    }
                }
            }
            let asc_unmet = node.unlock_constraint_ascendancy.as_deref().is_some_and(|req_asc| {
                asc_info.is_none_or(|a| a.id != req_asc && a.base_ascendancy_id != req_asc)
            });

            if !missing_reqs.is_empty() || !ws_incompatible_reqs.is_empty() || asc_unmet {
                let mut detail_parts = Vec::new();
                if !missing_reqs.is_empty() {
                    let req_desc: Vec<String> = missing_reqs
                        .iter()
                        .map(|&rid| {
                            if graph.node(rid).is_some() {
                                format!("{rid} ('{}')", resolved_node_name(rid))
                            } else {
                                rid.to_string()
                            }
                        })
                        .collect();
                    detail_parts.push(format!("missing required node(s) {}", req_desc.join(", ")));
                }
                if !ws_incompatible_reqs.is_empty() {
                    let req_desc: Vec<String> = ws_incompatible_reqs
                        .iter()
                        .map(|&(rid, rmode)| {
                            format!(
                                "{rid} ('{}' in {}, incompatible with {})",
                                resolved_node_name(rid),
                                weapon_set_label(rmode),
                                weapon_set_label(node_mode)
                            )
                        })
                        .collect();
                    detail_parts.push(format!(
                        "required node(s) in incompatible weapon set: {}",
                        req_desc.join(", ")
                    ));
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
                        resolved_node_name(nid),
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
            let parent_mode = valid_alloc.get(&parent_node_id).copied();
            let parent_alloc = parent_mode.is_some_and(|pm| pm == 0 || (node_mode > 0 && pm == node_mode));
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
                        "node {nid} ('{}') requires parent variant node {parent_node_id} ('{}') allocated with effect {effect_id} ('{eff_name}') (parent_allocated={parent_alloc}, selected={chosen_eff:?})",
                        resolved_node_name(nid),
                        resolved_node_name(parent_node_id)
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
                        resolved_node_name(nid)
                    ),
                });
            }
            Some(_) if !valid_alloc.contains_key(&nid) => {
                violations.push(TreeViolation {
                    rule: 7,
                    code: ViolationCode::InvalidAttributeChoice,
                    node_ids: vec![nid],
                    message: format!(
                        "attribute override ({attr_name}) targets unallocated attribute node {nid} ('{}')",
                        resolved_node_name(nid)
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
                    resolved_node_name(nid)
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
                            resolved_node_name(nid),
                            valid_ids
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
                            resolved_node_name(nid),
                            valid_ids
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
                        resolved_node_name(nid)
                    ),
                });
            }
            Some(_) if !valid_alloc.contains_key(&nid) => {
                violations.push(TreeViolation {
                    rule: 7,
                    code: ViolationCode::InvalidVariantChoice,
                    node_ids: vec![nid],
                    message: format!(
                        "variant override (effect {eff_id}) targets unallocated variant node {nid} ('{}')",
                        resolved_node_name(nid)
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
                        resolved_node_name(nid),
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
                    "multiple-choice option {nid} ('{}') requires parent node {parent_id} ('{}') to be allocated",
                    resolved_node_name(nid),
                    resolved_node_name(parent_id)
                ),
            });
        }
    }

    // -----------------------------------------------------------------------
    // Jewel socket sanity & Rule 8 Sinister socket gating (H13)
    // -----------------------------------------------------------------------
    let granted_blighted_sockets = collect_granted_blighted_sockets(
        graph,
        spec,
        &items_by_key,
        &reachable_set0_main,
        &reachable_asc_strict,
    );

    for (&socket_id, item_key) in &spec.tree.jewels {
        let item_opt = items_by_key.get(item_key.as_str()).copied();
        if item_opt.is_none() {
            violations.push(TreeViolation {
                rule: 0,
                code: ViolationCode::InvalidJewelSocket,
                node_ids: vec![socket_id],
                message: format!(
                    "jewel socket {socket_id} references unknown item key '{item_key}' not found in spec.items"
                ),
            });
        }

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
                        resolved_node_name(socket_id)
                    ),
                });
            }
            Some(node) if node.is_blighted => {
                if !granted_blighted_sockets.contains(&socket_id) {
                    violations.push(TreeViolation {
                        rule: 8,
                        code: ViolationCode::InvalidJewelSocket,
                        node_ids: vec![socket_id],
                        message: format!(
                            "jewel '{item_key}' is socketed in ungranted isBlighted jewel socket {socket_id} ('{}'); requires Voices or Zarokh's Gift grant",
                            resolved_node_name(socket_id)
                        ),
                    });
                } else if node.is_sinister_socket()
                    && let Some(item) = item_opt
                    && parse_item_tree_effects(item).is_unique_or_relic
                {
                    violations.push(TreeViolation {
                        rule: 8,
                        code: ViolationCode::InvalidJewelSocket,
                        node_ids: vec![socket_id],
                        message: format!(
                            "unique/relic jewel '{item_key}' cannot be socketed in Sinister Jewel Socket {socket_id} ('{}')",
                            resolved_node_name(socket_id)
                        ),
                    });
                }
            }
            Some(_) if !valid_alloc.contains_key(&socket_id) => {
                violations.push(TreeViolation {
                    rule: 0,
                    code: ViolationCode::InvalidJewelSocket,
                    node_ids: vec![socket_id],
                    message: format!(
                        "jewel '{item_key}' is socketed in unallocated jewel socket {socket_id} ('{}')",
                        resolved_node_name(socket_id)
                    ),
                });
            }
            Some(node) if node.is_contain_jewel_socket() => {
                if let Some(item) = item_opt
                    && parse_item_tree_effects(item).is_unique_or_relic
                {
                    violations.push(TreeViolation {
                        rule: 0,
                        code: ViolationCode::InvalidJewelSocket,
                        node_ids: vec![socket_id],
                        message: format!(
                            "unique/relic jewel '{item_key}' cannot be socketed in ascendancy jewel socket {socket_id} ('{}')",
                            resolved_node_name(socket_id)
                        ),
                    });
                }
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

// ---------------------------------------------------------------------------
// PoB2 item tree-effect parsing & radius / Sinister / strict reachability helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct ParsedItemTreeEffects {
    title: String,
    is_unique_or_relic: bool,
    limit: Option<u32>,
    is_historic: bool,
    /// Effective PoB2 1-based jewel radius index (`1..=12`).
    radius_index: Option<usize>,
    /// `"Passives in Radius can be Allocated without being connected to your tree"` (`Controlled Metamorphosis`).
    intuitive_leap_like: bool,
    /// Keystone names from `"Passives in radius of <Keystone> can be Allocated without being connected to your tree"` (`From Nothing`).
    from_nothing_keystones: Vec<String>,
    /// Class names from `"Can Allocate Passive( Skill)s from the <Class>'s starting point"` (`Split Personality`).
    alternate_class_starts: Vec<String>,
    /// Sinister socket count from `"Allocates <N> Sinister Jewel socket(s)"` (`Voices`).
    voices_sinister_sockets: usize,
    /// Passive names from `"Allocates <Name>"` (checked against `graph.blighted_socket_by_name`, e.g. `Zarokh's Gift`).
    allocated_passive_names: Vec<String>,
}

/// Computes Set-0 ascendancy nodes reachable from `asc.start_node_id` whose `unlockConstraint`,
/// `variantRequirement`, and `multipleChoiceParent` prerequisites are all satisfied.
fn compute_reachable_asc_strict(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    asc: &AscendancyTreeInfo,
    valid_alloc: &BTreeMap<u32, u8>,
) -> BTreeSet<u32> {
    let mut reachable: BTreeSet<u32> = BTreeSet::from([asc.start_node_id]);
    for _ in 0..8 {
        let next = bfs_reachable(graph, &[asc.start_node_id], |nid| {
            valid_alloc.get(&nid) == Some(&0)
                && graph.node(nid).is_some_and(|n| {
                    !n.is_unallocatable()
                        && !n.is_blighted
                        && !n.is_ascendancy_start
                        && graph.node_belongs_to_ascendancy(n, asc)
                        && n.unlock_constraint_ascendancy
                            .as_deref()
                            .is_none_or(|req_asc| req_asc == asc.id || req_asc == asc.base_ascendancy_id)
                        && n.unlock_constraint_nodes
                            .iter()
                            .all(|req| *req == asc.start_node_id || reachable.contains(req))
                        && n.variant_requirement.is_none_or(|vr| {
                            reachable.contains(&vr.parent_node_id)
                                && spec.tree.variants.get(&vr.parent_node_id) == Some(&vr.effect_id)
                        })
                        && (!n.is_multiple_choice_option
                            || n.multiple_choice_parent
                                .is_none_or(|pid| reachable.contains(&pid)))
                })
        });
        if next == reachable {
            break;
        }
        reachable = next;
    }
    reachable
}

/// Returns true if a main-tree node's `unlockConstraint` and `variantRequirement` are satisfied
/// by the already-reachable ascendancy set, Set-0 set, and optional same-WS set.
fn node_constraints_met_in_sets(
    node: &PassiveNode,
    spec: &BuildSpec,
    class_start_id: u32,
    asc_info: Option<&AscendancyTreeInfo>,
    reachable_asc: &BTreeSet<u32>,
    reachable_set0: &BTreeSet<u32>,
    reachable_ws: Option<&BTreeSet<u32>>,
) -> bool {
    if node.unlock_constraint_ascendancy.as_deref().is_some_and(|req_asc| {
        asc_info.is_none_or(|a| a.id != req_asc && a.base_ascendancy_id != req_asc)
    }) {
        return false;
    }
    for &req_id in &node.unlock_constraint_nodes {
        let satisfied = req_id == class_start_id
            || asc_info.is_some_and(|a| req_id == a.start_node_id)
            || reachable_asc.contains(&req_id)
            || reachable_set0.contains(&req_id)
            || reachable_ws.is_some_and(|ws| ws.contains(&req_id));
        if !satisfied {
            return false;
        }
    }
    if let Some(vr) = node.variant_requirement
        && (!reachable_asc.contains(&vr.parent_node_id)
            || spec.tree.variants.get(&vr.parent_node_id) != Some(&vr.effect_id))
    {
        return false;
    }
    true
}

/// Collects active (non-`limitDisabled`) jewels socketed in connected Set-0 ordinary jewel sockets
/// (matching PoB2 `PassiveSpec.lua:1621-1707` and `CalcSetup.lua:1300-1335`).
fn collect_active_socketed_jewels(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    items_by_key: &HashMap<&str, &ItemSpec>,
    reachable_set0: &BTreeSet<u32>,
    reachable_asc: &BTreeSet<u32>,
) -> Vec<(u32, ParsedItemTreeEffects)> {
    let mut out = Vec::new();
    let mut jewel_limits: HashMap<String, u32> = HashMap::new();

    for (&socket_id, item_key) in &spec.tree.jewels {
        let Some(socket_node) = graph.node(socket_id) else {
            continue;
        };
        if !socket_node.is_jewel_socket || socket_node.is_blighted {
            continue;
        }
        let socket_connected = if socket_node.is_contain_jewel_socket() {
            reachable_asc.contains(&socket_id)
        } else {
            reachable_set0.contains(&socket_id)
        };
        if !socket_connected {
            continue;
        }
        let Some(item) = items_by_key.get(item_key.as_str()).copied() else {
            continue;
        };
        let parsed = parse_item_tree_effects(item);
        if socket_node.is_contain_jewel_socket() && parsed.is_unique_or_relic {
            continue;
        }
        if let Some(limit) = parsed.limit {
            let limit_key = if parsed.is_historic {
                "historic".to_string()
            } else {
                parsed.title.trim().to_ascii_lowercase()
            };
            let count = jewel_limits.entry(limit_key).or_insert(0);
            if *count >= limit {
                continue;
            }
            *count += 1;
        }
        out.push((socket_id, parsed));
    }

    out
}

/// Adds nodes unlockable without pathing by a connected jewel (`Controlled Metamorphosis` and
/// `From Nothing`), mirroring `PassiveSpec.lua:1677-1707, 2111-2137`.
fn collect_jewel_radius_nodes(
    graph: &PassiveGraph,
    socket_id: u32,
    parsed: &ParsedItemTreeEffects,
    out: &mut BTreeSet<u32>,
) {
    let Some(ri) = parsed.radius_index else {
        return;
    };
    if parsed.intuitive_leap_like {
        for nid in graph.nodes_in_socket_radius(socket_id, ri) {
            out.insert(nid);
        }
    }
    for ks_name in &parsed.from_nothing_keystones {
        if let Some(ks_node) = graph.keystone_by_name(ks_name) {
            for nid in graph.nodes_in_keystone_radius(ks_node.skill_id, ri) {
                out.insert(nid);
            }
        }
    }
}

/// Adds non-keystone nodes unlockable without pathing via `AllocateFromNodeRadius`
/// (Oracle `Entwined Realities` 32905: Medium radius around allocated Keystones),
/// mirroring `PassiveSpec.lua:1646-1651, 1708-1723` and `ModParser.lua:5623-5625`.
fn collect_entwined_keystone_radius_nodes(
    graph: &PassiveGraph,
    active_set0: &BTreeSet<u32>,
    keystone_radii: &[usize],
    out: &mut BTreeSet<u32>,
) {
    if keystone_radii.is_empty() {
        return;
    }
    for &nid in active_set0 {
        if graph
            .node(nid)
            .is_some_and(|n| n.is_keystone && !n.is_blighted)
        {
            for &ri in keystone_radii {
                for target_id in graph.nodes_in_keystone_radius(nid, ri) {
                    if graph.node(target_id).is_some_and(|t| !t.is_keystone) {
                        out.insert(target_id);
                    }
                }
            }
        }
    }
}

/// Collects `isBlighted` jewel socket IDs granted by equipped items (e.g. amulet anoint
/// `Allocates Zarokh's Gift`) and active socketed jewels (e.g. `Voices` allocating 2..4
/// Sinister Jewel Sockets), mirroring `PassiveSpec.lua:1261-1425`.
fn collect_granted_blighted_sockets(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    items_by_key: &HashMap<&str, &ItemSpec>,
    reachable_set0: &BTreeSet<u32>,
    reachable_asc: &BTreeSet<u32>,
) -> BTreeSet<u32> {
    let mut granted = BTreeSet::new();

    let mut apply_parsed = |parsed: &ParsedItemTreeEffects| {
        if parsed.voices_sinister_sockets > 0 {
            for &sid in graph.voices_sinister_socket_ids(parsed.voices_sinister_sockets) {
                granted.insert(sid);
            }
        }
        for name in &parsed.allocated_passive_names {
            if let Some(sid) = graph.blighted_socket_by_name(name) {
                granted.insert(sid);
            }
        }
    };

    // Equipped gear slots (e.g. Amulet with `{enchant}Allocates Zarokh's Gift`).
    for item in &spec.items {
        if item.slot.as_deref().is_some_and(|s| !s.trim().is_empty()) {
            let parsed = parse_item_tree_effects(item);
            apply_parsed(&parsed);
        }
    }

    // Active jewels in connected non-blighted sockets (e.g. `Voices` in an ordinary socket).
    for (_, parsed) in collect_active_socketed_jewels(
        graph,
        spec,
        items_by_key,
        reachable_set0,
        reachable_asc,
    ) {
        apply_parsed(&parsed);
    }

    granted
}

/// Parses tree-relevant item metadata and active mod lines from an [`ItemSpec`], honoring
/// `item.variant`, `item.variant_alts`, `Selected Variant`, `Selected Version`, `{variant:...}`,
/// `{version:...}`, `Limited to`, and `Radius` identically to PoB2 `Item.lua:418-426, 618-645, 891-905`.
fn parse_item_tree_effects(item: &ItemSpec) -> ParsedItemTreeEffects {
    let mut out = ParsedItemTreeEffects::default();

    let mut seen_rarity = false;
    let mut variant_count = 0u32;
    let mut version_count = 0u32;
    let mut explicit_variant: Option<u32> = None;
    let mut explicit_version: Option<u32> = None;
    let mut variable_radius = false;
    let mut header_radius_index: Option<usize> = None;

    for raw_line in item.raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(val) = strip_ascii_prefix(line, "Rarity:") {
            seen_rarity = true;
            let r = val.trim();
            if r.eq_ignore_ascii_case("UNIQUE") || r.eq_ignore_ascii_case("RELIC") {
                out.is_unique_or_relic = true;
            }
            continue;
        }
        if seen_rarity && out.title.is_empty() {
            out.title = line.to_string();
            continue;
        }
        if strip_ascii_prefix(line, "Variant:").is_some() {
            variant_count += 1;
            continue;
        }
        if strip_ascii_prefix(line, "Version:").is_some() {
            version_count += 1;
            continue;
        }
        if let Some(val) = strip_ascii_prefix(line, "Selected Variant:") {
            if let Ok(v) = val.trim().parse::<u32>() {
                explicit_variant = Some(v);
            }
            continue;
        }
        if let Some(val) = strip_ascii_prefix(line, "Selected Version:") {
            if let Ok(v) = val.trim().parse::<u32>() {
                explicit_version = Some(v);
            }
            continue;
        }
        if let Some(val) = strip_ascii_prefix(line, "Limited to:") {
            let trimmed = val.trim();
            if let Some(first_tok) = trimmed.split_whitespace().next()
                && let Ok(n) = first_tok.parse::<u32>()
            {
                out.limit = Some(n);
            }
            if trimmed.to_ascii_lowercase().contains("historic") {
                out.is_historic = true;
            }
            continue;
        }
        if let Some(val) = strip_ascii_prefix(line, "Radius:") {
            let label = val.trim();
            if label.eq_ignore_ascii_case("Variable") {
                variable_radius = true;
            } else {
                header_radius_index = PassiveGraph::jewel_radius_index_for_label(label);
            }
            continue;
        }
    }

    // PoB2 `Item.lua:418-426` & `ItemsTab.lua:1232`: `Selected Variant:` overrides XML `variant`;
    // when variants exist and neither is set, PoB2 defaults to `#self.variantList` (the last variant).
    let selected_variant = {
        let base = explicit_variant.or(item.variant);
        if variant_count > 0 {
            Some(base.unwrap_or(variant_count).clamp(1, variant_count))
        } else {
            base
        }
    };
    let selected_version = if version_count > 0 {
        Some(explicit_version.unwrap_or(version_count).clamp(1, version_count))
    } else {
        explicit_version
    };

    let mut mod_radius_index: Option<usize> = None;

    for raw_line in item.raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line == "--------" {
            continue;
        }
        if is_item_header_line(line) {
            continue;
        }
        if !item_line_variant_active(line, selected_variant, &item.variant_alts, selected_version) {
            continue;
        }

        let cleaned = strip_item_mod_decorators(line);
        let lower = cleaned.trim().to_ascii_lowercase();
        if lower.is_empty() {
            continue;
        }

        // 1. AlternateClassStart (Split Personality, ModParser.lua:2840-2841)
        if let Some(after_the) = lower
            .strip_prefix("can allocate passive skills from the ")
            .or_else(|| lower.strip_prefix("can allocate passives from the "))
            && let Some(class_lower) = after_the.strip_suffix("'s starting point")
            && !class_lower.is_empty()
        {
            out.alternate_class_starts.push(class_lower.to_string());
            continue;
        }

        // 2. Intuitive Leap-like (Controlled Metamorphosis, ModParser.lua:5630)
        if lower == "passives in radius can be allocated without being connected to your tree" {
            out.intuitive_leap_like = true;
            continue;
        }

        // 3. Variable ring radius index (Controlled Metamorphosis, ModParser.lua:5631-5643)
        let ring_idx = match lower.as_str() {
            "only affects passives in very small ring" => Some(5),
            "affects passives in small ring" | "only affects passives in small ring" => Some(6),
            "only affects passives in medium-small ring" => Some(7),
            "affects passives in medium ring" | "only affects passives in medium ring" => Some(8),
            "only affects passives in medium-large ring" => Some(9),
            "affects passives in large ring" | "only affects passives in large ring" => Some(10),
            "affects passives in very large ring" | "only affects passives in very large ring" => {
                Some(11)
            }
            "affects passives in massive ring" | "only affects passives in massive ring" => {
                Some(12)
            }
            _ => None,
        };
        if let Some(ri) = ring_idx {
            mod_radius_index = Some(ri);
            continue;
        }

        // 4. From Nothing (ModParser.lua:5626-5629)
        if let Some(rest) = lower.strip_prefix("passives in radius of ")
            && let Some(ks_name) =
                rest.strip_suffix(" can be allocated without being connected to your tree")
            && !ks_name.trim().is_empty()
        {
            out.from_nothing_keystones.push(ks_name.trim().to_string());
            continue;
        }

        // 5. GrantedPassive: Voices Sinister Jewel Sockets & named anoints like Zarokh's Gift
        //    (ModParser.lua:5980-5981, PassiveSpec.lua:1261-1313)
        if let Some(rest) = lower.strip_prefix("allocates ") {
            let rest_trimmed = rest.trim();
            if let Some(num_str) = rest_trimmed
                .strip_suffix(" sinister jewel sockets")
                .or_else(|| rest_trimmed.strip_suffix(" sinister jewel socket"))
                && let Ok(count) = num_str.trim().parse::<usize>()
            {
                out.voices_sinister_sockets = out.voices_sinister_sockets.max(count);
            } else if !rest_trimmed.is_empty() {
                out.allocated_passive_names.push(rest_trimmed.to_string());
            }
        }
    }

    out.radius_index = if variable_radius {
        mod_radius_index
    } else {
        header_radius_index.or(mod_radius_index)
    };

    out
}

fn strip_ascii_prefix<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn is_item_header_line(line: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "Rarity:",
        "Variant:",
        "Version:",
        "Selected Variant:",
        "Selected Version:",
        "Selected Base Variant:",
        "Selected Variant Group:",
        "Base Variant:",
        "Limited to:",
        "Radius:",
        "Unique ID:",
        "Base Type Id:",
        "Item Level:",
        "Quality:",
        "Sockets:",
        "Implicits:",
        "League:",
        "Source:",
        "Requires",
    ];
    PREFIXES
        .iter()
        .any(|p| strip_ascii_prefix(line, p).is_some())
        || line.eq_ignore_ascii_case("Corrupted")
        || line.eq_ignore_ascii_case("Twice Corrupted")
        || line.eq_ignore_ascii_case("Mirrored")
        || line.eq_ignore_ascii_case("Sanctified")
}

/// Evaluates PoB2 `{variant:...}` and `{version:...}` tags on an item mod line.
fn item_line_variant_active(
    line: &str,
    selected_variant: Option<u32>,
    variant_alts: &[u32],
    selected_version: Option<u32>,
) -> bool {
    let mut rest = line;
    while let Some(open) = rest.find('{') {
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('}') else {
            break;
        };
        let tag = &after_open[..close];
        if let Some(spec) = strip_ascii_prefix(tag, "variant:") {
            let ids = parse_u32_id_list(spec);
            if !ids.is_empty() {
                let matches = selected_variant.is_some_and(|v| ids.contains(&v))
                    || variant_alts.iter().any(|v| ids.contains(v));
                if !matches {
                    return false;
                }
            }
        } else if let Some(spec) = strip_ascii_prefix(tag, "version:") {
            let ids = parse_u32_id_list(spec);
            if !ids.is_empty() && !selected_version.is_some_and(|v| ids.contains(&v)) {
                return false;
            }
        }
        rest = &after_open[close + 1..];
    }
    true
}

fn parse_u32_id_list(spec: &str) -> Vec<u32> {
    spec.split(',')
        .filter_map(|tok| tok.trim().parse::<u32>().ok())
        .collect()
}

/// Strips `{...}` PoB2 tags and trailing `(enchant)`/`(implicit)`/`(crafted)`/`(fractured)`/
/// `(desecrated)`/`(mutated)`/`(rune)` markers safely without raw byte slicing.
fn strip_item_mod_decorators(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut depth = 0usize;
    for ch in line.chars() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    let mut trimmed = out.trim().to_string();
    const SUFFIXES: &[&str] = &[
        " (enchant)",
        " (implicit)",
        " (crafted)",
        " (fractured)",
        " (desecrated)",
        " (mutated)",
        " (rune)",
    ];
    loop {
        let lower = trimmed.to_ascii_lowercase();
        let mut stripped = false;
        for suf in SUFFIXES {
            if lower.ends_with(suf) {
                let new_len = trimmed.len() - suf.len();
                trimmed.truncate(new_len);
                trimmed = trimmed.trim_end().to_string();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    trimmed
}
