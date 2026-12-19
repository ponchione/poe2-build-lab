use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, ItemSpec, MilestoneContext};

use super::graph::{AscendancyTreeInfo, PassiveGraph, PassiveNode, VariantRequirement};
use super::item_effects::{ParsedItemTreeEffects, parse_item_tree_effects};

/// Machine-readable violation codes emitted by [`validate_tree`] for all 8 §6.4 legality rules
/// plus structural/identity pre-checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ViolationCode {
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

    DisconnectedNode,
    WeaponSetPathViolation,

    GlobalNodeInWeaponSet,

    PassivePointsOverspent,
    WeaponSetPointsOverspent,
    StrictWsPoolOverspent,

    WeaponSet3NotUnlocked,

    AscendancyPointsOverspent,
    WeaponMasteryLimitExceeded,

    UnlockConstraintUnmet,
    VariantRequirementUnmet,

    UnassignedAttributeNode,
    ConflictingAttributeChoice,
    InvalidAttributeChoice,
    MissingVariantChoice,
    InvalidVariantChoice,
    MultipleChoiceLimitExceeded,
    MultipleChoiceMissingParent,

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

impl TreeViolation {
    fn new(rule: u8, code: ViolationCode, node_ids: Vec<u32>, message: String) -> Self {
        Self {
            rule,
            code,
            node_ids,
            message,
        }
    }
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
        let items = index_items(spec);
        let mut cache = ParsedItemCache::new();
        infer_from_tree_internal(graph, spec, strict_ws_pool, &items, &mut cache).0
    }
}

struct TreeCtx<'a> {
    graph: &'a PassiveGraph,
    spec: &'a BuildSpec,
    class_name: &'a str,
    class_start_id: u32,
    asc_info: Option<&'a AscendancyTreeInfo>,
    items_by_key: &'a HashMap<&'a str, &'a ItemSpec>,
}

impl<'a> TreeCtx<'a> {
    #[inline]
    fn resolve(&self, nid: u32) -> Option<&'a PassiveNode> {
        self.graph.resolve_node_ref(
            nid,
            Some(self.class_name),
            self.asc_info.map(|a| a.id.as_str()),
        )
    }
    #[inline]
    fn rname(&self, nid: u32) -> &'a str {
        self.resolve(nid).map_or("?", |n| n.name.as_str())
    }
}

#[inline]
fn is_main_non_start(graph: &PassiveGraph, idx: u16) -> bool {
    let n = graph.node_by_idx(idx);
    n.ascendancy_id.is_none() && !n.is_start_node()
}

struct InferredMainState {
    reachable_asc_strict: DenseSet,
    main_roots_idx: Vec<u16>,
    reachable_set0_bfs: DenseSet,
    radius_allocatable: DenseSet,
    can_reuse_for_validate: bool,
    asc_has_any_constraint: bool,
}

fn infer_from_tree_internal<'a>(
    graph: &'a PassiveGraph,
    spec: &'a BuildSpec,
    strict_ws_pool: bool,
    items_by_key: &'a HashMap<&'a str, &'a ItemSpec>,
    parsed_cache: &mut ParsedItemCache<'a>,
) -> (EngineTreeGrants, Option<InferredMainState>) {
    let mut grants = EngineTreeGrants {
        strict_ws_pool,
        ..EngineTreeGrants::default()
    };
    let Some(class_info) = graph.class(&spec.character.class) else {
        return (grants, None);
    };
    let asc_info = (!spec.character.ascendancy.is_empty())
        .then(|| {
            graph
                .ascendancy(&spec.character.ascendancy)
                .filter(|a| a.class_name == class_info.name)
        })
        .flatten();
    let ctx = TreeCtx {
        graph,
        spec,
        class_name: &class_info.name,
        class_start_id: class_info.start_node_id,
        asc_info,
        items_by_key,
    };

    let n_dense = graph.dense_len();
    let mut alloc_mode = vec![u8::MAX; n_dense];
    let mut alloc_indices = Vec::with_capacity(
        spec.tree.nodes.len()
            + spec.tree.weapon_set_1.len()
            + spec.tree.weapon_set_2.len()
            + spec.tree.weapon_set_3.len(),
    );
    let mut has_conflict = false;
    let mut conflicted = Vec::new();
    for (mode, list) in tree_lists(spec) {
        for &nid in list {
            let Some(idx) = graph.node_idx(nid) else {
                continue;
            };
            let prev = alloc_mode[idx as usize];
            if prev == u8::MAX {
                alloc_mode[idx as usize] = mode;
                alloc_indices.push(idx);
            } else if prev != mode {
                has_conflict = true;
                if prev != u8::MAX - 1 {
                    alloc_mode[idx as usize] = u8::MAX - 1;
                    conflicted.push(idx);
                }
            }
        }
    }
    for idx in conflicted {
        alloc_mode[idx as usize] = u8::MAX;
    }

    let (mut has_global_in_ws, mut has_set0_constraints, mut has_set0_self_dep) =
        (false, false, false);
    let (mut ws_counts, mut ws_has_self_dep) = ([0u32; 4], [false; 4]);
    for &idx in &alloc_indices {
        let mode = alloc_mode[idx as usize];
        if mode == u8::MAX {
            continue;
        }
        let node = graph.node_by_idx(idx);
        let nid = node.skill_id;
        let invalid = node.is_unallocatable()
            || node.is_blighted
            || (node.is_class_start() && nid != class_info.start_node_id)
            || if node.is_ascendancy_start {
                asc_info.is_none_or(|a| nid != a.start_node_id)
            } else {
                node.ascendancy_id.is_some()
                    && asc_info.is_none_or(|a| !graph.node_belongs_to_ascendancy(node, a))
            };
        if invalid {
            alloc_mode[idx as usize] = u8::MAX;
        } else if mode > 0 && node.is_global_only() {
            has_global_in_ws = true;
            alloc_mode[idx as usize] = u8::MAX;
        } else if node.ascendancy_id.is_none() && !node.is_start_node() {
            ws_counts[mode as usize] += 1;
            if !node.unlock_constraint_nodes.is_empty() {
                ws_has_self_dep[mode as usize] = true;
                if mode == 0 {
                    has_set0_self_dep = true;
                    has_set0_constraints = true;
                }
            } else if mode == 0
                && (node.unlock_constraint_ascendancy.is_some()
                    || node.variant_requirement.is_some())
            {
                has_set0_constraints = true;
            }
        }
    }

    let mut queue = VecDeque::with_capacity(128);
    let (mut reachable_asc, mut asc_buf, mut granted_nodes) = (
        DenseSet::new(n_dense),
        DenseSet::new(n_dense),
        DenseSet::new(n_dense),
    );
    let mut asc_has_any_constraint = false;
    let mut entwined_radii = Vec::new();

    if let Some(asc) = asc_info {
        asc_has_any_constraint = compute_reachable_asc_strict_dense(
            &ctx,
            asc,
            &alloc_mode,
            &mut queue,
            &mut reachable_asc,
            &mut asc_buf,
        );
        for &idx in &reachable_asc.members {
            let nid = graph.node_by_idx(idx).skill_id;
            if nid != asc.start_node_id
                && let Some(node) = ctx.resolve(nid)
            {
                apply_node_grants(graph, spec, node, &mut grants);
                push_entwined_radius(&mut entwined_radii, node);
                granted_nodes.insert(idx);
            }
        }
    }

    let mut main_roots_idx = build_main_roots(
        graph,
        class_info.start_node_id,
        &grants.alternate_class_start_nodes,
    );
    let (reachable_set0, reachable_set0_bfs, radius_allocatable) = run_set0_radius_fixpoint(
        &ctx,
        parsed_cache,
        &mut queue,
        &RadiusFixpointOpts {
            reachable_asc: &reachable_asc,
            entwined_radii: &entwined_radii,
            has_self_dep: has_set0_self_dep,
        },
        &mut main_roots_idx,
        Some(&mut grants.alternate_class_start_nodes),
        |idx, cur| {
            alloc_mode[idx as usize] == 0
                && is_main_non_start(graph, idx)
                && (!has_set0_constraints
                    || node_constraints_met_dense(
                        &ctx,
                        graph.node_by_idx(idx),
                        &reachable_asc,
                        cur,
                        None,
                    ))
        },
    );

    let roots_before_post_grants = grants.alternate_class_start_nodes.len();
    apply_grants_for_set(
        &ctx,
        &reachable_set0,
        &main_roots_idx,
        &mut granted_nodes,
        &mut grants,
    );

    let mut ws_set = DenseSet::new(n_dense);
    let mut ws_bfs = DenseSet::new(n_dense);
    let mut ws_next = DenseSet::new(n_dense);
    for ws_mode in 1..=if grants.additional_weapon_set { 3 } else { 2 } {
        if ws_counts[ws_mode as usize] == 0 {
            continue;
        }
        ws_set.clear();
        let has_dep = ws_has_self_dep[ws_mode as usize];
        for _ in 0..if has_dep { 8 } else { 1 } {
            let ws_ok = |idx: u16| {
                alloc_mode[idx as usize] == ws_mode
                    && is_main_non_start(graph, idx)
                    && node_constraints_met_dense(
                        &ctx,
                        graph.node_by_idx(idx),
                        &reachable_asc,
                        &reachable_set0,
                        Some(&ws_set),
                    )
            };
            ws_bfs.bfs_into(graph, &main_roots_idx, &mut queue, |idx| {
                reachable_set0.contains(idx) || ws_ok(idx)
            });
            ws_next.clear();
            for &idx in &ws_bfs.members {
                if alloc_mode[idx as usize] == ws_mode {
                    ws_next.insert(idx);
                }
            }
            for &idx in &radius_allocatable.members {
                if ws_ok(idx) {
                    ws_next.insert(idx);
                }
            }
            let done = !has_dep || ws_next.members.len() == ws_set.members.len();
            std::mem::swap(&mut ws_set, &mut ws_next);
            if done {
                break;
            }
        }
        apply_grants_for_set(
            &ctx,
            &ws_set,
            &main_roots_idx,
            &mut granted_nodes,
            &mut grants,
        );
    }

    let can_reuse_for_validate = !has_conflict
        && !has_global_in_ws
        && !has_set0_constraints
        && grants.alternate_class_start_nodes.len() == roots_before_post_grants;

    (
        grants,
        Some(InferredMainState {
            reachable_asc_strict: reachable_asc,
            main_roots_idx,
            reachable_set0_bfs,
            radius_allocatable,
            can_reuse_for_validate,
            asc_has_any_constraint,
        }),
    )
}

