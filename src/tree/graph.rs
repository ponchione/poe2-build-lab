use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::config::WorkspacePaths;
use crate::db::skilltree_data_path;
use crate::ingest::clean_skilltree_stat_text;

/// A selectable option on an `isMultipleChoiceVariant` passive node (e.g. `The Grand Heist`,
/// `Lessons in War`, `Path Seeker`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariantEffect {
    pub effect_id: u32,
    pub name: String,
    pub stats: Vec<String>,
    pub clean_stats: Vec<String>,
    pub granted_passive_points: u32,
    pub alternate_class_starts: Vec<String>,
}

/// Requirement that a parent `isMultipleChoiceVariant` node is allocated with a specific
/// `effect_id` (derived from `unlockConstraint.nodes` entries pointing to a variant effect ID,
/// mirroring PoB2's `node.variantRequirement`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariantRequirement {
    pub parent_node_id: u32,
    pub effect_id: u32,
}

/// Content record from `data.json`'s `skillOverrides` table used for class/ascendancy
/// `overridePairs` replacement and variant effect metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillOverride {
    pub skill_id: u32,
    pub string_id: String,
    pub name: String,
    pub ascendancy_id: Option<String>,
    pub is_notable: Option<bool>,
    pub is_multiple_choice_option: Option<bool>,
    pub granted_passive_points: Option<u32>,
    pub stats: Vec<String>,
    pub clean_stats: Vec<String>,
    pub grants_additional_weapon_set: bool,
    pub alternate_class_starts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocate_from_keystone_radius_index: Option<usize>,
}

/// A single real passive tree node in PoE 2 v1.0 (`data.json`), matching PoB2 `spec.nodes`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PassiveNode {
    pub skill_id: u32,
    pub string_id: String,
    pub name: String,
    pub ascendancy_id: Option<String>,
    pub class_start_indices: Vec<u32>,
    pub is_ascendancy_start: bool,
    pub is_notable: bool,
    pub is_keystone: bool,
    pub is_jewel_socket: bool,
    pub is_mastery: bool,
    pub is_generic_attribute: bool,
    pub is_blighted: bool,
    pub is_free: bool,
    pub is_multiple_choice: bool,
    pub is_multiple_choice_option: bool,
    pub multiple_choice_parent: Option<u32>,
    pub is_multiple_choice_variant: bool,
    pub variant_effects: Vec<VariantEffect>,
    /// Required passive node IDs from `unlockConstraint.nodes` that refer to real passive nodes.
    pub unlock_constraint_nodes: Vec<u32>,
    /// Optional ascendancy internal ID from `unlockConstraint.ascendancy`.
    pub unlock_constraint_ascendancy: Option<String>,
    /// Derived from `unlockConstraint.nodes` entries pointing to a variant effect ID
    /// (e.g. Master at Arms `Lessons in War` Redblade/Mutewind/Brinerot sub-branches).
    pub variant_requirement: Option<VariantRequirement>,
    /// True for unallocatable blank placeholder notables (e.g. `AscendancyDuelist1BlankNotable*`)
    /// which PoB2 marks with `variantRequirement.effectId == nil` and unconditionally deallocates.
    pub is_blank_placeholder: bool,
    /// `grantedPassivePoints` (positive extra passive skill points granted, e.g. +1 or +4).
    pub granted_passive_points: u32,
    /// `weaponPassivePointsGranted` (e.g. 100 on Witchhunter Weapon Master, 6 on Manifold Master).
    pub weapon_passive_points_granted: u32,
    /// `passivePointsGranted` (signed, e.g. -100 or -6 when converting passive points to WS points).
    pub passive_points_granted: i32,
    pub stats: Vec<String>,
    pub clean_stats: Vec<String>,
    pub recipe: Vec<String>,
    /// True when stat text grants `AdditionalWeaponSet` (e.g. Manifold Master 50042).
    pub grants_additional_weapon_set: bool,
    /// Class names whose starting point this node unlocks (`AlternateClassStart`).
    pub alternate_class_starts: Vec<String>,
    /// PoB2 1-based jewel radius index granted by `AllocateFromNodeRadius` for Keystones
    /// (e.g. Oracle `Entwined Realities` 32905 -> `Some(2)` for Medium radius).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocate_from_keystone_radius_index: Option<usize>,
    pub x: Option<f64>,
    pub y: Option<f64>,
}

impl PassiveNode {
    pub fn is_class_start(&self) -> bool {
        !self.class_start_indices.is_empty()
    }

    pub fn is_start_node(&self) -> bool {
        self.is_class_start() || self.is_ascendancy_start
    }

    /// True if PoB2 / PoE 2 requires this node to always be in Weapon Set 0 (§6.4 Rule 2,
    /// `PassiveSpec.lua:1113-1118`): keystones, jewel sockets (including `containJewelSocket`),
    /// ascendancy nodes, and start nodes.
    pub fn is_global_only(&self) -> bool {
        self.is_keystone
            || self.is_jewel_socket
            || self.ascendancy_id.is_some()
            || self.is_start_node()
    }

    /// True if this node is never allocatable in the passive tree graph (mastery `OnlyImage`
    /// decoration or blank Warband placeholder).
    pub fn is_unallocatable(&self) -> bool {
        self.is_mastery || self.is_blank_placeholder
    }

    /// True for `isBlighted` Sinister Jewel Sockets (`Voices` slots 1..5 and `Zarokh's Gift`),
    /// matching PoB2 `passivetree_ggg.lua:300` (`node.isJewelSocket and node.isBlighted`).
    pub fn is_sinister_socket(&self) -> bool {
        self.is_jewel_socket && self.is_blighted && self.ascendancy_id.is_none()
    }

    /// True for ascendancy-embedded jewel sockets such as Lich `Crystalline Phylactery` (17788),
    /// matching PoB2 `passivetree_ggg.lua:283` (`containJewelSocket`).
    pub fn is_contain_jewel_socket(&self) -> bool {
        self.is_jewel_socket && self.ascendancy_id.is_some()
    }

    /// True for ordinary main-tree jewel sockets that compute `nodesInRadius` in PoB2
    /// (`PassiveTree.lua:374`: `not socket.containJewelSocket and not socket.noRadius`).
    pub fn has_jewel_radius(&self) -> bool {
        self.is_jewel_socket && !self.is_sinister_socket() && !self.is_contain_jewel_socket()
    }

    /// Returns true if `effect_id` is a valid variant selection for this node.
    pub fn variant_effect(&self, effect_id: u32) -> Option<&VariantEffect> {
        self.variant_effects
            .iter()
            .find(|eff| eff.effect_id == effect_id)
    }

