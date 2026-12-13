use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::config::WorkspacePaths;
use crate::db::skilltree_data_path;
use crate::ingest::clean_skilltree_stat_text;

use super::raw_tree::{
    FlexOverridePairs, FlexU32, POB_JEWEL_DISTANCE_MULTIPLIER, POB_JEWEL_RADII, POB_ORBIT_RADII,
    RawSkilltreeAscendancy, RawSkilltreeExport, VOICES_SINISTER_SOCKET_ALIASES, calc_orbit_angles,
    extract_allocate_from_keystone_radius, extract_alternate_class_starts,
    has_additional_weapon_set_stat,
};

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

const DENSE_ID_TABLE_LEN: usize = 65_536;

/// Cleaned PoE 2 v1.0 passive tree graph built from `vendor/poe2-skilltree-export/data.json`
/// (§2.3, §6.4).
///
/// Invariants at the locked 1.0 pin:
/// - `nodes` holds all 5,422 real nodes (dropping `root` and the 170 null-id placeholders),
///   matching PoB2's `spec.nodes` 1:1.
/// - `edges` / CSR adjacency holds the 5,695 cleaned symmetric undirected edges (dropping mastery
///   edges and self-loop 35653), matching PoB2's `spec.nodes[*].linked` 1:1.
/// - `classes` keeps only the 10 playable classes with ≥1 named ascendancy; `ascendancies` keeps
///   only the 27 named ascendancies.
#[derive(Debug, Clone)]
pub struct PassiveGraph {
    nodes: BTreeMap<u32, PassiveNode>,
    edges: Vec<(u32, u32)>,
    id_to_idx: Vec<u16>,
    id_to_idx_overflow: HashMap<u32, u16>,
    nodes_dense: Vec<PassiveNode>,
    adj_offsets: Vec<u32>,
    adj_targets_id: Vec<u32>,
    adj_targets_idx: Vec<u16>,
    pob_positions_dense: Vec<Option<(f64, f64)>>,
    radius_eligible_by_x: Vec<(f64, f64, u32)>,
    ascendancy_nodes_by_asc: HashMap<String, Vec<u32>>,
    class_overridden_nodes: HashMap<String, HashMap<u32, PassiveNode>>,
    asc_overridden_nodes: HashMap<String, HashMap<u32, PassiveNode>>,
    asc_only_overridden_nodes: HashMap<String, HashMap<u32, PassiveNode>>,
    classes: BTreeMap<String, ClassTreeInfo>,
    ascendancies: BTreeMap<String, AscendancyTreeInfo>,
    skill_overrides: HashMap<u32, SkillOverride>,
    /// Maps each `isMultipleChoice` parent node ID to its sorted child `isMultipleChoiceOption` IDs.
    multiple_choice_children: HashMap<u32, Vec<u32>>,
    /// Maps class name (including unplayable names referenced by `AlternateClassStart`) -> start node ID.
    all_class_start_nodes: HashMap<String, u32>,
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
        let mut skill_overrides: HashMap<u32, SkillOverride> =
            HashMap::with_capacity(raw.skill_overrides.len());
        for (skill_id, ov) in raw.skill_overrides {
            let clean_stats: Vec<String> = ov
                .stats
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
                    string_id: ov.id.unwrap_or_default(),
                    name: ov.name.unwrap_or_default(),
                    ascendancy_id: ov.ascendancy_id,
                    is_notable: ov.is_notable,
                    is_multiple_choice_option: ov.is_multiple_choice_option,
                    granted_passive_points: ov
                        .granted_passive_points
                        .as_ref()
                        .and_then(FlexU32::to_u32),
                    stats: ov.stats,
                    clean_stats,
                    grants_additional_weapon_set,
                    alternate_class_starts,
                    allocate_from_keystone_radius_index,
                },
            );
        }

        let mut raw_real = raw.nodes;
        raw_real.sort_unstable_by_key(|(id, _)| *id);

        let mut id_to_idx: Vec<u16> = vec![u16::MAX; DENSE_ID_TABLE_LEN];
        let mut id_to_idx_overflow: HashMap<u32, u16> = HashMap::new();
        for (idx, (skill_id, _)) in raw_real.iter().enumerate() {
            let dense_idx = u16::try_from(idx).context("passive node count exceeds u16::MAX")?;
            if (*skill_id as usize) < DENSE_ID_TABLE_LEN {
                id_to_idx[*skill_id as usize] = dense_idx;
            } else {
                id_to_idx_overflow.insert(*skill_id, dense_idx);
            }
        }
        let lookup_idx = |nid: u32| -> Option<u16> {
            if (nid as usize) < DENSE_ID_TABLE_LEN {
                let idx = id_to_idx[nid as usize];
                if idx != u16::MAX { Some(idx) } else { None }
            } else {
                id_to_idx_overflow.get(&nid).copied()
            }
        };

        let mut variant_effect_owner: HashMap<u32, u32> = HashMap::new();
        let mut orbit_max_index: Vec<u32> = Vec::new();
        for (skill_id, rn) in &raw_real {
            if rn.is_multiple_choice_variant {
                for eff in &rn.variant_effects {
                    if let Some(eff_id) = eff.effect.as_ref().and_then(FlexU32::to_u32) {
                        variant_effect_owner.insert(eff_id, *skill_id);
                    }
                }
            }
            if let (Some(orbit), Some(oidx)) = (
                rn.orbit.as_ref().and_then(FlexU32::to_u32),
                rn.orbit_index.as_ref().and_then(FlexU32::to_u32),
            ) {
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

        let mut nodes: BTreeMap<u32, PassiveNode> = BTreeMap::new();
        let mut nodes_dense: Vec<PassiveNode> = Vec::with_capacity(raw_real.len());
        let mut pob_positions_dense: Vec<Option<(f64, f64)>> = Vec::with_capacity(raw_real.len());
        let mut raw_adj_edges: Vec<(u32, u32)> = Vec::with_capacity(raw_real.len() * 2);
        let mut class_index_to_start: HashMap<u32, u32> = HashMap::new();
        let mut asc_id_to_start: HashMap<String, u32> = HashMap::new();
        let mut multiple_choice_children: HashMap<u32, Vec<u32>> = HashMap::new();

        for (skill_id, rn) in raw_real {
            let pos = if let (Some(gid), Some(orbit), Some(oidx)) = (
                rn.group.as_ref().and_then(FlexU32::to_u32),
                rn.orbit.as_ref().and_then(FlexU32::to_u32),
                rn.orbit_index.as_ref().and_then(FlexU32::to_u32),
            ) && let Some(g) = raw.groups.get(&gid)
                && let Some(&radius) = POB_ORBIT_RADII.get(orbit as usize)
                && let Some(angle) = orbit_angles
                    .get(orbit as usize)
                    .and_then(|arr| arr.get(oidx as usize))
            {
                let gx = (g.x * 100.0).round() / 100.0;
                let gy = (g.y * 100.0).round() / 100.0;
                Some((gx + angle.sin() * radius, gy - angle.cos() * radius))
            } else if let (Some(x), Some(y)) = (rn.x, rn.y) {
                Some((x, y))
            } else {
                None
            };
            pob_positions_dense.push(pos);

            if !rn.is_mastery {
                for raw_v in rn.in_edges.into_iter().chain(rn.out_edges) {
                    if let Some(v) = raw_v.to_u32()
                        && v != skill_id
                        && lookup_idx(v).is_some()
                    {
                        raw_adj_edges.push((skill_id.min(v), skill_id.max(v)));
                    }
                }
            }

            let string_id = rn.id.unwrap_or_default();
            let name = rn.name;
            let ascendancy_id = rn.ascendancy_id;
            let class_start_indices = rn
                .class_start_index
                .map_or_else(Vec::new, super::raw_tree::FlexU32List::into_vec);
            for &idx in &class_start_indices {
                class_index_to_start.insert(idx, skill_id);
            }
            let is_ascendancy_start = rn.is_ascendancy_start;
            if is_ascendancy_start && let Some(ref aid) = ascendancy_id {
                asc_id_to_start.insert(aid.clone(), skill_id);
            }

            let is_multiple_choice = rn.is_multiple_choice;
            let is_multiple_choice_option = rn.is_multiple_choice_option;
            let multiple_choice_parent =
                rn.multiple_choice_parent.as_ref().and_then(FlexU32::to_u32);
            if is_multiple_choice_option && let Some(parent_id) = multiple_choice_parent {
                multiple_choice_children
                    .entry(parent_id)
                    .or_default()
                    .push(skill_id);
            }

            let is_multiple_choice_variant = rn.is_multiple_choice_variant;
            let mut variant_effects = Vec::new();
            if is_multiple_choice_variant {
                for eff in rn.variant_effects {
                    let Some(eff_id) = eff.effect.as_ref().and_then(FlexU32::to_u32) else {
                        continue;
                    };
                    let ov = skill_overrides.get(&eff_id);
                    let stats: Vec<String> = eff
                        .stats
                        .unwrap_or_else(|| ov.map(|o| o.stats.clone()).unwrap_or_default());
                    let clean_stats: Vec<String> =
                        stats.iter().map(|s| clean_skilltree_stat_text(s)).collect();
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
            if let Some(uc) = rn.unlock_constraint {
                unlock_constraint_ascendancy = uc.ascendancy;
                for raw_req in uc.nodes {
                    if let Some(req_id) = raw_req.to_u32() {
                        if lookup_idx(req_id).is_none()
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

            let stats = rn.stats;
            let clean_stats: Vec<String> =
                stats.iter().map(|s| clean_skilltree_stat_text(s)).collect();
            let is_blank_placeholder = string_id.contains("BlankNotable")
                || clean_stats.iter().any(|s| {
                    s.eq_ignore_ascii_case("Select a Warband to reveal new Passive Skills")
                });
            let grants_additional_weapon_set = has_additional_weapon_set_stat(&clean_stats);
            let alternate_class_starts = extract_alternate_class_starts(&clean_stats);
            let allocate_from_keystone_radius_index =
                extract_allocate_from_keystone_radius(&clean_stats);

            let node = PassiveNode {
                skill_id,
                string_id,
                name,
                ascendancy_id,
                class_start_indices,
                is_ascendancy_start,
                is_notable: rn.is_notable,
                is_keystone: rn.is_keystone,
                is_jewel_socket: rn.is_jewel_socket,
                is_mastery: rn.is_mastery,
                is_generic_attribute: rn.is_generic_attribute,
                is_blighted: rn.is_blighted,
                is_free: rn.is_free,
                is_multiple_choice,
                is_multiple_choice_option,
                multiple_choice_parent,
                is_multiple_choice_variant,
                variant_effects,
                unlock_constraint_nodes,
                unlock_constraint_ascendancy,
                variant_requirement,
                is_blank_placeholder,
                granted_passive_points: rn
                    .granted_passive_points
                    .as_ref()
                    .and_then(FlexU32::to_u32)
                    .unwrap_or(0),
                weapon_passive_points_granted: rn
                    .weapon_passive_points_granted
                    .as_ref()
                    .and_then(FlexU32::to_u32)
                    .unwrap_or(0),
                passive_points_granted: rn.passive_points_granted.unwrap_or(0),
                stats,
                clean_stats,
                recipe: rn.recipe,
                grants_additional_weapon_set,
                alternate_class_starts,
                allocate_from_keystone_radius_index,
                x: rn.x,
                y: rn.y,
            };
            nodes.insert(skill_id, node.clone());
            nodes_dense.push(node);
        }

        for children in multiple_choice_children.values_mut() {
            children.sort_unstable();
            children.dedup();
        }

        raw_adj_edges.retain(|&(a, b)| {
            let ai = lookup_idx(a).expect("a exists") as usize;
            let bi = lookup_idx(b).expect("b exists") as usize;
            !nodes_dense[ai].is_mastery && !nodes_dense[bi].is_mastery
        });
        raw_adj_edges.sort_unstable();
        raw_adj_edges.dedup();
        let edges = raw_adj_edges;

        let n_nodes = nodes_dense.len();
        let mut degrees = vec![0u32; n_nodes];
        for &(a, b) in &edges {
            degrees[lookup_idx(a).expect("a") as usize] += 1;
            degrees[lookup_idx(b).expect("b") as usize] += 1;
        }
        let mut adj_offsets = Vec::with_capacity(n_nodes + 1);
        let mut acc = 0u32;
        for &d in &degrees {
            adj_offsets.push(acc);
            acc += d;
        }
        adj_offsets.push(acc);
        let mut adj_targets_id = vec![0u32; acc as usize];
        let mut adj_targets_idx = vec![0u16; acc as usize];
        let mut cursor = adj_offsets[..n_nodes].to_vec();
        for &(a, b) in &edges {
            let ai = lookup_idx(a).expect("a");
            let bi = lookup_idx(b).expect("b");
            let pa = cursor[ai as usize] as usize;
            adj_targets_id[pa] = b;
            adj_targets_idx[pa] = bi;
            cursor[ai as usize] += 1;
            let pb = cursor[bi as usize] as usize;
            adj_targets_id[pb] = a;
            adj_targets_idx[pb] = ai;
            cursor[bi as usize] += 1;
        }
        for i in 0..n_nodes {
            let start = adj_offsets[i] as usize;
            let end = adj_offsets[i + 1] as usize;
            if end - start > 1 {
                let ids_slice = &mut adj_targets_id[start..end];
                let idxs_slice = &mut adj_targets_idx[start..end];
                for j in 1..ids_slice.len() {
                    let mut k = j;
                    while k > 0 && ids_slice[k - 1] > ids_slice[k] {
                        ids_slice.swap(k - 1, k);
                        idxs_slice.swap(k - 1, k);
                        k -= 1;
                    }
                }
            }
        }

        let mut all_class_start_nodes: HashMap<String, u32> = HashMap::new();
        let mut classes: BTreeMap<String, ClassTreeInfo> = BTreeMap::new();
        let mut ascendancies: BTreeMap<String, AscendancyTreeInfo> = BTreeMap::new();
        let mut class_overridden_nodes: HashMap<String, HashMap<u32, PassiveNode>> = HashMap::new();
        let mut asc_overridden_nodes: HashMap<String, HashMap<u32, PassiveNode>> = HashMap::new();
        let mut asc_only_overridden_nodes: HashMap<String, HashMap<u32, PassiveNode>> =
            HashMap::new();

        for (idx, cls) in raw.classes.into_iter().enumerate() {
            let integer_id = idx as u32;
            if let Some(&start_id) = class_index_to_start.get(&integer_id) {
                all_class_start_nodes.insert(cls.name.clone(), start_id);
            }

            let named_ascs: Vec<RawSkilltreeAscendancy> = cls
                .ascendancies
                .into_iter()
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

            let raw_cls_ov = cls
                .override_pairs
                .map_or_else(|| Ok(BTreeMap::new()), FlexOverridePairs::into_pairs)?;
            let mut class_overrides = BTreeMap::new();
            let mut cls_precomp: HashMap<u32, PassiveNode> =
                HashMap::with_capacity(raw_cls_ov.len());
            for (target_str, ov_id) in raw_cls_ov {
                if let Ok(target_id) = target_str.parse::<u32>()
                    && let Some(base_idx) = lookup_idx(target_id)
                {
                    let Some(ov) = skill_overrides.get(&ov_id) else {
                        bail!(
                            "missing skillOverrides entry {} referenced by class '{}' node {}",
                            ov_id,
                            cls.name,
                            target_id
                        );
                    };
                    class_overrides.insert(target_id, ov_id);
                    cls_precomp.insert(
                        target_id,
                        nodes_dense[base_idx as usize].with_override(ov, None),
                    );
                }
            }

            let mut class_asc_ids = Vec::with_capacity(named_ascs.len());
            for asc in named_ascs {
                let asc_name = asc.name.expect("filtered non-empty");
                let raw_asc_ov = asc
                    .override_pairs
                    .map_or_else(|| Ok(BTreeMap::new()), FlexOverridePairs::into_pairs)?;
                let mut asc_overrides = BTreeMap::new();
                let mut asc_precomp: HashMap<u32, PassiveNode> =
                    HashMap::with_capacity(raw_asc_ov.len());
                let mut asc_only_precomp: HashMap<u32, PassiveNode> = HashMap::new();
                for (target_str, ov_id) in raw_asc_ov {
                    if let Ok(target_id) = target_str.parse::<u32>()
                        && let Some(base_idx) = lookup_idx(target_id)
                    {
                        let Some(ov) = skill_overrides.get(&ov_id) else {
                            bail!(
                                "missing skillOverrides entry {} referenced by ascendancy '{}' node {}",
                                ov_id,
                                asc.id,
                                target_id
                            );
                        };
                        asc_overrides.insert(target_id, ov_id);
                        let base_node = &nodes_dense[base_idx as usize];
                        if let Some(cls_node) = cls_precomp.get(&target_id) {
                            asc_precomp
                                .insert(target_id, cls_node.with_override(ov, Some(&asc.id)));
                            asc_only_precomp
                                .insert(target_id, base_node.with_override(ov, Some(&asc.id)));
                        } else {
                            asc_precomp
                                .insert(target_id, base_node.with_override(ov, Some(&asc.id)));
                        }
                    }
                }
                if !asc_precomp.is_empty() {
                    asc_overridden_nodes.insert(asc.id.clone(), asc_precomp);
                }
                if !asc_only_precomp.is_empty() {
                    asc_only_overridden_nodes.insert(asc.id.clone(), asc_only_precomp);
                }

                let (base_ascendancy_id, asc_start_node_id) = if let Some(&start_id) =
                    asc_id_to_start.get(&asc.id)
                {
                    (asc.id.clone(), start_id)
                } else {
                    let inferred_base = asc_overrides
                        .keys()
                        .filter_map(|&nid| {
                            nodes_dense[lookup_idx(nid)? as usize].ascendancy_id.clone()
                        })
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

            if !cls_precomp.is_empty() {
                class_overridden_nodes.insert(cls.name.clone(), cls_precomp);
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

        let mut keystones_by_lower_name: HashMap<String, u32> = HashMap::new();
        let mut blighted_sockets_by_lower_name: HashMap<String, u32> = HashMap::new();
        let mut sinister_by_alias: HashMap<&str, u32> = HashMap::new();
        let mut radius_eligible_by_x: Vec<(f64, f64, u32)> = Vec::with_capacity(n_nodes);
        let mut nodes_by_raw_asc: HashMap<&str, Vec<u32>> = HashMap::new();

        for (i, node) in nodes_dense.iter().enumerate() {
            let nid = node.skill_id;
            if let Some(ref aid) = node.ascendancy_id {
                nodes_by_raw_asc.entry(aid.as_str()).or_default().push(nid);
            }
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
            if !node.is_blighted
                && !node.is_unallocatable()
                && !node.is_start_node()
                && !node.is_jewel_socket
                && node.ascendancy_id.is_none()
                && let Some((nx, ny)) = pob_positions_dense[i]
            {
                radius_eligible_by_x.push((nx, ny, nid));
            }
        }
        radius_eligible_by_x
            .sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.2.cmp(&b.2)));

        let mut ascendancy_nodes_by_asc: HashMap<String, Vec<u32>> =
            HashMap::with_capacity(ascendancies.len());
        for (aid, info) in &ascendancies {
            let mut list: Vec<u32> = Vec::new();
            if let Some(direct) = nodes_by_raw_asc.get(aid.as_str()) {
                list.extend(direct.iter().copied());
            }
            if info.base_ascendancy_id != *aid
                && let Some(base_list) = nodes_by_raw_asc.get(info.base_ascendancy_id.as_str())
            {
                list.extend(base_list.iter().copied());
            }
            list.sort_unstable();
            list.dedup();
            ascendancy_nodes_by_asc.insert(aid.clone(), list);
        }

        let voices_sinister_sockets: Vec<u32> = VOICES_SINISTER_SOCKET_ALIASES
            .iter()
            .filter_map(|alias| sinister_by_alias.get(alias).copied())
            .collect();

        Ok(Self {
            nodes,
            edges,
            id_to_idx,
            id_to_idx_overflow,
            nodes_dense,
            adj_offsets,
            adj_targets_id,
            adj_targets_idx,
            pob_positions_dense,
            radius_eligible_by_x,
            ascendancy_nodes_by_asc,
            class_overridden_nodes,
            asc_overridden_nodes,
            asc_only_overridden_nodes,
            classes,
            ascendancies,
            skill_overrides,
            multiple_choice_children,
            all_class_start_nodes,
            keystones_by_lower_name,
            voices_sinister_sockets,
            blighted_sockets_by_lower_name,
        })
    }

    pub fn node_count(&self) -> usize {
        self.nodes_dense.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    pub fn dense_len(&self) -> usize {
        self.nodes_dense.len()
    }

    #[inline]
    pub fn node_idx(&self, node_id: u32) -> Option<u16> {
        if (node_id as usize) < DENSE_ID_TABLE_LEN {
            let idx = self.id_to_idx[node_id as usize];
            if idx != u16::MAX { Some(idx) } else { None }
        } else {
            self.id_to_idx_overflow.get(&node_id).copied()
        }
    }

    #[inline]
    pub fn node_by_idx(&self, idx: u16) -> &PassiveNode {
        &self.nodes_dense[idx as usize]
    }

    #[inline]
    pub fn neighbor_indices(&self, idx: u16) -> &[u16] {
        let i = idx as usize;
        let start = self.adj_offsets[i] as usize;
        let end = self.adj_offsets[i + 1] as usize;
        &self.adj_targets_idx[start..end]
    }

    #[inline]
    pub fn neighbor_ids_by_idx(&self, idx: u16) -> &[u32] {
        let i = idx as usize;
        let start = self.adj_offsets[i] as usize;
        let end = self.adj_offsets[i + 1] as usize;
        &self.adj_targets_id[start..end]
    }

    pub fn ascendancy_nodes(&self, ascendancy_id: &str) -> &[u32] {
        self.ascendancy_nodes_by_asc
            .get(ascendancy_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn nodes(&self) -> &BTreeMap<u32, PassiveNode> {
        &self.nodes
    }

    pub fn edges(&self) -> &[(u32, u32)] {
        &self.edges
    }

    #[inline]
    pub fn node(&self, node_id: u32) -> Option<&PassiveNode> {
        self.node_idx(node_id)
            .map(|i| &self.nodes_dense[i as usize])
    }

    #[inline]
    pub fn neighbors(&self, node_id: u32) -> &[u32] {
        match self.node_idx(node_id) {
            Some(i) => self.neighbor_ids_by_idx(i),
            None => &[],
        }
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
    #[inline]
    pub fn pob_position(&self, node_id: u32) -> Option<(f64, f64)> {
        self.node_idx(node_id)
            .and_then(|i| self.pob_positions_dense[i as usize])
    }

    /// Case-insensitive lookup for a non-blighted Keystone node by display name.
    pub fn keystone_by_name(&self, name: &str) -> Option<&PassiveNode> {
        let key = name.trim().to_ascii_lowercase();
        let &id = self.keystones_by_lower_name.get(&key)?;
        self.node(id)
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
        let t = label.trim();
        if t.eq_ignore_ascii_case("small") {
            Some(1)
        } else if t.eq_ignore_ascii_case("medium") {
            Some(2)
        } else if t.eq_ignore_ascii_case("large") {
            Some(3)
        } else if t.eq_ignore_ascii_case("very large") {
            Some(4)
        } else {
            None
        }
    }

    /// Returns all allocatable main-tree non-socket nodes within PoB2's 1-based `radius_index`
    /// (`1..=12`, `Data.lua:679-694`) of ordinary jewel socket `socket_id`, matching
    /// `PassiveTree.lua:371-399` and `PassiveSpec.lua:1677-1690`.
    pub fn nodes_in_socket_radius(&self, socket_id: u32, radius_index: usize) -> Vec<u32> {
        let Some(socket) = self.node(socket_id) else {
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
        let Some(ks) = self.node(keystone_id) else {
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

        let start = self
            .radius_eligible_by_x
            .partition_point(|&(nx, _, _)| nx < min_x);
        let mut out = Vec::new();
        for &(nx, ny, nid) in &self.radius_eligible_by_x[start..] {
            if nx > max_x {
                break;
            }
            if nid == center_id || ny < min_y || ny > max_y {
                continue;
            }
            let dx = nx - cx;
            let dy = ny - cy;
            let dist_sq = dx * dx + dy * dy;
            if dist_sq <= outer_sq && inner_sq <= dist_sq {
                out.push(nid);
            }
        }
        out.sort_unstable();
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

    /// Zero-clone lookup resolving `node_id` with optional class `overridePairs` applied first,
    /// then ascendancy `overridePairs` applied second as content replacement.
    pub fn resolve_node_ref(
        &self,
        node_id: u32,
        class_name: Option<&str>,
        ascendancy_id: Option<&str>,
    ) -> Option<&PassiveNode> {
        let idx = self.node_idx(node_id)?;
        if let Some(aid) = ascendancy_id
            && let Some(asc_map) = self.asc_overridden_nodes.get(aid)
            && let Some(ov) = asc_map.get(&node_id)
        {
            if let Some(only_map) = self.asc_only_overridden_nodes.get(aid)
                && let Some(only_ov) = only_map.get(&node_id)
                && let Some(asc_info) = self.ascendancies.get(aid)
            {
                let same_class = class_name
                    .is_some_and(|c| c.eq_ignore_ascii_case(asc_info.class_name.as_str()));
                if !same_class {
                    return Some(only_ov);
                }
            }
            return Some(ov);
        }
        if let Some(cname) = class_name {
            let cls_map = self.class_overridden_nodes.get(cname).or_else(|| {
                self.class(cname)
                    .and_then(|c| self.class_overridden_nodes.get(&c.name))
            });
            if let Some(ov) = cls_map.and_then(|m| m.get(&node_id)) {
                return Some(ov);
            }
        }
        Some(&self.nodes_dense[idx as usize])
    }

    /// Resolves `node_id` with optional class `overridePairs` applied first, then ascendancy
    /// `overridePairs` applied second as content replacement without changing edges (§6.4).
    pub fn resolve_node<'a>(
        &'a self,
        node_id: u32,
        class_name: Option<&str>,
        ascendancy_id: Option<&str>,
    ) -> Option<Cow<'a, PassiveNode>> {
        if let Some(aid) = ascendancy_id
            && let Some(asc_info) = self.ascendancies.get(aid)
            && let Some(asc_ov_id) = asc_info.override_pairs.get(&node_id).copied()
            && let Some(cname) = class_name
            && !cname.eq_ignore_ascii_case(asc_info.class_name.as_str())
            && let Some(cls_info) = self.class(cname)
            && let Some(&cls_ov_id) = cls_info.override_pairs.get(&node_id)
            && let (Some(base), Some(cls_ov), Some(asc_ov)) = (
                self.node(node_id),
                self.skill_overrides.get(&cls_ov_id),
                self.skill_overrides.get(&asc_ov_id),
            )
        {
            let resolved = base
                .with_override(cls_ov, None)
                .with_override(asc_ov, Some(asc_info.id.as_str()));
            return Some(Cow::Owned(resolved));
        }
        self.resolve_node_ref(node_id, class_name, ascendancy_id)
            .map(Cow::Borrowed)
    }

    /// Returns a new [`PassiveGraph`] with the class's `overridePairs`, then the optional
    /// ascendancy's `overridePairs`, materialized as content replacement. Edges are untouched.
    pub fn apply_overrides(&self, class_name: &str, ascendancy_id: Option<&str>) -> Result<Self> {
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
            if let (Some(node), Some(ov)) = (
                out.nodes.get_mut(&target_id),
                self.skill_overrides.get(&ov_id),
            ) {
                let updated = node.with_override(ov, None);
                *node = updated.clone();
                if let Some(idx) = out.node_idx(target_id) {
                    out.nodes_dense[idx as usize] = updated;
                }
            }
        }
        if let Some(asc_info) = asc {
            for (&target_id, &ov_id) in &asc_info.override_pairs {
                if let (Some(node), Some(ov)) = (
                    out.nodes.get_mut(&target_id),
                    self.skill_overrides.get(&ov_id),
                ) {
                    let updated = node.with_override(ov, Some(asc_info.id.as_str()));
                    *node = updated.clone();
                    if let Some(idx) = out.node_idx(target_id) {
                        out.nodes_dense[idx as usize] = updated;
                    }
                }
            }
        }
        Ok(out)
    }

    pub fn stats(&self) -> GraphStats {
        let mut s = GraphStats {
            total_nodes: self.nodes_dense.len(),
            total_edges: self.edges.len(),
            playable_classes: self.classes.len(),
            named_ascendancies: self.ascendancies.len(),
            ..Default::default()
        };
        for n in &self.nodes_dense {
            s.notables += usize::from(n.is_notable);
            s.keystones += usize::from(n.is_keystone);
            s.jewel_sockets += usize::from(n.is_jewel_socket);
            s.masteries += usize::from(n.is_mastery);
            s.generic_attributes += usize::from(n.is_generic_attribute);
            s.blighted += usize::from(n.is_blighted);
            s.free_nodes += usize::from(n.is_free);
            s.multiple_choice_parents += usize::from(n.is_multiple_choice);
            s.multiple_choice_options += usize::from(n.is_multiple_choice_option);
            s.variant_nodes += usize::from(n.is_multiple_choice_variant);
            s.unlock_constraint_nodes += usize::from(!n.unlock_constraint_nodes.is_empty());
            s.variant_requirement_nodes += usize::from(n.variant_requirement.is_some());
            s.blank_placeholders += usize::from(n.is_blank_placeholder);
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorkspacePaths;

    #[test]
    fn dense_graph_index_and_resolve_node_ref_parity() {
        let paths = WorkspacePaths::discover(None).expect("workspace");
        let graph = PassiveGraph::load_from_workspace(&paths).expect("load graph");
        assert_eq!(graph.node_count(), 5_422);
        assert_eq!(graph.edge_count(), 5_695);
        assert_eq!(graph.dense_len(), graph.node_count());

        for (&nid, node) in graph.nodes() {
            let idx = graph.node_idx(nid).expect("dense idx");
            assert_eq!(graph.node_by_idx(idx).skill_id, nid);
            assert_eq!(graph.node(nid).map(|n| n.skill_id), Some(nid));
            let nbr_ids = graph.neighbors(nid);
            let nbr_idxs = graph.neighbor_indices(idx);
            assert_eq!(nbr_ids.len(), nbr_idxs.len());
            for (&nb_id, &nb_idx) in nbr_ids.iter().zip(nbr_idxs.iter()) {
                assert_eq!(graph.node_by_idx(nb_idx).skill_id, nb_id);
            }
            if let Some(asc_id) = node.ascendancy_id.as_deref() {
                assert!(graph.ascendancy_nodes(asc_id).contains(&nid));
            }
        }

        for (cls, asc) in [
            (Some("Shadow"), None),
            (Some("Witch"), Some("Witch3b")),
            (Some("Mercenary"), Some("Mercenary1")),
        ] {
            for &nid in graph.nodes().keys() {
                let by_ref = graph.resolve_node_ref(nid, cls, asc).expect("ref");
                let by_val = graph.resolve_node(nid, cls, asc).expect("val");
                assert_eq!(by_ref.name, by_val.name);
                assert_eq!(by_ref.stats, by_val.stats);
            }
        }

        let socket_id = graph
            .nodes()
            .values()
            .find(|n| n.has_jewel_radius())
            .unwrap()
            .skill_id;
        let in_large = graph.nodes_in_socket_radius(socket_id, 3);
        assert!(!in_large.is_empty());
        let (sx, sy) = graph.pob_position(socket_id).expect("socket pos");
        let r_sq = 1500.0_f64 * 1500.0_f64;
        for &cand in &in_large {
            let (cx, cy) = graph.pob_position(cand).expect("cand pos");
            let d2 = (cx - sx) * (cx - sx) + (cy - sy) * (cy - sy);
            assert!(d2 <= r_sq);
        }
    }
}