fn push_entwined_radius(radii: &mut Vec<usize>, node: &PassiveNode) {
    if let Some(ri) = node.allocate_from_keystone_radius_index
        && !radii.contains(&ri)
    {
        radii.push(ri);
    }
}

fn apply_grants_for_set(
    ctx: &TreeCtx<'_>,
    set: &DenseSet,
    main_roots_idx: &[u16],
    granted_nodes: &mut DenseSet,
    grants: &mut EngineTreeGrants,
) {
    for &idx in &set.members {
        if !main_roots_idx.contains(&idx)
            && !granted_nodes.contains(idx)
            && let Some(node) = ctx.resolve(ctx.graph.node_by_idx(idx).skill_id)
        {
            apply_node_grants(ctx.graph, ctx.spec, node, grants);
            granted_nodes.insert(idx);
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
    pub fn has_code(&self, code: ViolationCode) -> bool {
        self.violations.iter().any(|v| v.code == code)
    }
}

/// Infers static [`EngineTreeGrants`] and validates the tree in a single combined pass,
/// sharing allocation tables, item effect parsing, and reachable sets when constraint-clean.
pub fn validate_tree_inferred(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    milestone: &MilestoneContext,
    strict_ws_pool: bool,
) -> (EngineTreeGrants, TreeValidationReport) {
    let items = index_items(spec);
    let mut cache = ParsedItemCache::new();
    let (grants, state) = infer_from_tree_internal(graph, spec, strict_ws_pool, &items, &mut cache);
    let report = validate_tree_with_context(
        graph,
        spec,
        milestone,
        &grants,
        &items,
        &mut cache,
        state.as_ref(),
    );
    (grants, report)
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
    let items = index_items(spec);
    let mut cache = ParsedItemCache::new();
    validate_tree_with_context(
        graph,
        spec,
        milestone,
        engine_grants,
        &items,
        &mut cache,
        None,
    )
}

fn index_items(spec: &BuildSpec) -> HashMap<&str, &ItemSpec> {
    spec.items.iter().map(|it| (it.key.as_str(), it)).collect()
}

fn validate_tree_with_context<'a>(
    graph: &'a PassiveGraph,
    spec: &'a BuildSpec,
    milestone: &MilestoneContext,
    engine_grants: &EngineTreeGrants,
    items_by_key: &'a HashMap<&'a str, &'a ItemSpec>,
    parsed_cache: &mut ParsedItemCache<'a>,
    inferred: Option<&InferredMainState>,
) -> TreeValidationReport {
    use ViolationCode as VC;
    let mut violations: Vec<TreeViolation> = Vec::new();
    let mut push = |r, c, ids, m| violations.push(TreeViolation::new(r, c, ids, m));
    macro_rules! err {
        ($rule:expr, $code:expr, $ids:expr, $($arg:tt)+) => {
            push($rule, $code, $ids, format!($($arg)+))
        };
    }

    let level_points = u32::from(spec.character.level).saturating_sub(1);
    let (q, e, c) = (
        u32::from(milestone.quest_weapon_set_points),
        engine_grants.extra_points,
        engine_grants.passive_points_to_weapon_set_points,
    );
    let (total_cap, ws_cap, strict_main_cap, asc_cap) = (
        level_points + q + e,
        q + c,
        level_points + e,
        u32::from(milestone.ascendancy_points.min(8)),
    );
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

    if spec.character.level == 0 || spec.character.level > 100 {
        err!(
            0,
            VC::InvalidLevel,
            Vec::new(),
            "character level {} is out of range (must be 1..=100)",
            spec.character.level
        );
    }

    let Some(class_info) = graph.class(&spec.character.class) else {
        err!(
            0,
            VC::UnknownClass,
            Vec::new(),
            "class '{}' is unknown or unplayable in PoE 2 v1.0",
            spec.character.class
        );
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
                err!(
                    0,
                    VC::UnknownAscendancy,
                    Vec::new(),
                    "ascendancy '{}' is unknown or unnamed in PoE 2 v1.0",
                    spec.character.ascendancy
                );
                None
            }
            Some(info) if info.class_name != class_info.name => {
                err!(
                    0,
                    VC::AscendancyClassMismatch,
                    Vec::new(),
                    "ascendancy '{}' ({}) belongs to class '{}', not '{}'",
                    info.id,
                    info.name,
                    info.class_name,
                    class_info.name
                );
                None
            }
            Some(info) => Some(info),
        }
    };

    let ctx = TreeCtx {
        graph,
        spec,
        class_name: &class_info.name,
        class_start_id: class_info.start_node_id,
        asc_info,
        items_by_key,
    };
    let rname = |nid: u32| ctx.rname(nid);

    let mut alloc_mode: BTreeMap<u32, u8> = BTreeMap::new();
    let mut conflicting_nodes: BTreeMap<u32, BTreeSet<u8>> = BTreeMap::new();
    let mut duplicate_nodes: BTreeSet<(u32, u8)> = BTreeSet::new();

    for (mode, list) in tree_lists(spec) {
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
        err!(
            0,
            VC::DuplicateNode,
            vec![nid],
            "passive node {nid} appears multiple times in {}",
            weapon_set_label(mode)
        );
    }
    for (nid, modes) in conflicting_nodes {
        let mode_list: Vec<String> = modes.iter().map(|&m| weapon_set_label(m)).collect();
        err!(
            0,
            VC::ConflictingNodeWeaponSet,
            vec![nid],
            "passive node {nid} is assigned to multiple sets: {}",
            mode_list.join(", ")
        );
    }

    let mut valid_alloc: BTreeMap<u32, u8> = BTreeMap::new();
    let mut blighted_in_tree: Vec<u32> = Vec::new();
    for (&nid, &mode) in &alloc_mode {
        let Some(node) = graph.node(nid) else {
            err!(
                0,
                VC::UnknownNode,
                vec![nid],
                "passive node {nid} does not exist in PoE 2 v1.0 tree"
            );
            continue;
        };
        if node.is_blighted {
            blighted_in_tree.push(nid);
            continue;
        }
        if node.is_unallocatable() {
            let kind_desc = if node.is_mastery {
                "mastery (OnlyImage)"
            } else {
                "unallocatable Warband placeholder"
            };
            err!(
                0,
                VC::UnallocatableNode,
                vec![nid],
                "node {nid} ('{}') is a {kind_desc} node and cannot be allocated",
                rname(nid)
            );
            continue;
        }
        if node.is_class_start() && nid != class_info.start_node_id {
            err!(
                0,
                VC::ForeignStartNode,
                vec![nid],
                "node {nid} ('{}') is another class's starting node (expected {} start {})",
                rname(nid),
                class_info.name,
                class_info.start_node_id
            );
            continue;
        }
        if node.is_ascendancy_start {
            if asc_info.is_none_or(|a| nid != a.start_node_id) {
                err!(
                    0,
                    VC::ForeignStartNode,
                    vec![nid],
                    "node {nid} ('{}') is an ascendancy start node that does not match active ascendancy '{}'",
                    rname(nid),
                    spec.character.ascendancy
                );
                continue;
            }
        } else if node.ascendancy_id.is_some()
            && asc_info.is_none_or(|a| !graph.node_belongs_to_ascendancy(node, a))
        {
            err!(
                0,
                VC::WrongAscendancyNode,
                vec![nid],
                "ascendancy node {nid} ('{}', ascendancy={:?}) does not belong to active ascendancy '{}'",
                rname(nid),
                node.ascendancy_id,
                spec.character.ascendancy
            );
            continue;
        }
        valid_alloc.insert(nid, mode);
    }

    for nid in blighted_in_tree {
        err!(
            8,
            VC::ItemGrantedNodeInTree,
            vec![nid],
            "item-granted (isBlighted) node {nid} ('{}') must not appear in passive tree allocations",
            rname(nid)
        );
    }

    let n_dense = graph.dense_len();
    let mut valid_alloc_mode = vec![u8::MAX; n_dense];
    let (mut ws_counts, mut used_by_mode) = ([0u32; 4], [0u32; 4]);
    let (mut asc_alloc_count, mut asc_used, mut free_allocated, mut mc_opts_allocated) =
        (0u32, 0u32, 0u32, 0u32);
    let mut duelist_weapon_masteries = Vec::new();
    for (&nid, &mode) in &valid_alloc {
        let idx = graph.node_idx(nid).expect("validated node");
        valid_alloc_mode[idx as usize] = mode;
        let node = ctx.resolve(nid).unwrap_or_else(|| graph.node_by_idx(idx));
        if mode > 0 && node.is_global_only() {
            let kind = match () {
                _ if node.is_keystone => "keystone",
                _ if node.is_jewel_socket => "jewel socket",
                _ if node.ascendancy_id.is_some() => "ascendancy node",
                _ if node.is_free => "free passive node",
                _ => "start node",
            };
            err!(
                2,
                VC::GlobalNodeInWeaponSet,
                vec![nid],
                "{kind} {nid} ('{}') must be allocated in Weapon Set 0, not Weapon Set {mode}",
                rname(nid)
            );
        }
        if node.is_start_node() {
            continue;
        }
        if node.ascendancy_id.is_some() {
            asc_alloc_count += 1;
        } else if (mode as usize) < 4 {
            ws_counts[mode as usize] += 1;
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
        } else if (mode as usize) < 4 {
            used_by_mode[mode as usize] += 1;
        }
    }

    if !engine_grants.additional_weapon_set {
        let mut ws3_nodes = spec.tree.weapon_set_3.clone();
        ws3_nodes.sort_unstable();
        ws3_nodes.dedup();
        if !ws3_nodes.is_empty() {
            err!(
                4,
                VC::WeaponSet3NotUnlocked,
                ws3_nodes,
                "Weapon Set 3 passives require 'Gain an additional Weapon Set' (AdditionalWeaponSet, e.g. Master at Arms Manifold Master 50042)"
            );
        } else if spec.character.weapon_set == 3 {
            err!(
                4,
                VC::WeaponSet3NotUnlocked,
                Vec::new(),
                "character.weapon_set is 3 without 'Gain an additional Weapon Set' (AdditionalWeaponSet)"
            );
        }
    }

    let mut queue = VecDeque::with_capacity(128);
    let reusable = inferred.filter(|s| s.can_reuse_for_validate);
    let mut owned_state: Option<InferredMainState> = None;
    let state: &InferredMainState = if let Some(inf) = reusable {
        inf
    } else {
        let mut asc_strict = DenseSet::new(n_dense);
        if let Some(asc) = asc_info {
            let mut asc_buf = DenseSet::new(n_dense);
            compute_reachable_asc_strict_dense(
                &ctx,
                asc,
                &valid_alloc_mode,
                &mut queue,
                &mut asc_strict,
                &mut asc_buf,
            );
        }
        let mut entwined_radii = Vec::new();
        for &idx in &asc_strict.members {
            let nid = graph.node_by_idx(idx).skill_id;
            if asc_info.is_none_or(|a| nid != a.start_node_id)
                && let Some(node) = ctx.resolve(nid)
            {
                push_entwined_radius(&mut entwined_radii, node);
            }
        }
        let mut main_roots_idx = build_main_roots(
            graph,
            class_info.start_node_id,
            &engine_grants.alternate_class_start_nodes,
        );
        let (_, reachable_set0_bfs, radius_allocatable) = run_set0_radius_fixpoint(
            &ctx,
            parsed_cache,
            &mut queue,
            &RadiusFixpointOpts {
                reachable_asc: &asc_strict,
                entwined_radii: &entwined_radii,
                has_self_dep: false,
            },
            &mut main_roots_idx,
            None,
            |idx, _| valid_alloc_mode[idx as usize] == 0 && is_main_non_start(graph, idx),
        );
        owned_state.insert(InferredMainState {
            reachable_asc_strict: asc_strict,
            main_roots_idx,
            reachable_set0_bfs,
            radius_allocatable,
            can_reuse_for_validate: false,
            asc_has_any_constraint: false,
        })
    };
    let reachable_asc_ref = &state.reachable_asc_strict;
    let reachable_set0_ref = &state.reachable_set0_bfs;
    let radius_ref = &state.radius_allocatable;
    let main_roots_ref = state.main_roots_idx.as_slice();

    {
        let mut reachable_ws = [DenseSet::new(0), DenseSet::new(0), DenseSet::new(0)];
        for ws_mode in 1u8..=3u8 {
            if ws_counts[ws_mode as usize] > 0 {
                let slot = &mut reachable_ws[(ws_mode - 1) as usize];
                *slot = DenseSet::new(n_dense);
                slot.bfs_into(graph, main_roots_ref, &mut queue, |idx| {
                    let m = valid_alloc_mode[idx as usize];
                    m != u8::MAX
                        && (reachable_set0_ref.contains(idx) || m == ws_mode)
                        && is_main_non_start(graph, idx)
                });
            }
        }

        let mut failed_main: Vec<(u32, u16, u8)> = Vec::new();
        for (&nid, &mode) in &valid_alloc {
            let idx = graph.node_idx(nid).expect("validated node");
            if !is_main_non_start(graph, idx) {
                continue;
            }
            let ok = (mode == 0 && graph.node_by_idx(idx).is_free)
                || radius_ref.contains(idx)
                || match mode {
                    0 => reachable_set0_ref.contains(idx),
                    1..=3 => reachable_ws[(mode - 1) as usize].contains(idx),
                    _ => false,
                };
            if !ok {
                failed_main.push((nid, idx, mode));
            }
        }

        if !failed_main.is_empty() {
            let mut reachable_any_main = DenseSet::new(n_dense);
            reachable_any_main.bfs_into(graph, main_roots_ref, &mut queue, |idx| {
                valid_alloc_mode[idx as usize] != u8::MAX && is_main_non_start(graph, idx)
            });
            let mut disconnected_main = Vec::new();
            let mut ws_path_bad: BTreeMap<u8, Vec<u32>> = BTreeMap::new();
            for (nid, idx, mode) in failed_main {
                if reachable_any_main.contains(idx) {
                    ws_path_bad.entry(mode).or_default().push(nid);
                } else {
                    disconnected_main.push(nid);
                }
            }
            if !disconnected_main.is_empty() {
                let n = disconnected_main.len();
                let (cls, sid) = (&class_info.name, class_info.start_node_id);
                let msg = format!(
                    "{n} main-tree passive(s) are disconnected from {cls} start ({sid}): {disconnected_main:?}"
                );
                push(1, VC::DisconnectedNode, disconnected_main, msg);
            }
            for (mode, bad_ids) in ws_path_bad {
                let n = bad_ids.len();
                let msg = if mode == 0 {
                    format!(
                        "{n} Weapon Set 0 passive(s) cannot reach class start through Set 0 nodes alone (path depends on weapon-set nodes): {bad_ids:?}"
                    )
                } else {
                    format!(
                        "{n} Weapon Set {mode} passive(s) cannot reach class start through Set 0 ∪ Set {mode} nodes (CanPathThroughAllocMode violation): {bad_ids:?}"
                    )
                };
                push(1, VC::WeaponSetPathViolation, bad_ids, msg);
            }
        }
        if let Some(asc) = asc_info
            && asc_alloc_count > 0
        {
            let owned_asc_unconstrained;
            let asc_reach_ref: &DenseSet = if let Some(inf) = reusable
                && !inf.asc_has_any_constraint
            {
                reachable_asc_ref
            } else {
                let mut set = DenseSet::new(n_dense);
                if let Some(start_idx) = graph.node_idx(asc.start_node_id) {
                    set.bfs_into(graph, &[start_idx], &mut queue, |idx| {
                        valid_alloc_mode[idx as usize] != u8::MAX && {
                            let n = graph.node_by_idx(idx);
                            !n.is_ascendancy_start && graph.node_belongs_to_ascendancy(n, asc)
                        }
                    });
                }
                owned_asc_unconstrained = set;
                &owned_asc_unconstrained
            };
            let disconnected_asc: Vec<u32> = valid_alloc
                .keys()
                .copied()
                .filter(|&nid| {
                    let idx = graph.node_idx(nid).expect("validated node");
                    let n = graph.node_by_idx(idx);
                    !n.is_ascendancy_start
                        && graph.node_belongs_to_ascendancy(n, asc)
                        && !asc_reach_ref.contains(idx)
                })
                .collect();
            if !disconnected_asc.is_empty() {
                let n = disconnected_asc.len();
                let msg = format!(
                    "{n} ascendancy passive(s) are disconnected from {} ({}) start ({}): {disconnected_asc:?}",
                    asc.name, asc.id, asc.start_node_id
                );
                push(1, VC::DisconnectedNode, disconnected_asc, msg);
            }
        }
    }

    let [main_set0_used, ws1_used, ws2_used, ws3_used] = used_by_mode;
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

    if total_used > total_cap {
        err!(
            3,
            VC::PassivePointsOverspent,
            Vec::new(),
            "allocated {total_used} passive points (m={main_set0_used} + max_ws={max_ws_used}), exceeding budget {total_cap} ((level {}-1) + Q={q} + E={e})",
            spec.character.level
        );
    }
    for (set_num, used, raw_nodes) in [
        (1u8, ws1_used, &spec.tree.weapon_set_1),
        (2u8, ws2_used, &spec.tree.weapon_set_2),
        (3u8, ws3_used, &spec.tree.weapon_set_3),
    ] {
        if used > ws_cap {
            let mut ids = raw_nodes.clone();
            ids.sort_unstable();
            ids.dedup();
            err!(
                3,
                VC::WeaponSetPointsOverspent,
                ids,
                "Weapon Set {set_num} allocates {used} passives, exceeding cap {ws_cap} (Q={q} + C={c})"
            );
        }
    }
    if engine_grants.strict_ws_pool && main_set0_used > strict_main_cap {
        err!(
            3,
            VC::StrictWsPoolOverspent,
            Vec::new(),
            "strict_ws_pool: allocated {main_set0_used} Weapon Set 0 main-tree passives, exceeding cap {strict_main_cap} (level {}-1 + E={e})",
            spec.character.level
        );
    }
    if asc_used > asc_cap {
        err!(
            5,
            VC::AscendancyPointsOverspent,
            Vec::new(),
            "allocated {asc_used} ascendancy points, exceeding milestone '{}' allowance {asc_cap} (max 8)",
            milestone.name
        );
    }
    let max_wm = if engine_grants.additional_weapon_set {
        3
    } else {
        2
    };
    if duelist_weapon_masteries.len() > max_wm {
        let len = duelist_weapon_masteries.len();
        err!(
            5,
            VC::WeaponMasteryLimitExceeded,
            duelist_weapon_masteries,
            "allocated {len} free Master at Arms Weapon Mastery nodes, exceeding limit of {max_wm} (1 per Weapon Set)"
        );
    }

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
                    Some(req_mode)
                        if req_mode != 0 && !(node_mode > 0 && req_mode == node_mode) =>
                    {
                        ws_incompatible_reqs.push((req_id, req_mode));
                    }
                    Some(_) => {}
                }
            }
            let asc_unmet = node
                .unlock_constraint_ascendancy
                .as_deref()
                .is_some_and(|req_asc| {
                    asc_info.is_none_or(|a| a.id != req_asc && a.base_ascendancy_id != req_asc)
                });
            if !missing_reqs.is_empty() || !ws_incompatible_reqs.is_empty() || asc_unmet {
                let mut parts = Vec::new();
                if !missing_reqs.is_empty() {
                    let desc: Vec<String> = missing_reqs
                        .iter()
                        .map(|&rid| match graph.node(rid) {
                            Some(_) => format!("{rid} ('{}')", rname(rid)),
                            None => rid.to_string(),
                        })
                        .collect();
                    parts.push(format!("missing required node(s) {}", desc.join(", ")));
                }
                if !ws_incompatible_reqs.is_empty() {
                    let desc: Vec<String> = ws_incompatible_reqs
                        .iter()
                        .map(|&(rid, rm)| {
                            format!(
                                "{rid} ('{}' in {}, incompatible with {})",
                                rname(rid),
                                weapon_set_label(rm),
                                weapon_set_label(node_mode)
                            )
                        })
                        .collect();
                    parts.push(format!(
                        "required node(s) in incompatible weapon set: {}",
                        desc.join(", ")
                    ));
                }
                if asc_unmet && let Some(ref req_asc) = node.unlock_constraint_ascendancy {
                    parts.push(format!("requires ascendancy '{req_asc}'"));
                }
                err!(
                    6,
                    VC::UnlockConstraintUnmet,
                    vec![nid],
                    "unlockConstraint unmet for node {nid} ('{}'): {}",
                    rname(nid),
                    parts.join("; ")
                );
            }
        }
        if let Some(VariantRequirement {
            parent_node_id,
            effect_id,
        }) = node.variant_requirement
        {
            let parent_alloc = valid_alloc
                .get(&parent_node_id)
                .copied()
                .is_some_and(|pm| pm == 0 || (node_mode > 0 && pm == node_mode));
            let chosen_eff = spec.tree.variants.get(&parent_node_id).copied();
            if !parent_alloc || chosen_eff != Some(effect_id) {
                let eff_name = graph
                    .skill_override(effect_id)
                    .map_or("?", |o| o.name.as_str());
                err!(
                    6,
                    VC::VariantRequirementUnmet,
                    vec![nid, parent_node_id],
                    "node {nid} ('{}') requires parent variant node {parent_node_id} ('{}') allocated with effect {effect_id} ('{eff_name}') (parent_allocated={parent_alloc}, selected={chosen_eff:?})",
                    rname(nid),
                    rname(parent_node_id)
                );
            }
        }
    }

    let mut attr_choices: BTreeMap<u32, &'static str> = BTreeMap::new();
    let mut conflicting_attrs: BTreeMap<u32, Vec<&'static str>> = BTreeMap::new();
    let other_attr_ids: Vec<u32> = spec.tree.attributes.other.keys().copied().collect();
    for (attr_name, list) in [
        ("Strength", spec.tree.attributes.str.as_slice()),
        ("Dexterity", spec.tree.attributes.dex.as_slice()),
        ("Intelligence", spec.tree.attributes.int.as_slice()),
        ("Other", other_attr_ids.as_slice()),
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
        err!(
            7,
            VC::ConflictingAttributeChoice,
            vec![nid],
            "generic attribute node {nid} has multiple/duplicate attribute assignments: {}",
            attrs.join(", ")
        );
    }
    for (&nid, &attr_name) in &attr_choices {
        let msg = match graph.node(nid) {
            None => Some(format!(
                "attribute override ({attr_name}) references unknown node {nid}"
            )),
            Some(node) if !node.is_generic_attribute => Some(format!(
                "attribute override ({attr_name}) targets node {nid} ('{}') which is not a generic attribute node",
                rname(nid)
            )),
            Some(_) if !valid_alloc.contains_key(&nid) => Some(format!(
                "attribute override ({attr_name}) targets unallocated attribute node {nid} ('{}')",
                rname(nid)
            )),
            Some(_) => None,
        };
        if let Some(message) = msg {
            push(7, VC::InvalidAttributeChoice, vec![nid], message);
        }
    }

    for &nid in valid_alloc.keys() {
        let node = graph.node(nid).expect("validated node");
        if node.is_generic_attribute && !attr_choices.contains_key(&nid) {
            err!(
                7,
                VC::UnassignedAttributeNode,
                vec![nid],
                "allocated generic attribute node {nid} ('{}') has no Strength/Dexterity/Intelligence choice assigned",
                rname(nid)
            );
        }
        if node.is_multiple_choice_variant {
            let valid_ids =
                || -> Vec<u32> { node.variant_effects.iter().map(|e| e.effect_id).collect() };
            match spec.tree.variants.get(&nid) {
                None => err!(
                    7,
                    VC::MissingVariantChoice,
                    vec![nid],
                    "allocated variant node {nid} ('{}') has no effect selected in tree.variants (valid effect IDs: {:?})",
                    rname(nid),
                    valid_ids()
                ),
                Some(&eff_id) if node.variant_effect(eff_id).is_none() => err!(
                    7,
                    VC::InvalidVariantChoice,
                    vec![nid],
                    "variant node {nid} ('{}') has invalid effect ID {eff_id} (valid effect IDs: {:?})",
                    rname(nid),
                    valid_ids()
                ),
                Some(_) => {}
            }
        }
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
                err!(
                    7,
                    VC::MultipleChoiceLimitExceeded,
                    ids,
                    "multiple-choice parent {nid} ('{}') allows at most 1 option allocated, found {}: {:?}",
                    rname(nid),
                    alloc_opts.len(),
                    alloc_opts
                );
            }
        }
        if node.is_multiple_choice_option
            && let Some(parent_id) = node.multiple_choice_parent
            && !valid_alloc.contains_key(&parent_id)
        {
            err!(
                7,
                VC::MultipleChoiceMissingParent,
                vec![nid, parent_id],
                "multiple-choice option {nid} ('{}') requires parent node {parent_id} ('{}') to be allocated",
                rname(nid),
                rname(parent_id)
            );
        }
    }

    for (&nid, &eff_id) in &spec.tree.variants {
        let msg = match graph.node(nid) {
            None => Some(format!(
                "variant override (effect {eff_id}) references unknown node {nid}"
            )),
            Some(n) if !n.is_multiple_choice_variant => Some(format!(
                "variant override (effect {eff_id}) targets node {nid} ('{}') which is not a variant node",
                rname(nid)
            )),
            Some(_) if !valid_alloc.contains_key(&nid) => Some(format!(
                "variant override (effect {eff_id}) targets unallocated variant node {nid} ('{}')",
                rname(nid)
            )),
            Some(_) => None,
        };
        if let Some(m) = msg {
            push(7, VC::InvalidVariantChoice, vec![nid], m);
        }
    }
    let has_blighted_jewel = spec
        .tree
        .jewels
        .keys()
        .any(|&sid| graph.node(sid).is_some_and(|n| n.is_blighted));
    let granted_blighted = if has_blighted_jewel {
        collect_granted_blighted_sockets_dense(
            &ctx,
            parsed_cache,
            reachable_set0_ref,
            reachable_asc_ref,
        )
    } else {
        BTreeSet::new()
    };
    let mut jewel_limits: HashMap<String, u32> = HashMap::new();
    for (&sid, item_key) in &spec.tree.jewels {
        let item_opt = items_by_key.get(item_key.as_str()).copied();
        if item_opt.is_none() {
            push(
                0,
                VC::InvalidJewelSocket,
                vec![sid],
                format!(
                    "jewel socket {sid} references unknown item key '{item_key}' not found in spec.items"
                ),
            );
        }
        let parsed = item_opt.map(|it| get_or_parse_item(parsed_cache, it).clone());
        let nm = || rname(sid);
        let jerr: Option<(u8, String)> = match graph.node(sid) {
            None => Some((
                0,
                format!("jewel '{item_key}' references unknown passive socket node {sid}"),
            )),
            Some(n) if !n.is_jewel_socket => Some((
                0,
                format!(
                    "jewel '{item_key}' references node {sid} ('{}') which is not a jewel socket",
                    nm()
                ),
            )),
            Some(_) if parsed.as_ref().is_some_and(|p| !p.is_jewel_base) => Some((
                0,
                format!(
                    "item '{item_key}' is not a jewel and cannot be socketed in jewel socket {sid} ('{}')",
                    nm()
                ),
            )),
            Some(n) if n.is_blighted => {
                if !granted_blighted.contains(&sid) {
                    Some((
                        8,
                        format!(
                            "jewel '{item_key}' is socketed in ungranted isBlighted jewel socket {sid} ('{}'); requires Voices or Zarokh's Gift grant",
                            nm()
                        ),
                    ))
                } else if n.is_sinister_socket()
                    && parsed.as_ref().is_some_and(|p| p.is_unique_or_relic)
                {
                    Some((
                        8,
                        format!(
                            "unique/relic jewel '{item_key}' cannot be socketed in Sinister Jewel Socket {sid} ('{}')",
                            nm()
                        ),
                    ))
                } else {
                    None
                }
            }
            Some(_) if !valid_alloc.contains_key(&sid) => Some((
                0,
                format!(
                    "jewel '{item_key}' is socketed in unallocated jewel socket {sid} ('{}')",
                    nm()
                ),
            )),
            Some(n)
                if n.is_contain_jewel_socket()
                    && parsed
                        .as_ref()
                        .is_some_and(|p| p.is_unique_or_relic || p.is_non_basic_jewel) =>
            {
                Some((
                    0,
                    format!(
                        "only basic non-unique jewels can be socketed in ascendancy jewel socket {sid} ('{}'), got '{item_key}'",
                        nm()
                    ),
                ))
            }
            Some(_) => None,
        };
        if let Some((rule, m)) = jerr {
            push(rule, VC::InvalidJewelSocket, vec![sid], m);
        } else if let Some(p) = parsed.as_ref()
            && let Some(limit) = p.limit
        {
            let key = if p.is_historic {
                "historic".to_string()
            } else {
                p.title.trim().to_ascii_lowercase()
            };
            let count = jewel_limits.entry(key).or_insert(0);
            *count += 1;
            if *count > limit {
                push(
                    0,
                    VC::InvalidJewelSocket,
                    vec![sid],
                    format!(
                        "jewel '{item_key}' in socket {sid} ('{}') exceeds its 'Limited to: {limit}' cap",
                        nm()
                    ),
                );
            }
        }
    }
    drop(push);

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