    /// Returns a clone of this node with `override_data` applied as content replacement,
    /// preserving graph identity (`skill_id`), coordinates, start flags, and edges.
    fn with_override(&self, ov: &SkillOverride, forced_ascendancy: Option<&str>) -> Self {
        let mut out = self.clone();
        if !ov.string_id.is_empty() {
            out.string_id = ov.string_id.clone();
        }
        if !ov.name.is_empty() {
            out.name = ov.name.clone();
        }
        if let Some(ref aid) = ov.ascendancy_id {
            out.ascendancy_id = Some(aid.clone());
        } else if let Some(aid) = forced_ascendancy {
            out.ascendancy_id = Some(aid.to_string());
        }
        if let Some(is_notable) = ov.is_notable {
            out.is_notable = is_notable;
        }
        if let Some(is_mco) = ov.is_multiple_choice_option {
            out.is_multiple_choice_option = is_mco;
        }
        if let Some(gp) = ov.granted_passive_points {
            out.granted_passive_points = gp;
        }
        if !ov.stats.is_empty() {
            out.stats = ov.stats.clone();
            out.clean_stats = ov.clean_stats.clone();
            out.grants_additional_weapon_set = ov.grants_additional_weapon_set;
            out.alternate_class_starts = ov.alternate_class_starts.clone();
            out.allocate_from_keystone_radius_index = ov.allocate_from_keystone_radius_index;
        }
        out
    }
}

/// Playable PoE 2 v1.0 class metadata derived from `data.json` (classes with ≥1 named ascendancy).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassTreeInfo {
    pub name: String,
    /// 0-based index in `data.json` `classes` array (equals PoB2 `integerId` / `classInternalId`).
    pub integer_id: u32,
    pub start_node_id: u32,
    pub base_str: u32,
    pub base_dex: u32,
    pub base_int: u32,
    /// Named ascendancy internal IDs belonging to this class.
    pub ascendancies: Vec<String>,
    /// Target real passive node ID -> `skillOverrides` skill ID.
    pub override_pairs: BTreeMap<u32, u32>,
}

/// Named PoE 2 v1.0 ascendancy metadata derived from `data.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AscendancyTreeInfo {
    /// GGG internal ID (e.g. `"Shadow1"`, `"Duelist1"`, `"Witch3b"`).
    pub id: String,
    /// Display name (e.g. `"Assassin"`, `"Master at Arms"`, `"Abyssal Lich"`).
    pub name: String,
    pub class_name: String,
    pub start_node_id: u32,
    /// Base ascendancy ID whose passive nodes form this ascendancy's subgraph
    /// (equals `id` for 26 ascendancies, and `"Witch3"` for `"Witch3b"` / Abyssal Lich).
    pub base_ascendancy_id: String,
    /// Target real passive node ID -> `skillOverrides` skill ID.
    pub override_pairs: BTreeMap<u32, u32>,
}

/// Summary statistics for a loaded [`PassiveGraph`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphStats {
    pub total_nodes: usize,
    pub total_edges: usize,
    pub playable_classes: usize,
    pub named_ascendancies: usize,
    pub notables: usize,
    pub keystones: usize,
    pub jewel_sockets: usize,
    pub masteries: usize,
    pub generic_attributes: usize,
    pub blighted: usize,
    pub free_nodes: usize,
    pub multiple_choice_parents: usize,
    pub multiple_choice_options: usize,
    pub variant_nodes: usize,
    pub unlock_constraint_nodes: usize,
    pub variant_requirement_nodes: usize,
    pub blank_placeholders: usize,
}

/// Cleaned PoE 2 v1.0 passive tree graph built from `vendor/poe2-skilltree-export/data.json`
/// (§2.3, §6.4).
///
/// Invariants at the locked 1.0 pin:
/// - `nodes` holds all 5,422 real nodes (dropping `root` and the 170 null-id placeholders),
///   matching PoB2's `spec.nodes` 1:1.
/// - `edges` / `adjacency` holds the 5,695 cleaned symmetric undirected edges (dropping mastery
///   edges and self-loop 35653), matching PoB2's `spec.nodes[*].linked` 1:1.
/// - `classes` keeps only the 10 playable classes with ≥1 named ascendancy; `ascendancies` keeps
///   only the 27 named ascendancies.
#[derive(Debug, Clone)]
pub struct PassiveGraph {
    nodes: BTreeMap<u32, PassiveNode>,
    edges: Vec<(u32, u32)>,
    adjacency: HashMap<u32, Vec<u32>>,
    classes: BTreeMap<String, ClassTreeInfo>,
    ascendancies: BTreeMap<String, AscendancyTreeInfo>,
    skill_overrides: HashMap<u32, SkillOverride>,
    /// Maps each `isMultipleChoice` parent node ID to its sorted child `isMultipleChoiceOption` IDs.
    multiple_choice_children: HashMap<u32, Vec<u32>>,
    /// Maps class name (including unplayable names referenced by `AlternateClassStart`) -> start node ID.
    all_class_start_nodes: HashMap<String, u32>,
    /// PoB2 orbit-derived node coordinates (`PassiveTree.lua:572-577`), used for exact
    /// `nodesInRadius` parity with PoB2 (`From Nothing`, `Controlled Metamorphosis`, `Entwined Realities`).
    pob_positions: HashMap<u32, (f64, f64)>,
    /// Lowercased keystone name -> passive node ID (non-blighted keystones).
    keystones_by_lower_name: HashMap<String, u32>,
    /// Ordered `Voices` Sinister Jewel Socket node IDs (`voices_jewel_slot1..5`, `PassiveSpec.lua:1261-1267`).
    voices_sinister_sockets: Vec<u32>,
    /// Lowercased blighted jewel socket name -> passive node ID (e.g. `"zarokh's gift"` -> 11184).
    blighted_sockets_by_lower_name: HashMap<String, u32>,
}

impl PassiveGraph {
    /// Load the 1.0 passive tree graph from `vendor/poe2-skilltree-export/data.json` inside `paths`.
    pub fn load_from_workspace(paths: &WorkspacePaths) -> Result<Self> {
        Self::load_from_data_json(&skilltree_data_path(paths))
    }

    /// Load and clean the passive tree graph from a GGG `data.json` file.
    pub fn load_from_data_json(path: &Path) -> Result<Self> {
        let bytes = fs::read(path)
            .with_context(|| format!("failed to read passive tree data {}", path.display()))?;
        Self::from_data_json_bytes(&bytes)
            .with_context(|| format!("failed to parse passive tree data {}", path.display()))
    }

