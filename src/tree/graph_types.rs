use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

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
    /// (e.g. Oracle `Entwined Realities` 32905 -> `Some(4)` for Very Large radius).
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
    /// ascendancy nodes, start nodes, and free-allocate nodes (`isFreeAllocate`).
    pub fn is_global_only(&self) -> bool {
        self.is_keystone
            || self.is_jewel_socket
            || self.ascendancy_id.is_some()
            || self.is_start_node()
            || self.is_free
    }

    /// True for Master at Arms (`Duelist1`) free `Weapon Mastery: *` ascendancy nodes.
    pub fn is_duelist_weapon_mastery(&self) -> bool {
        self.is_free
            && self.ascendancy_id.as_deref() == Some("Duelist1")
            && self.name.starts_with("Weapon Mastery:")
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

    /// True unless this node requires an ascendancy (`unlockConstraint.ascendancy`) that `active`
    /// neither is nor extends.
    pub fn ascendancy_constraint_met(&self, active: Option<&AscendancyTreeInfo>) -> bool {
        self.unlock_constraint_ascendancy
            .as_deref()
            .is_none_or(|req| active.is_some_and(|asc| asc.matches_id(req)))
    }

    /// True unless this node requires a parent variant node that is unallocated or has another
    /// effect selected in `variants`.
    pub fn variant_constraint_met(
        &self,
        variants: &BTreeMap<u32, u32>,
        is_allocated: impl FnOnce(u32) -> bool,
    ) -> bool {
        self.variant_requirement.is_none_or(|vr| {
            is_allocated(vr.parent_node_id)
                && variants.get(&vr.parent_node_id) == Some(&vr.effect_id)
        })
    }

    /// Returns true if `effect_id` is a valid variant selection for this node.
    pub fn variant_effect(&self, effect_id: u32) -> Option<&VariantEffect> {
        self.variant_effects
            .iter()
            .find(|eff| eff.effect_id == effect_id)
    }

    /// The effect `variants` (`tree.variants`) selects on this node, if it is valid.
    pub fn selected_effect(&self, variants: &BTreeMap<u32, u32>) -> Option<&VariantEffect> {
        self.variant_effect(*variants.get(&self.skill_id)?)
    }

    /// Returns a clone of this node with `override_data` applied as content replacement,
    /// preserving graph identity (`skill_id`), coordinates, start flags, and edges.
    pub(crate) fn with_override(
        &self,
        ov: &SkillOverride,
        forced_ascendancy: Option<&str>,
    ) -> Self {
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

impl AscendancyTreeInfo {
    /// True for this ascendancy's own ID and for the base ascendancy whose nodes it shares.
    pub fn matches_id(&self, ascendancy_id: &str) -> bool {
        ascendancy_id == self.id || ascendancy_id == self.base_ascendancy_id
    }
}

/// Summary statistics for a loaded [`super::PassiveGraph`].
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