fn tree_lists(spec: &BuildSpec) -> [(u8, &[u32]); 4] {
    [
        (0, &spec.tree.nodes),
        (1, &spec.tree.weapon_set_1),
        (2, &spec.tree.weapon_set_2),
        (3, &spec.tree.weapon_set_3),
    ]
}

fn build_main_roots(
    graph: &PassiveGraph,
    class_start_id: u32,
    alt_starts: &BTreeSet<u32>,
) -> Vec<u16> {
    let mut roots = Vec::with_capacity(1 + alt_starts.len());
    if let Some(start_idx) = graph.node_idx(class_start_id) {
        roots.push(start_idx);
    }
    for &alt_start in alt_starts {
        if let Some(alt_idx) = graph.node_idx(alt_start)
            && graph.node_by_idx(alt_idx).is_class_start()
            && !roots.contains(&alt_idx)
        {
            roots.push(alt_idx);
        }
    }
    roots
}

struct RadiusFixpointOpts<'a> {
    reachable_asc: &'a DenseSet,
    entwined_radii: &'a [usize],
    has_self_dep: bool,
}

fn run_set0_radius_fixpoint<'a, 'b>(
    ctx: &TreeCtx<'a>,
    parsed_cache: &mut ParsedItemCache<'a>,
    queue: &mut VecDeque<u16>,
    opts: &RadiusFixpointOpts<'b>,
    main_roots_idx: &mut Vec<u16>,
    mut alt_start_grants: Option<&mut BTreeSet<u32>>,
    set0_ok: impl Fn(u16, &DenseSet) -> bool,
) -> (DenseSet, DenseSet, DenseSet) {
    let graph = ctx.graph;
    let n = graph.dense_len();
    let (mut active, mut bfs, mut next, mut combined, mut radius) = (
        DenseSet::new(n),
        DenseSet::new(n),
        DenseSet::new(n),
        DenseSet::new(n),
        DenseSet::new(n),
    );
    let add_ids = |dst: &mut DenseSet, ids: Vec<u32>, skip_ks: bool| {
        for nid in ids {
            if let Some(idx) = graph.node_idx(nid)
                && (!skip_ks || !graph.node_by_idx(idx).is_keystone)
            {
                dst.insert(idx);
            }
        }
    };
    for _ in 0..8 {
        let (prev_roots, prev_rad) = (main_roots_idx.len(), radius.members.len());
        next.copy_from(&active);
        for _ in 0..if opts.has_self_dep { 8 } else { 1 } {
            combined.bfs_into(graph, main_roots_idx, queue, |idx| set0_ok(idx, &next));
            bfs.copy_from(&combined);
            for &idx in &radius.members {
                if set0_ok(idx, &next) {
                    combined.insert(idx);
                }
            }
            let done = !opts.has_self_dep || combined.members.len() == next.members.len();
            std::mem::swap(&mut next, &mut combined);
            if done {
                break;
            }
        }
        std::mem::swap(&mut active, &mut next);
        if !ctx.spec.tree.jewels.is_empty() {
            for (socket_id, item_key) in
                collect_active_socketed_jewels_dense(ctx, parsed_cache, &active, opts.reachable_asc)
            {
                let Some(parsed) = parsed_cache.get(item_key) else {
                    continue;
                };
                for cls_name in &parsed.alternate_class_starts {
                    if let Some(alt_start) = graph.start_node_for_class_name(cls_name)
                        && let Some(alt_idx) = graph.node_idx(alt_start)
                        && graph.node_by_idx(alt_idx).is_class_start()
                    {
                        if let Some(ref mut granted) = alt_start_grants {
                            granted.insert(alt_start);
                        }
                        if !main_roots_idx.contains(&alt_idx) {
                            main_roots_idx.push(alt_idx);
                        }
                    }
                }
                if let Some(ri) = parsed.radius_index {
                    if parsed.intuitive_leap_like {
                        add_ids(
                            &mut radius,
                            graph.nodes_in_socket_radius(socket_id, ri),
                            false,
                        );
                    }
                    for ks_name in &parsed.from_nothing_keystones {
                        if let Some(ks) = graph.keystone_by_name(ks_name) {
                            add_ids(
                                &mut radius,
                                graph.nodes_in_keystone_radius(ks.skill_id, ri),
                                false,
                            );
                        }
                    }
                }
            }
        }
        let mut keystone_radii = opts.entwined_radii.to_vec();
        for &idx in &active.members {
            if let Some(node) = ctx.resolve(graph.node_by_idx(idx).skill_id) {
                push_entwined_radius(&mut keystone_radii, node);
            }
        }
        if !keystone_radii.is_empty() {
            for &idx in &active.members {
                let node = graph.node_by_idx(idx);
                if node.is_keystone && !node.is_blighted {
                    for &ri in &keystone_radii {
                        add_ids(
                            &mut radius,
                            graph.nodes_in_keystone_radius(node.skill_id, ri),
                            true,
                        );
                    }
                }
            }
        }
        if main_roots_idx.len() == prev_roots && radius.members.len() == prev_rad {
            break;
        }
    }
    (active, bfs, radius)
}