    /// Parse a cleaned passive tree graph from raw `data.json` bytes.
    pub fn from_data_json_bytes(bytes: &[u8]) -> Result<Self> {
        let raw: RawSkilltreeExport = serde_json::from_slice(bytes)?;
        Self::from_raw_export(raw)
    }

    fn from_raw_export(raw: RawSkilltreeExport) -> Result<Self> {
        // 1. Parse `skillOverrides` first so variantEffects & overridePairs can reference them.
        let mut skill_overrides: HashMap<u32, SkillOverride> =
            HashMap::with_capacity(raw.skill_overrides.len());
        for (key, val) in &raw.skill_overrides {
            let Some(obj) = val.as_object() else {
                continue;
            };
            let skill_id: u32 = key
                .parse()
                .with_context(|| format!("non-numeric skillOverrides key '{key}'"))?;
            let stats = extract_raw_stats(obj);
            let clean_stats: Vec<String> = stats
                .iter()
                .map(|s| clean_skilltree_stat_text(s))
                .collect();
            let grants_additional_weapon_set = has_additional_weapon_set_stat(&clean_stats);
            let alternate_class_starts = extract_alternate_class_starts(&clean_stats);
            let allocate_from_keystone_radius_index =
                extract_allocate_from_keystone_radius(&clean_stats);
            skill_overrides.insert(
                skill_id,
                SkillOverride {
                    skill_id,
                    string_id: json_str(obj, "id").unwrap_or_default(),
                    name: json_str(obj, "name").unwrap_or_default(),
                    ascendancy_id: json_str(obj, "ascendancyId"),
                    is_notable: obj.get("isNotable").and_then(JsonValue::as_bool),
                    is_multiple_choice_option: obj
                        .get("isMultipleChoiceOption")
                        .and_then(JsonValue::as_bool),
                    granted_passive_points: json_u32(obj, "grantedPassivePoints"),
                    stats,
                    clean_stats,
                    grants_additional_weapon_set,
                    alternate_class_starts,
                    allocate_from_keystone_radius_index,
                },
            );
        }

        // 2. Collect all 5,422 real nodes (drop `"root"` and null-id placeholders).
        let mut raw_real: BTreeMap<u32, &JsonMap<String, JsonValue>> = BTreeMap::new();
        for (key, val) in &raw.nodes {
            if key == "root" {
                continue;
            }
            let Some(obj) = val.as_object() else {
                continue;
            };
            if obj.get("id").is_none_or(JsonValue::is_null) {
                continue;
            }
            let skill_id: u32 = key
                .parse()
                .with_context(|| format!("non-numeric real passive node key '{key}'"))?;
            raw_real.insert(skill_id, obj);
        }

        // 3. Map every `variantEffects[].effect` -> owning `isMultipleChoiceVariant` node ID,
        //    so `unlockConstraint.nodes` entries pointing to variant effect IDs (e.g. Duelist1
        //    Lessons in War 19007/19993/20051) resolve cleanly into `variant_requirement`.
        let mut variant_effect_owner: HashMap<u32, u32> = HashMap::new();
        for (&skill_id, obj) in &raw_real {
            if json_bool(obj, "isMultipleChoiceVariant")
                && let Some(arr) = obj.get("variantEffects").and_then(JsonValue::as_array)
            {
                for eff in arr {
                    if let Some(eff_id) = eff.get("effect").and_then(json_value_as_u32) {
                        variant_effect_owner.insert(eff_id, skill_id);
                    }
                }
            }
        }

        // 4. Construct typed `PassiveNode` records + lookup tables for starts & multiple choices.
        let mut nodes: BTreeMap<u32, PassiveNode> = BTreeMap::new();
        let mut class_index_to_start: HashMap<u32, u32> = HashMap::new();
        let mut asc_id_to_start: HashMap<String, u32> = HashMap::new();
        let mut multiple_choice_children: HashMap<u32, Vec<u32>> = HashMap::new();

        for (&skill_id, obj) in &raw_real {
            let string_id = json_str(obj, "id").unwrap_or_default();
            let name = json_str(obj, "name").unwrap_or_default();
            let ascendancy_id = json_str(obj, "ascendancyId");
            let class_start_indices = extract_class_start_indices(obj);
            for &idx in &class_start_indices {
                class_index_to_start.insert(idx, skill_id);
            }
            let is_ascendancy_start = json_bool(obj, "isAscendancyStart");
            if is_ascendancy_start && let Some(ref aid) = ascendancy_id {
                asc_id_to_start.insert(aid.clone(), skill_id);
            }

            let is_multiple_choice = json_bool(obj, "isMultipleChoice");
            let is_multiple_choice_option = json_bool(obj, "isMultipleChoiceOption");
            let multiple_choice_parent = json_u32(obj, "multipleChoiceParent");
            if is_multiple_choice_option && let Some(parent_id) = multiple_choice_parent {
                multiple_choice_children
                    .entry(parent_id)
                    .or_default()
                    .push(skill_id);
            }

            let is_multiple_choice_variant = json_bool(obj, "isMultipleChoiceVariant");
            let mut variant_effects = Vec::new();
            if is_multiple_choice_variant
                && let Some(arr) = obj.get("variantEffects").and_then(JsonValue::as_array)
            {
                for eff in arr {
                    let Some(eff_id) = eff.get("effect").and_then(json_value_as_u32) else {
                        continue;
                    };
                    let ov = skill_overrides.get(&eff_id);
                    let stats: Vec<String> = eff
                        .get("stats")
                        .and_then(JsonValue::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(JsonValue::as_str)
                                .map(ToString::to_string)
                                .collect()
                        })
                        .unwrap_or_else(|| ov.map(|o| o.stats.clone()).unwrap_or_default());
                    let clean_stats: Vec<String> = stats
                        .iter()
                        .map(|s| clean_skilltree_stat_text(s))
                        .collect();
                    let alt_starts = ov
                        .map(|o| o.alternate_class_starts.clone())
                        .filter(|v| !v.is_empty())
                        .unwrap_or_else(|| extract_alternate_class_starts(&clean_stats));
                    variant_effects.push(VariantEffect {
                        effect_id: eff_id,
                        name: ov.map(|o| o.name.clone()).unwrap_or_default(),
                        stats,
                        clean_stats,
                        granted_passive_points: ov
                            .and_then(|o| o.granted_passive_points)
                            .unwrap_or(0),
                        alternate_class_starts: alt_starts,
                    });
                }
            }

            let mut unlock_constraint_nodes = Vec::new();
            let mut unlock_constraint_ascendancy = None;
            let mut variant_requirement = None;
            if let Some(uc_obj) = obj.get("unlockConstraint").and_then(JsonValue::as_object) {
                unlock_constraint_ascendancy = json_str(uc_obj, "ascendancy");
                if let Some(req_arr) = uc_obj.get("nodes").and_then(JsonValue::as_array) {
                    for req_val in req_arr {
                        if let Some(req_id) = json_value_as_u32(req_val) {
                            if !raw_real.contains_key(&req_id)
                                && let Some(&parent_node_id) = variant_effect_owner.get(&req_id)
                            {
                                variant_requirement = Some(VariantRequirement {
                                    parent_node_id,
                                    effect_id: req_id,
                                });
                            } else {
                                unlock_constraint_nodes.push(req_id);
                            }
                        }
                    }
                }
            }

            let stats = extract_raw_stats(obj);
            let clean_stats: Vec<String> = stats
                .iter()
                .map(|s| clean_skilltree_stat_text(s))
                .collect();

            // PoB2 marks blank Warband placeholder notables with `variantRequirement.effectId == nil`
            // and unconditionally deallocates them (`PassiveSpec.lua:1609`).
            let is_blank_placeholder = string_id.contains("BlankNotable")
                || clean_stats
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case("Select a Warband to reveal new Passive Skills"));

