use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::protocol::{GemCoverage, ItemCoverage, OutputScalar, SkillDpsEntry, lookup_output_f64};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeltaNodeAdd {
    pub node_id: u32,
    #[serde(default)]
    pub alloc_mode: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribute: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant_effect_id: Option<u32>,
}

impl DeltaNodeAdd {
    pub fn new(node_id: u32, alloc_mode: u8) -> Self {
        Self {
            node_id,
            alloc_mode,
            attribute: None,
            variant_effect_id: None,
        }
    }

    pub fn global(node_id: u32) -> Self {
        Self::new(node_id, 0)
    }

    pub fn with_attribute(node_id: u32, alloc_mode: u8, attribute: impl Into<String>) -> Self {
        Self {
            attribute: Some(attribute.into()),
            ..Self::new(node_id, alloc_mode)
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeltaSwapGem {
    pub group_index: usize,
    pub gem_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gem_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeltaRequestOptions<'a> {
    pub output_keys: Option<&'a [&'a str]>,
    pub include_skill_dps: Option<bool>,
    pub include_minion_outputs: Option<bool>,
    pub include_requirement_warnings: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EvalRequestOptions<'a> {
    pub include_coverage: Option<bool>,
    pub include_warnings: Option<bool>,
    pub output_keys: Option<&'a [&'a str]>,
    pub include_skill_dps: Option<bool>,
    pub include_minion_outputs: Option<bool>,
}

impl<'a> EvalRequestOptions<'a> {
    /// Returns only `keys`, without coverage, warnings, per-skill DPS, or minion outputs.
    pub const fn outputs_only(keys: &'a [&'a str]) -> Self {
        Self {
            include_coverage: Some(false),
            include_warnings: Some(false),
            output_keys: Some(keys),
            include_skill_dps: Some(false),
            include_minion_outputs: Some(false),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DeltaOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add_nodes: Option<Vec<DeltaNodeAdd>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove_nodes: Option<Vec<u32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rep_slot_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rep_item_raw: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toggle_flask: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toggle_charm: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_set: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_socket_group: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_full_dps: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_ehp: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_mods: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enemy_is_boss: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_gem: Option<DeltaSwapGem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_swap_gem_coverage: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_requirement_warnings: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeltaResult {
    #[serde(default)]
    pub outputs: BTreeMap<String, OutputScalar>,
    #[serde(default)]
    pub non_finite_outputs: BTreeMap<String, String>,
    #[serde(default)]
    pub skill_dps: Vec<SkillDpsEntry>,
    pub minion_outputs: Option<BTreeMap<String, OutputScalar>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minion_non_finite_outputs: Option<BTreeMap<String, String>>,
    pub rep_item_coverage: Option<ItemCoverage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_mods_coverage: Option<ItemCoverage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_gem_coverage: Option<GemCoverage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requirement_warnings: Option<Vec<String>>,
}

impl DeltaResult {
    pub fn get_f64(&self, key: &str) -> Option<f64> {
        lookup_output_f64(&self.outputs, &self.non_finite_outputs, key)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeaponFlagState {
    #[serde(default)]
    pub giants_blood: bool,
    #[serde(default)]
    pub instruments_of_power: bool,
    #[serde(default)]
    pub lord_of_the_wilds: bool,
    #[serde(default)]
    pub arcane_archery: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EquippedWeaponSummary {
    #[serde(default)]
    pub base_name: String,
    #[serde(default)]
    pub item_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_type: Option<String>,
    #[serde(default)]
    pub is_two_handed: bool,
    #[serde(default)]
    pub rarity: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeltaBatchResponse {
    pub state_id: u64,
    #[serde(default)]
    pub results: Vec<DeltaResult>,
}