type ParsedItemCache<'a> = HashMap<&'a str, ParsedItemTreeEffects>;

fn get_or_parse_item<'a, 'b>(
    cache: &'b mut ParsedItemCache<'a>,
    item: &'a ItemSpec,
) -> &'b ParsedItemTreeEffects {
    cache
        .entry(item.key.as_str())
        .or_insert_with(|| parse_item_tree_effects(item))
}

struct DenseSet {
    bits: Vec<u64>,
    members: Vec<u16>,
}

impl DenseSet {
    fn new(n: usize) -> Self {
        Self {
            bits: vec![0u64; n.div_ceil(64)],
            members: Vec::new(),
        }
    }
    #[inline]
    fn contains(&self, idx: u16) -> bool {
        let i = idx as usize;
        self.bits
            .get(i >> 6)
            .is_some_and(|w| (w & (1u64 << (i & 63))) != 0)
    }
    #[inline]
    fn insert(&mut self, idx: u16) -> bool {
        let i = idx as usize;
        let mask = 1u64 << (i & 63);
        let word = &mut self.bits[i >> 6];
        if (*word & mask) != 0 {
            return false;
        }
        *word |= mask;
        self.members.push(idx);
        true
    }
    fn clear(&mut self) {
        for &idx in &self.members {
            let i = idx as usize;
            self.bits[i >> 6] &= !(1u64 << (i & 63));
        }
        self.members.clear();
    }
    fn copy_from(&mut self, other: &Self) {
        self.clear();
        for &idx in &other.members {
            self.insert(idx);
        }
    }
    fn bfs_into<F: Fn(u16) -> bool>(
        &mut self,
        g: &PassiveGraph,
        roots: &[u16],
        q: &mut VecDeque<u16>,
        ok: F,
    ) {
        self.clear();
        q.clear();
        for &r in roots {
            if self.insert(r) {
                q.push_back(r);
            }
        }
        while let Some(curr) = q.pop_front() {
            for &nbr in g.neighbor_indices(curr) {
                if !self.contains(nbr) && ok(nbr) {
                    self.insert(nbr);
                    q.push_back(nbr);
                }
            }
        }
    }
}