            let recipe = obj
                .get("recipe")
                .and_then(JsonValue::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(JsonValue::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();

            let grants_additional_weapon_set = has_additional_weapon_set_stat(&clean_stats);
            let alternate_class_starts = extract_alternate_class_starts(&clean_stats);
            let allocate_from_keystone_radius_index =
                extract_allocate_from_keystone_radius(&clean_stats);

            nodes.insert(
                skill_id,
                PassiveNode {
                    skill_id,
                    string_id,
                    name,
                    ascendancy_id,
                    class_start_indices,
                    is_ascendancy_start,
                    is_notable: json_bool(obj, "isNotable"),
                    is_keystone: json_bool(obj, "isKeystone"),
                    is_jewel_socket: json_bool(obj, "isJewelSocket"),
                    is_mastery: json_bool(obj, "isMastery"),
                    is_generic_attribute: json_bool(obj, "isGenericAttribute"),
                    is_blighted: json_bool(obj, "isBlighted"),
                    is_free: json_bool(obj, "isFree"),
                    is_multiple_choice,
                    is_multiple_choice_option,
                    multiple_choice_parent,
                    is_multiple_choice_variant,
                    variant_effects,
                    unlock_constraint_nodes,
                    unlock_constraint_ascendancy,
                    variant_requirement,
                    is_blank_placeholder,
                    granted_passive_points: json_u32(obj, "grantedPassivePoints").unwrap_or(0),
                    weapon_passive_points_granted: json_u32(obj, "weaponPassivePointsGranted")
                        .unwrap_or(0),
                    passive_points_granted: json_i32(obj, "passivePointsGranted").unwrap_or(0),
                    stats,
                    clean_stats,
                    recipe,
                    grants_additional_weapon_set,
                    alternate_class_starts,
                    allocate_from_keystone_radius_index,
                    x: obj.get("x").and_then(JsonValue::as_f64),
                    y: obj.get("y").and_then(JsonValue::as_f64),
                },
            );
        }

        for children in multiple_choice_children.values_mut() {
            children.sort_unstable();
            children.dedup();
        }

        // 5. Build cleaned symmetric undirected edge set (drop mastery edges and self-loops).
        let mut edge_set: BTreeSet<(u32, u32)> = BTreeSet::new();
        for (&u, obj) in &raw_real {
            if nodes[&u].is_mastery {
                continue;
            }
            for field in ["in", "out"] {
                if let Some(arr) = obj.get(field).and_then(JsonValue::as_array) {
                    for target_val in arr {
                        if let Some(v) = json_value_as_u32(target_val)
                            && v != u
                            && let Some(other) = nodes.get(&v)
                            && !other.is_mastery
                        {
                            edge_set.insert((u.min(v), u.max(v)));
                        }
                    }
                }
            }
        }

        let edges: Vec<(u32, u32)> = edge_set.into_iter().collect();
        let mut adjacency: HashMap<u32, Vec<u32>> = HashMap::with_capacity(nodes.len());
        for &id in nodes.keys() {
            adjacency.insert(id, Vec::new());
        }
        for &(a, b) in &edges {
            adjacency.entry(a).or_default().push(b);
            adjacency.entry(b).or_default().push(a);
        }
        for nbrs in adjacency.values_mut() {
            nbrs.sort_unstable();
            nbrs.dedup();
        }

        // 6. Keep only playable classes (≥1 named ascendancy) and only named ascendancies.
        //    Also record all class names -> start node IDs for `AlternateClassStart` resolution.
        let mut all_class_start_nodes: HashMap<String, u32> = HashMap::new();
        let mut classes: BTreeMap<String, ClassTreeInfo> = BTreeMap::new();
        let mut ascendancies: BTreeMap<String, AscendancyTreeInfo> = BTreeMap::new();

        for (idx, cls) in raw.classes.iter().enumerate() {
            let integer_id = idx as u32;
            if let Some(&start_id) = class_index_to_start.get(&integer_id) {
                all_class_start_nodes.insert(cls.name.clone(), start_id);
            }

            let named_ascs: Vec<&RawSkilltreeAscendancy> = cls
                .ascendancies
                .iter()
                .filter(|a| a.name.as_deref().is_some_and(|n| !n.is_empty()))
                .collect();
            if named_ascs.is_empty() {
                continue;
            }

            let &start_node_id = class_index_to_start.get(&integer_id).ok_or_else(|| {
                anyhow::anyhow!(
                    "playable class '{}' (index {}) has no classStartIndex node in data.json",
                    cls.name,
                    integer_id
                )
            })?;

            // Filter class overridePairs to real nodes only (skips e.g. Druid's 2 stale targets).
            let mut class_overrides = BTreeMap::new();
            for (target_str, &ov_id) in &cls.override_pairs {
                if let Ok(target_id) = target_str.parse::<u32>()
                    && nodes.contains_key(&target_id)
                {
                    if !skill_overrides.contains_key(&ov_id) {
                        bail!(
                            "missing skillOverrides entry {} referenced by class '{}' node {}",
                            ov_id,
                            cls.name,
                            target_id
                        );
                    }
                    class_overrides.insert(target_id, ov_id);
                }
            }

            let mut class_asc_ids = Vec::with_capacity(named_ascs.len());
            for asc in named_ascs {
                let asc_name = asc.name.as_deref().expect("filtered non-empty").to_string();
                let mut asc_overrides = BTreeMap::new();
                for (target_str, &ov_id) in &asc.override_pairs {
                    if let Ok(target_id) = target_str.parse::<u32>()
                        && nodes.contains_key(&target_id)
                    {
                        if !skill_overrides.contains_key(&ov_id) {
                            bail!(
                                "missing skillOverrides entry {} referenced by ascendancy '{}' node {}",
                                ov_id,
                                asc.id,
                                target_id
                            );
                        }
                        asc_overrides.insert(target_id, ov_id);
                    }
                }

                // Derive base ascendancy ID and start node directly from data.json.
                // Override-only ascendancies (like Witch3b / Abyssal Lich) share the ascendancy
                // subgraph of the nodes they override (Witch3 / start 23710).
                let (base_ascendancy_id, asc_start_node_id) =
                    if let Some(&start_id) = asc_id_to_start.get(&asc.id) {
                        (asc.id.clone(), start_id)
                    } else {
                        let inferred_base = asc_overrides
                            .keys()
                            .filter_map(|nid| nodes.get(nid)?.ascendancy_id.clone())
                            .next()
                            .ok_or_else(|| {
                                anyhow::anyhow!(
                                    "ascendancy '{}' has no isAscendancyStart node and no overridePairs base",
                                    asc.id
                                )
                            })?;
                        let &start_id = asc_id_to_start.get(&inferred_base).ok_or_else(|| {
                            anyhow::anyhow!(
                                "ascendancy '{}' inferred base '{}' has no start node",
                                asc.id,
                                inferred_base
                            )
                        })?;
                        (inferred_base, start_id)
                    };

                class_asc_ids.push(asc.id.clone());
                ascendancies.insert(
                    asc.id.clone(),
                    AscendancyTreeInfo {
                        id: asc.id.clone(),
                        name: asc_name,
                        class_name: cls.name.clone(),
                        start_node_id: asc_start_node_id,
                        base_ascendancy_id,
                        override_pairs: asc_overrides,
                    },
                );
            }

            classes.insert(
                cls.name.clone(),
                ClassTreeInfo {
                    name: cls.name.clone(),
                    integer_id,
                    start_node_id,
                    base_str: cls.base_str,
                    base_dex: cls.base_dex,
                    base_int: cls.base_int,
                    ascendancies: class_asc_ids,
                    override_pairs: class_overrides,
                },
            );
        }

        // 7. Compute PoB2 orbit-derived node positions (`PassiveTree.lua:572-577`,
        //    `passivetree_ggg.lua:93-95, 224-225, 467, 550-559`) and keystone / Sinister socket maps.
        let mut orbit_max_index: Vec<u32> = Vec::new();
        for obj in raw_real.values() {
            if let (Some(orbit), Some(oidx)) = (json_u32(obj, "orbit"), json_u32(obj, "orbitIndex"))
            {
                let oi = orbit as usize;
                if orbit_max_index.len() <= oi {
                    orbit_max_index.resize(oi + 1, 1);
                }
                if oidx > orbit_max_index[oi] {
                    orbit_max_index[oi] = oidx;
                }
            }
        }
        let orbit_angles: Vec<Vec<f64>> = orbit_max_index
            .iter()
            .enumerate()
            .map(|(orbit, &max_idx)| {
                let count = if orbit == 0 {
                    max_idx.max(1)
                } else {
                    max_idx.max(1).div_ceil(12) * 12
                };
                calc_orbit_angles(count)
            })
            .collect();

        let mut pob_positions: HashMap<u32, (f64, f64)> = HashMap::with_capacity(nodes.len());
        for (&skill_id, obj) in &raw_real {
            let group_pos = json_u32(obj, "group")
                .and_then(|gid| raw.groups.get(&gid.to_string()))
                .map(|g| ((g.x * 100.0).round() / 100.0, (g.y * 100.0).round() / 100.0));
            if let (Some((gx, gy)), Some(orbit), Some(oidx)) =
                (group_pos, json_u32(obj, "orbit"), json_u32(obj, "orbitIndex"))
                && let Some(&radius) = POB_ORBIT_RADII.get(orbit as usize)
                && let Some(angle) = orbit_angles
                    .get(orbit as usize)
                    .and_then(|arr| arr.get(oidx as usize))
            {
                let px = gx + angle.sin() * radius;
                let py = gy - angle.cos() * radius;
                pob_positions.insert(skill_id, (px, py));
            } else if let (Some(x), Some(y)) = (
                obj.get("x").and_then(JsonValue::as_f64),
                obj.get("y").and_then(JsonValue::as_f64),
            ) {
                pob_positions.insert(skill_id, (x, y));
            }
        }

        let mut keystones_by_lower_name: HashMap<String, u32> = HashMap::new();
        let mut blighted_sockets_by_lower_name: HashMap<String, u32> = HashMap::new();
        let mut sinister_by_alias: HashMap<&str, u32> = HashMap::new();
        for (&nid, node) in &nodes {
            if node.is_keystone && !node.is_blighted && !node.name.is_empty() {
                keystones_by_lower_name.insert(node.name.trim().to_ascii_lowercase(), nid);
            }
            if node.is_blighted && node.is_jewel_socket {
                if !node.name.is_empty() {
                    blighted_sockets_by_lower_name
                        .insert(node.name.trim().to_ascii_lowercase(), nid);
                }
                if !node.string_id.is_empty() {
                    sinister_by_alias.insert(node.string_id.as_str(), nid);
                }
            }
        }
        let voices_sinister_sockets: Vec<u32> = VOICES_SINISTER_SOCKET_ALIASES
            .iter()
            .filter_map(|alias| sinister_by_alias.get(alias).copied())
            .collect();

        Ok(Self {
            nodes,
            edges,
            adjacency,
            classes,
            ascendancies,
            skill_overrides,
            multiple_choice_children,
            all_class_start_nodes,
            pob_positions,
            keystones_by_lower_name,
            voices_sinister_sockets,
            blighted_sockets_by_lower_name,
        })
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    pub fn nodes(&self) -> &BTreeMap<u32, PassiveNode> {
        &self.nodes
    }

    pub fn edges(&self) -> &[(u32, u32)] {
        &self.edges
    }

    pub fn node(&self, node_id: u32) -> Option<&PassiveNode> {
        self.nodes.get(&node_id)
    }

    pub fn neighbors(&self, node_id: u32) -> &[u32] {
        self.adjacency
            .get(&node_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn classes(&self) -> &BTreeMap<String, ClassTreeInfo> {
        &self.classes
    }

    pub fn class(&self, name: &str) -> Option<&ClassTreeInfo> {
        self.classes.get(name).or_else(|| {
            self.classes
                .values()
                .find(|c| c.name.eq_ignore_ascii_case(name))
        })
    }

    pub fn class_by_integer_id(&self, integer_id: u32) -> Option<&ClassTreeInfo> {
        self.classes.values().find(|c| c.integer_id == integer_id)
    }

    pub fn ascendancies(&self) -> &BTreeMap<String, AscendancyTreeInfo> {
        &self.ascendancies
    }

    pub fn ascendancy(&self, internal_id: &str) -> Option<&AscendancyTreeInfo> {
        self.ascendancies.get(internal_id)
    }

    pub fn ascendancy_by_name(&self, display_name: &str) -> Option<&AscendancyTreeInfo> {
        self.ascendancies
            .values()
            .find(|a| a.name.eq_ignore_ascii_case(display_name))
    }

    pub fn skill_override(&self, override_id: u32) -> Option<&SkillOverride> {
        self.skill_overrides.get(&override_id)
    }

    pub fn multiple_choice_options(&self, parent_node_id: u32) -> &[u32] {
        self.multiple_choice_children
            .get(&parent_node_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Resolves a class name (including unplayable classes referenced by `AlternateClassStart`
    /// modifiers, e.g. `"Templar"`) to its starting node ID on the main tree.
    pub fn start_node_for_class_name(&self, class_name: &str) -> Option<u32> {
        self.all_class_start_nodes
            .get(class_name)
            .copied()
            .or_else(|| {
                self.all_class_start_nodes
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(class_name))
                    .map(|(_, &v)| v)
            })
    }

    /// Returns the PoB2 orbit-derived `(x, y)` position of `node_id` (`PassiveTree.lua:572-577`),
    /// matching PoB2's `nodesInRadius` geometry 1:1.
    pub fn pob_position(&self, node_id: u32) -> Option<(f64, f64)> {
        self.pob_positions.get(&node_id).copied()
    }

    /// Case-insensitive lookup for a non-blighted Keystone node by display name.
    pub fn keystone_by_name(&self, name: &str) -> Option<&PassiveNode> {
        let key = name.trim().to_ascii_lowercase();
        let &id = self.keystones_by_lower_name.get(&key)?;
        self.nodes.get(&id)
    }

    /// Returns the first `count` `Voices` Sinister Jewel Socket node IDs in PoB2's alias order
    /// (`voices_jewel_slot1..5`, `PassiveSpec.lua:1261-1285`).
    pub fn voices_sinister_socket_ids(&self, count: usize) -> &[u32] {
        let len = count.min(self.voices_sinister_sockets.len());
        &self.voices_sinister_sockets[..len]
    }

    /// Case-insensitive lookup for a named `isBlighted` jewel socket (e.g. `"Zarokh's Gift"` -> 11184),
    /// matching `PassiveSpec.lua:1302-1308`.
    pub fn blighted_socket_by_name(&self, name: &str) -> Option<u32> {
        let key = name.trim().to_ascii_lowercase();
        self.blighted_sockets_by_lower_name.get(&key).copied()
    }

    /// Maps a PoB2 `Radius: <Label>` header label (`"Small"`, `"Medium"`, `"Large"`, `"Very Large"`)
    /// to its 1-based PoB2 `data.jewelRadius` index (`1..=4`, `Data.lua:681-684`).
    pub fn jewel_radius_index_for_label(label: &str) -> Option<usize> {
        match label.trim().to_ascii_lowercase().as_str() {
            "small" => Some(1),
            "medium" => Some(2),
            "large" => Some(3),
            "very large" => Some(4),
            _ => None,
        }
    }

    /// Returns all allocatable main-tree non-socket nodes within PoB2's 1-based `radius_index`
    /// (`1..=12`, `Data.lua:679-694`) of ordinary jewel socket `socket_id`, matching
    /// `PassiveTree.lua:371-399` and `PassiveSpec.lua:1677-1690`.
    pub fn nodes_in_socket_radius(&self, socket_id: u32, radius_index: usize) -> Vec<u32> {
        let Some(socket) = self.nodes.get(&socket_id) else {
            return Vec::new();
        };
        if !socket.has_jewel_radius() {
            return Vec::new();
        }
        self.nodes_in_radius_around(socket_id, radius_index)
    }

    /// Returns all allocatable main-tree non-socket nodes within PoB2's 1-based `radius_index`
    /// (`1..=12`, `Data.lua:679-694`) of keystone `keystone_id`, matching
    /// `PassiveTree.lua:401-427` and `PassiveSpec.lua:1677, 1697-1723`.
    pub fn nodes_in_keystone_radius(&self, keystone_id: u32, radius_index: usize) -> Vec<u32> {
        let Some(ks) = self.nodes.get(&keystone_id) else {
            return Vec::new();
        };
        if !ks.is_keystone || ks.is_blighted {
            return Vec::new();
        }
        self.nodes_in_radius_around(keystone_id, radius_index)
    }

    fn nodes_in_radius_around(&self, center_id: u32, radius_index: usize) -> Vec<u32> {
        let Some(&(inner, outer)) = radius_index
            .checked_sub(1)
            .and_then(|idx| POB_JEWEL_RADII.get(idx))
        else {
            return Vec::new();
        };
        let Some((cx, cy)) = self.pob_position(center_id) else {
            return Vec::new();
        };
        let mult = POB_JEWEL_DISTANCE_MULTIPLIER;
        let inner_sq = inner * inner * mult * mult;
        let outer_sq = outer * outer * mult * mult;
        let max_d = outer * mult;
        let (min_x, max_x) = (cx - max_d, cx + max_d);
        let (min_y, max_y) = (cy - max_d, cy + max_d);

        let mut out = Vec::new();
        for (&nid, node) in &self.nodes {
            if nid == center_id
                || node.is_blighted
                || node.is_unallocatable()
                || node.is_start_node()
                || node.is_jewel_socket
                || node.ascendancy_id.is_some()
            {
                continue;
            }
            let Some((nx, ny)) = self.pob_position(nid) else {
                continue;
            };
            if nx < min_x || nx > max_x || ny < min_y || ny > max_y {
                continue;
            }
            let dx = nx - cx;
            let dy = ny - cy;
            let dist_sq = dx * dx + dy * dy;
            if dist_sq <= outer_sq && inner_sq <= dist_sq {
                out.push(nid);
            }
        }
        out
    }

    /// Returns true if `node` belongs to the given ascendancy's subgraph (handling shared-base
    /// ascendancies like `Witch3b` / Abyssal Lich over `Witch3`).
    pub fn node_belongs_to_ascendancy(&self, node: &PassiveNode, asc: &AscendancyTreeInfo) -> bool {
        match node.ascendancy_id.as_deref() {
            Some(aid) => aid == asc.id || aid == asc.base_ascendancy_id,
            None => false,
        }
    }

    /// Resolves `node_id` with optional class `overridePairs` applied first, then ascendancy
    /// `overridePairs` applied second as content replacement without changing edges (§6.4).
    pub fn resolve_node<'a>(
        &'a self,
        node_id: u32,
        class_name: Option<&str>,
        ascendancy_id: Option<&str>,
    ) -> Option<Cow<'a, PassiveNode>> {
        let base = self.nodes.get(&node_id)?;
        let class_ov = class_name
            .and_then(|c| self.class(c))
            .and_then(|c| c.override_pairs.get(&node_id).copied())
            .and_then(|ov_id| self.skill_overrides.get(&ov_id));
        let asc_info = ascendancy_id.and_then(|a| self.ascendancy(a));
        let asc_ov = asc_info
            .and_then(|a| a.override_pairs.get(&node_id).copied())
            .and_then(|ov_id| self.skill_overrides.get(&ov_id));

        if class_ov.is_none() && asc_ov.is_none() {
            return Some(Cow::Borrowed(base));
        }

        let mut resolved = base.clone();
        if let Some(ov) = class_ov {
            resolved = resolved.with_override(ov, None);
        }
        if let Some(ov) = asc_ov {
            resolved = resolved.with_override(ov, asc_info.map(|a| a.id.as_str()));
        }
        Some(Cow::Owned(resolved))
    }

    /// Returns a new [`PassiveGraph`] with the class's `overridePairs`, then the optional
    /// ascendancy's `overridePairs`, materialized as content replacement. Edges are untouched.
    pub fn apply_overrides(
        &self,
        class_name: &str,
        ascendancy_id: Option<&str>,
    ) -> Result<Self> {
        let cls = self
            .class(class_name)
            .ok_or_else(|| anyhow::anyhow!("unknown or unplayable class '{class_name}'"))?;
        let asc = match ascendancy_id {
            Some(aid) if !aid.is_empty() => {
                let info = self
                    .ascendancy(aid)
                    .ok_or_else(|| anyhow::anyhow!("unknown ascendancy '{aid}'"))?;
                if info.class_name != cls.name {
                    bail!(
                        "ascendancy '{}' belongs to class '{}', not '{}'",
                        aid,
                        info.class_name,
                        cls.name
                    );
                }
                Some(info)
            }
            _ => None,
        };

        let mut out = self.clone();
        for (&target_id, &ov_id) in &cls.override_pairs {
            if let (Some(node), Some(ov)) =
                (out.nodes.get_mut(&target_id), self.skill_overrides.get(&ov_id))
            {
                *node = node.with_override(ov, None);
            }
        }
        if let Some(asc_info) = asc {
            for (&target_id, &ov_id) in &asc_info.override_pairs {
                if let (Some(node), Some(ov)) =
                    (out.nodes.get_mut(&target_id), self.skill_overrides.get(&ov_id))
                {
                    *node = node.with_override(ov, Some(asc_info.id.as_str()));
                }
            }
        }
        Ok(out)
    }

    pub fn stats(&self) -> GraphStats {
        let mut s = GraphStats {
            total_nodes: self.nodes.len(),
            total_edges: self.edges.len(),
            playable_classes: self.classes.len(),
            named_ascendancies: self.ascendancies.len(),
            ..Default::default()
        };
        for n in self.nodes.values() {
            if n.is_notable {
                s.notables += 1;
            }
            if n.is_keystone {
                s.keystones += 1;
            }
            if n.is_jewel_socket {
                s.jewel_sockets += 1;
            }
            if n.is_mastery {
                s.masteries += 1;
            }
            if n.is_generic_attribute {
                s.generic_attributes += 1;
            }
            if n.is_blighted {
                s.blighted += 1;
            }
            if n.is_free {
                s.free_nodes += 1;
            }
            if n.is_multiple_choice {
                s.multiple_choice_parents += 1;
            }
            if n.is_multiple_choice_option {
                s.multiple_choice_options += 1;
            }
            if n.is_multiple_choice_variant {
                s.variant_nodes += 1;
            }
            if !n.unlock_constraint_nodes.is_empty() {
                s.unlock_constraint_nodes += 1;
            }
            if n.variant_requirement.is_some() {
                s.variant_requirement_nodes += 1;
            }
            if n.is_blank_placeholder {
                s.blank_placeholders += 1;
            }
        }
        s
    }
}

// ---------------------------------------------------------------------------
// Raw `data.json` deserialization helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct RawSkilltreeExport {
    classes: Vec<RawSkilltreeClass>,
    #[serde(default)]
    groups: HashMap<String, RawSkilltreeGroup>,
    nodes: BTreeMap<String, JsonValue>,
    #[serde(default, rename = "skillOverrides")]
    skill_overrides: HashMap<String, JsonValue>,
}

#[derive(Debug, Deserialize)]
struct RawSkilltreeGroup {
    x: f64,
    y: f64,
}

#[derive(Debug, Deserialize)]
struct RawSkilltreeClass {
    name: String,
    #[serde(default)]
    base_str: u32,
    #[serde(default)]
    base_dex: u32,
    #[serde(default)]
    base_int: u32,
    #[serde(default)]
    ascendancies: Vec<RawSkilltreeAscendancy>,
    #[serde(
        default,
        rename = "overridePairs",
        deserialize_with = "deserialize_override_pairs"
    )]
    override_pairs: BTreeMap<String, u32>,
}