fn weapon_set_label(mode: u8) -> String {
    if mode == 0 {
        "Weapon Set 0 (tree.nodes)".to_string()
    } else {
        format!("Weapon Set {mode}")
    }
}

fn compute_reachable_asc_strict_dense(
    ctx: &TreeCtx<'_>,
    asc: &AscendancyTreeInfo,
    valid_alloc_mode: &[u8],
    queue: &mut VecDeque<u16>,
    out: &mut DenseSet,
    next_buf: &mut DenseSet,
) -> bool {
    out.clear();
    let graph = ctx.graph;
    let Some(start_idx) = graph.node_idx(asc.start_node_id) else {
        return false;
    };
    out.insert(start_idx);
    let (mut has_self_dep, mut has_any_constraint) = (false, false);
    for &nid in graph.ascendancy_nodes(&asc.id) {
        if let Some(idx) = graph.node_idx(nid)
            && valid_alloc_mode[idx as usize] == 0
        {
            let n = graph.node_by_idx(idx);
            if !n.unlock_constraint_nodes.is_empty()
                || n.variant_requirement.is_some()
                || n.is_multiple_choice_option
            {
                (has_self_dep, has_any_constraint) = (true, true);
                break;
            }
            has_any_constraint |= n.unlock_constraint_ascendancy.is_some();
        }
    }
    for _ in 0..if has_self_dep { 8 } else { 1 } {
        next_buf.bfs_into(graph, &[start_idx], queue, |idx| {
            if valid_alloc_mode[idx as usize] != 0 {
                return false;
            }
            let n = graph.node_by_idx(idx);
            let in_out = |id| graph.node_idx(id).is_some_and(|i| out.contains(i));
            !n.is_unallocatable()
                && !n.is_blighted
                && !n.is_ascendancy_start
                && graph.node_belongs_to_ascendancy(n, asc)
                && n.unlock_constraint_ascendancy
                    .as_deref()
                    .is_none_or(|r| r == asc.id || r == asc.base_ascendancy_id)
                && n.unlock_constraint_nodes
                    .iter()
                    .all(|&req| req == asc.start_node_id || in_out(req))
                && n.variant_requirement.is_none_or(|vr| {
                    in_out(vr.parent_node_id)
                        && ctx.spec.tree.variants.get(&vr.parent_node_id) == Some(&vr.effect_id)
                })
                && (!n.is_multiple_choice_option || n.multiple_choice_parent.is_none_or(in_out))
        });
        let converged = !has_self_dep || next_buf.members.len() == out.members.len();
        std::mem::swap(out, next_buf);
        if converged {
            break;
        }
    }
    has_any_constraint
}