#[derive(Debug, Deserialize)]
struct RawSkilltreeAscendancy {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(
        default,
        rename = "overridePairs",
        deserialize_with = "deserialize_override_pairs"
    )]
    override_pairs: BTreeMap<String, u32>,
}

fn deserialize_override_pairs<'de, D>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, u32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = JsonValue::deserialize(deserializer)?;
    match val {
        JsonValue::Null => Ok(BTreeMap::new()),
        JsonValue::Array(arr) if arr.is_empty() => Ok(BTreeMap::new()),
        JsonValue::Object(map) => {
            let mut out = BTreeMap::new();
            for (k, v) in map {
                let id = json_value_as_u32(&v).ok_or_else(|| {
                    serde::de::Error::custom(format!("invalid override id for '{k}': {v}"))
                })?;
                out.insert(k, id);
            }
            Ok(out)
        }
        other => Err(serde::de::Error::custom(format!(
            "expected object or empty array for overridePairs, got {other}"
        ))),
    }
}

fn json_value_as_u32(val: &JsonValue) -> Option<u32> {
    match val {
        JsonValue::Number(n) => n.as_u64().and_then(|x| u32::try_from(x).ok()),
        JsonValue::String(s) => s.parse::<u32>().ok(),
        _ => None,
    }
}

fn json_bool(obj: &JsonMap<String, JsonValue>, key: &str) -> bool {
    obj.get(key).and_then(JsonValue::as_bool).unwrap_or(false)
}

fn json_str(obj: &JsonMap<String, JsonValue>, key: &str) -> Option<String> {
    obj.get(key).and_then(JsonValue::as_str).map(ToString::to_string)
}

fn json_u32(obj: &JsonMap<String, JsonValue>, key: &str) -> Option<u32> {
    obj.get(key).and_then(json_value_as_u32)
}

fn json_i32(obj: &JsonMap<String, JsonValue>, key: &str) -> Option<i32> {
    obj.get(key)
        .and_then(JsonValue::as_i64)
        .and_then(|x| i32::try_from(x).ok())
}

fn extract_raw_stats(obj: &JsonMap<String, JsonValue>) -> Vec<String> {
    obj.get("stats")
        .and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(JsonValue::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn extract_class_start_indices(obj: &JsonMap<String, JsonValue>) -> Vec<u32> {
    match obj.get("classStartIndex") {
        Some(JsonValue::Array(arr)) => arr.iter().filter_map(json_value_as_u32).collect(),
        Some(v) => json_value_as_u32(v).into_iter().collect(),
        None => Vec::new(),
    }
}

/// Detects PoB2 `ModParser.lua:3263`: `"gain an additional weapon set"`.
fn has_additional_weapon_set_stat(clean_stats: &[String]) -> bool {
    clean_stats.iter().any(|entry| {
        entry
            .lines()
            .any(|line| line.trim().eq_ignore_ascii_case("Gain an additional Weapon Set"))
    })
}

/// PoB2 `passivetree_ggg.lua:93-95` orbit radii.
const POB_ORBIT_RADII: [f64; 10] = [
    0.0, 82.0, 162.0, 335.0, 493.0, 662.0, 846.0, 251.0, 1080.0, 1322.0,
];

/// PoB2 `data.gameConstants["PassiveTreeJewelDistanceMultiplier"]` (0.84 at 1.0 pin).
const POB_JEWEL_DISTANCE_MULTIPLIER: f64 = 0.84;

/// PoB2 `Data.lua:679-694` 1-based jewel radii (`1..=12`): `(inner, outer)` before distance multiplier.
const POB_JEWEL_RADII: [(f64, f64); 12] = [
    (0.0, 1000.0),    // 1: Small
    (0.0, 1150.0),    // 2: Medium
    (0.0, 1300.0),    // 3: Large
    (0.0, 1500.0),    // 4: Very Large
    (650.0, 950.0),   // 5: Very Small Ring
    (800.0, 1100.0),  // 6: Small Ring
    (950.0, 1250.0),  // 7: Medium-Small Ring
    (1100.0, 1400.0), // 8: Medium Ring
    (1250.0, 1550.0), // 9: Medium-Large Ring
    (1400.0, 1700.0), // 10: Large Ring
    (1650.0, 1950.0), // 11: Very Large Ring
    (1800.0, 2100.0), // 12: Massive Ring
];

/// PoB2 `PassiveSpec.lua:1261-1267` `Voices` Sinister Jewel Socket alias order.
const VOICES_SINISTER_SOCKET_ALIASES: [&str; 5] = [
    "voices_jewel_slot1",
    "voices_jewel_slot2",
    "voices_jewel_slot3__",
    "voices_jewel_slot4",
    "voices_jewel_slot5",
];

/// Mirrors PoB2 `passivetree_ggg.lua:39-60` `CalcOrbitAngles`.
fn calc_orbit_angles(nodes_in_orbit: u32) -> Vec<f64> {
    match nodes_in_orbit {
        16 => [
            0.0_f64, 30.0, 45.0, 60.0, 90.0, 120.0, 135.0, 150.0, 180.0, 210.0, 225.0, 240.0,
            270.0, 300.0, 315.0, 330.0,
        ]
        .into_iter()
        .map(f64::to_radians)
        .collect(),
        40 => [
            0.0_f64, 10.0, 20.0, 30.0, 40.0, 45.0, 50.0, 60.0, 70.0, 80.0, 90.0, 100.0, 110.0,
            120.0, 130.0, 135.0, 140.0, 150.0, 160.0, 170.0, 180.0, 190.0, 200.0, 210.0, 220.0,
            225.0, 230.0, 240.0, 250.0, 260.0, 270.0, 280.0, 290.0, 300.0, 310.0, 315.0, 320.0,
            330.0, 340.0, 350.0,
        ]
        .into_iter()
        .map(f64::to_radians)
        .collect(),
        n => (0..=n)
            .map(|i| (360.0 * f64::from(i) / f64::from(n)).to_radians())
            .collect(),
    }
}

/// Detects PoB2 `ModParser.lua:5623`:
/// `"Non-Keystone Passive Skills in <Label> Radius of allocated Keystone Passive Skills can be allocated without being connected to your tree"`
/// (e.g. Druid1 Oracle `Entwined Realities` 32905 -> Medium = `Some(2)`).
fn extract_allocate_from_keystone_radius(clean_stats: &[String]) -> Option<usize> {
    for entry in clean_stats {
        for raw_line in entry.lines() {
            let lower = raw_line.trim().to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("non-keystone passive skills in ")
                && let Some(label) = rest.strip_suffix(
                    " radius of allocated keystone passive skills can be allocated without being connected to your tree",
                )
                && let Some(idx) = PassiveGraph::jewel_radius_index_for_label(label)
            {
                return Some(idx);
            }
        }
    }
    None
}

/// Detects PoB2 `ModParser.lua:2840-2841`:
/// `"Can Allocate Passive( Skill)s from the <Class>'s starting point"`.
fn extract_alternate_class_starts(clean_stats: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for entry in clean_stats {
        for raw_line in entry.lines() {
            let line = raw_line.trim();
            let lower = line.to_ascii_lowercase();
            let rest = lower
                .strip_prefix("can allocate passive skills from the ")
                .or_else(|| lower.strip_prefix("can allocate passives from the "));
            if let Some(after_the) = rest
                && let Some(class_lower) = after_the.strip_suffix("'s starting point")
                && !class_lower.is_empty()
            {
                let mut chars = class_lower.chars();
                if let Some(first) = chars.next() {
                    let cap = first.to_uppercase().to_string() + chars.as_str();
                    if !out.contains(&cap) {
                        out.push(cap);
                    }
                }
            }
        }
    }
    out
}