fn node_constraints_met_dense(
    ctx: &TreeCtx<'_>,
    node: &PassiveNode,
    reachable_asc: &DenseSet,
    reachable_set0: &DenseSet,
    reachable_ws: Option<&DenseSet>,
) -> bool {
    if node
        .unlock_constraint_ascendancy
        .as_deref()
        .is_some_and(|r| {
            ctx.asc_info
                .is_none_or(|a| a.id != r && a.base_ascendancy_id != r)
        })
    {
        return false;
    }
    for &req_id in &node.unlock_constraint_nodes {
        let ok = req_id == ctx.class_start_id
            || ctx.asc_info.is_some_and(|a| req_id == a.start_node_id)
            || ctx.graph.node_idx(req_id).is_some_and(|ri| {
                reachable_asc.contains(ri)
                    || reachable_set0.contains(ri)
                    || reachable_ws.is_some_and(|ws| ws.contains(ri))
            });
        if !ok {
            return false;
        }
    }
    node.variant_requirement.is_none_or(|vr| {
        ctx.graph
            .node_idx(vr.parent_node_id)
            .is_some_and(|pi| reachable_asc.contains(pi))
            && ctx.spec.tree.variants.get(&vr.parent_node_id) == Some(&vr.effect_id)
    })
}

fn collect_active_socketed_jewels_dense<'a>(
    ctx: &TreeCtx<'a>,
    parsed_cache: &mut ParsedItemCache<'a>,
    reachable_set0: &DenseSet,
    reachable_asc: &DenseSet,
) -> Vec<(u32, &'a str)> {
    let mut out = Vec::new();
    let mut jewel_limits: HashMap<String, u32> = HashMap::new();
    let mut blighted_candidates: Vec<(u32, &'a ItemSpec, bool)> = Vec::new();
    let mut accept_limit = |parsed: &ParsedItemTreeEffects| -> bool {
        if let Some(limit) = parsed.limit {
            let key = if parsed.is_historic {
                "historic".to_string()
            } else {
                parsed.title.trim().to_ascii_lowercase()
            };
            let count = jewel_limits.entry(key).or_insert(0);
            if *count >= limit {
                return false;
            }
            *count += 1;
        }
        true
    };
    for (&socket_id, item_key) in &ctx.spec.tree.jewels {
        let Some(sidx) = ctx.graph.node_idx(socket_id) else {
            continue;
        };
        let snode = ctx.graph.node_by_idx(sidx);
        let Some(item) = snode
            .is_jewel_socket
            .then(|| ctx.items_by_key.get(item_key.as_str()).copied())
            .flatten()
        else {
            continue;
        };
        if snode.is_blighted {
            blighted_candidates.push((socket_id, item, snode.is_sinister_socket()));
            continue;
        }
        let contain = snode.is_contain_jewel_socket();
        if !(if contain {
            reachable_asc
        } else {
            reachable_set0
        })
        .contains(sidx)
        {
            continue;
        }
        let parsed = get_or_parse_item(parsed_cache, item);
        if parsed.is_jewel_base
            && !(contain && (parsed.is_unique_or_relic || parsed.is_non_basic_jewel))
            && accept_limit(parsed)
        {
            out.push((socket_id, item.key.as_str()));
        }
    }
    if !blighted_candidates.is_empty() {
        let granted = collect_granted_blighted_from_sources(ctx, parsed_cache, &out);
        for (socket_id, item, is_sinister) in blighted_candidates {
            if !granted.contains(&socket_id) {
                continue;
            }
            let parsed = get_or_parse_item(parsed_cache, item);
            if parsed.is_jewel_base
                && !(is_sinister && parsed.is_unique_or_relic)
                && accept_limit(parsed)
            {
                out.push((socket_id, item.key.as_str()));
            }
        }
    }
    out
}

fn collect_granted_blighted_from_sources<'a>(
    ctx: &TreeCtx<'a>,
    parsed_cache: &mut ParsedItemCache<'a>,
    active_non_blighted: &[(u32, &'a str)],
) -> BTreeSet<u32> {
    let mut granted = BTreeSet::new();
    let mut apply = |parsed: &ParsedItemTreeEffects| {
        if parsed.voices_sinister_sockets > 0 {
            granted.extend(
                ctx.graph
                    .voices_sinister_socket_ids(parsed.voices_sinister_sockets),
            );
        }
        for name in &parsed.allocated_passive_names {
            if let Some(sid) = ctx.graph.blighted_socket_by_name(name) {
                granted.insert(sid);
            }
        }
    };
    for item in &ctx.spec.items {
        if item.slot.as_deref().is_some_and(|s| !s.trim().is_empty()) {
            apply(get_or_parse_item(parsed_cache, item));
        }
    }
    for (_, key) in active_non_blighted {
        if let Some(parsed) = parsed_cache.get(key) {
            apply(parsed);
        }
    }
    granted
}

fn collect_granted_blighted_sockets_dense<'a>(
    ctx: &TreeCtx<'a>,
    parsed_cache: &mut ParsedItemCache<'a>,
    reachable_set0: &DenseSet,
    reachable_asc: &DenseSet,
) -> BTreeSet<u32> {
    let active =
        collect_active_socketed_jewels_dense(ctx, parsed_cache, reachable_set0, reachable_asc);
    collect_granted_blighted_from_sources(ctx, parsed_cache, &active)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorkspacePaths;

    #[test]
    fn validate_tree_inferred_matches_separate_calls() {
        let ws = WorkspacePaths::discover(None).expect("ws");
        let graph = PassiveGraph::load_from_workspace(&ws).unwrap();
        let milestone = MilestoneContext::endgame();
        let start = graph.class("Witch").expect("Witch").start_node_id;
        let n1 = graph.neighbors(start)[0];
        let n2 = *graph.neighbors(n1).iter().find(|&&id| id != start).unwrap();
        let base = BuildSpec::from_toml_str(&format!(
            "schema_version = 1\n[meta]\nname = \"t\"\n[character]\nclass = \"Witch\"\nlevel = 90\n[tree]\nnodes = [{n1}, {n2}]\n"
        ))
        .unwrap();
        let mut conflicted = base.clone();
        conflicted.tree.weapon_set_1.push(n1);
        for spec in [&base, &conflicted] {
            for strict in [false, true] {
                let g_sep = EngineTreeGrants::infer_from_tree_with_strict(&graph, spec, strict);
                let r_sep = validate_tree(&graph, spec, &milestone, &g_sep);
                let (g_comb, r_comb) = validate_tree_inferred(&graph, spec, &milestone, strict);
                assert_eq!((g_comb, r_comb), (g_sep, r_sep));
            }
        }
    }
}
