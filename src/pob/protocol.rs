use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloFrame {
    pub event: String,
    pub tree_version: String,
    pub luajit_version: String,
    pub pob2_version: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkerBootInfo {
    pub hello: HelloFrame,
    pub boot_ms: u64,
    pub rss_mb: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OutputScalar {
    Bool(bool),
    Number(f64),
    String(String),
}

impl OutputScalar {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(v) => Some(v.as_str()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ConfigValue {
    Bool(bool),
    Number(f64),
    String(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedPassive {
    pub node_id: u32,
    pub alloc_mode: u8,
    pub name: String,
    #[serde(default)]
    pub granted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeaponSetMismatch {
    pub node_id: u32,
    pub requested_mode: u8,
    pub applied_mode: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnresolvedGem {
    pub group_index: usize,
    pub gem_index: usize,
    pub name_spec: String,
    pub gem_id: Option<String>,
    pub skill_id: Option<String>,
    pub err_msg: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnequippedItem {
    pub slot: String,
    pub item_id: u32,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialModLine {
    pub line: String,
    pub extra: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassiveCoverage {
    pub node_id: u32,
    pub name: String,
    pub unknown: bool,
    pub extra: bool,
    #[serde(default)]
    pub unparsed_lines: Vec<String>,
    #[serde(default)]
    pub partial_lines: Vec<PartialModLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemCoverage {
    pub slot: String,
    pub item_id: Option<u32>,
    pub name: String,
    #[serde(default)]
    pub unparsed_lines: Vec<String>,
    #[serde(default)]
    pub partial_lines: Vec<PartialModLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsupportedGemLine {
    pub line: String,
    pub stat: Option<String>,
    #[serde(default)]
    pub stat_set: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GemCoverage {
    pub group_index: usize,
    pub gem_index: usize,
    pub gem_id: Option<String>,
    pub skill_id: String,
    pub name: String,
    pub is_support: bool,
    #[serde(default)]
    pub unsupported_lines: Vec<UnsupportedGemLine>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverageReport {
    pub total_passives: usize,
    #[serde(default)]
    pub passives: Vec<PassiveCoverage>,
    pub total_items: usize,
    #[serde(default)]
    pub items: Vec<ItemCoverage>,
    pub total_gems: usize,
    #[serde(default)]
    pub gems: Vec<GemCoverage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppliedStateReport {
    pub class_id: i32,
    pub class_internal_id: Option<i32>,
    pub class_name: String,
    pub ascend_id: i32,
    pub ascend_internal_id: String,
    pub ascend_name: String,
    pub level: u32,
    #[serde(default)]
    pub identity_mismatches: Vec<String>,
    #[serde(default)]
    pub kept_passives: Vec<AppliedPassive>,
    #[serde(default)]
    pub dropped_passives: Vec<u32>,
    #[serde(default)]
    pub weapon_set_mismatches: Vec<WeaponSetMismatch>,
    #[serde(default)]
    pub illegal_weapon_set_nodes: Vec<u32>,
    #[serde(default)]
    pub attribute_choices: BTreeMap<u32, String>,
    #[serde(default)]
    pub unassigned_attribute_nodes: Vec<u32>,
    #[serde(default)]
    pub attribute_override_mismatches: Vec<String>,
    #[serde(default)]
    pub variant_choices: BTreeMap<u32, u32>,
    #[serde(default)]
    pub variant_override_mismatches: Vec<String>,
    #[serde(default)]
    pub unresolved_gems: Vec<UnresolvedGem>,
    #[serde(default)]
    pub skill_mismatches: Vec<String>,
    #[serde(default)]
    pub unequipped_items: Vec<UnequippedItem>,
    #[serde(default)]
    pub config_mismatches: Vec<String>,
    #[serde(default)]
    pub rune_mismatches: Vec<String>,
    #[serde(default)]
    pub non_default_config: BTreeMap<String, ConfigValue>,
    #[serde(default)]
    pub custom_mods: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub coverage: CoverageReport,
}

impl AppliedStateReport {
    /// Returns true if PoB2 silently dropped, rejected, or failed to apply any requested state (§6.2).
    pub fn has_mismatches(&self) -> bool {
        !self.identity_mismatches.is_empty()
            || !self.dropped_passives.is_empty()
            || !self.weapon_set_mismatches.is_empty()
            || !self.illegal_weapon_set_nodes.is_empty()
            || !self.unassigned_attribute_nodes.is_empty()
            || !self.attribute_override_mismatches.is_empty()
            || !self.variant_override_mismatches.is_empty()
            || !self.unresolved_gems.is_empty()
            || !self.skill_mismatches.is_empty()
            || !self.unequipped_items.is_empty()
            || !self.config_mismatches.is_empty()
            || !self.rune_mismatches.is_empty()
    }

    pub fn mismatch_summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.identity_mismatches.is_empty() {
            parts.push(format!("identity: {}", self.identity_mismatches.join("; ")));
        }
        if !self.dropped_passives.is_empty() {
            parts.push(format!("dropped_passives={:?}", self.dropped_passives));
        }
        if !self.weapon_set_mismatches.is_empty() {
            parts.push(format!("weapon_set_mismatches={:?}", self.weapon_set_mismatches));
        }
        if !self.illegal_weapon_set_nodes.is_empty() {
            parts.push(format!(
                "illegal_weapon_set_nodes={:?}",
                self.illegal_weapon_set_nodes
            ));
        }
        if !self.unassigned_attribute_nodes.is_empty() {
            parts.push(format!(
                "unassigned_attribute_nodes={:?}",
                self.unassigned_attribute_nodes
            ));
        }
        if !self.attribute_override_mismatches.is_empty() {
            parts.push(format!(
                "attribute_overrides: {}",
                self.attribute_override_mismatches.join("; ")
            ));
        }
        if !self.variant_override_mismatches.is_empty() {
            parts.push(format!(
                "variant_overrides: {}",
                self.variant_override_mismatches.join("; ")
            ));
        }
        if !self.unresolved_gems.is_empty() {
            parts.push(format!("unresolved_gems={:?}", self.unresolved_gems));
        }
        if !self.skill_mismatches.is_empty() {
            parts.push(format!("skills: {}", self.skill_mismatches.join("; ")));
        }
        if !self.unequipped_items.is_empty() {
            parts.push(format!("unequipped_items={:?}", self.unequipped_items));
        }
        if !self.config_mismatches.is_empty() {
            parts.push(format!("config: {}", self.config_mismatches.join("; ")));
        }
        if !self.rune_mismatches.is_empty() {
            parts.push(format!("runes: {}", self.rune_mismatches.join("; ")));
        }
        if parts.is_empty() {
            "none".to_string()
        } else {
            parts.join(", ")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoadResult {
    pub state_id: u64,
    pub applied_state: AppliedStateReport,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillDpsEntry {
    pub name: String,
    pub dps: f64,
    pub count: f64,
    pub trigger: Option<String>,
    pub skill_part: Option<String>,
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalOutput {
    pub state_id: u64,
    pub weapon_set: u8,
    pub main_socket_group: usize,
    #[serde(default)]
    pub outputs: BTreeMap<String, OutputScalar>,
    #[serde(default)]
    pub non_finite_outputs: BTreeMap<String, String>,
    #[serde(default)]
    pub skill_dps: Vec<SkillDpsEntry>,
    pub minion_outputs: Option<BTreeMap<String, OutputScalar>>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub coverage: CoverageReport,
}

impl EvalOutput {
    pub fn get_f64(&self, key: &str) -> Option<f64> {
        lookup_output_f64(&self.outputs, &self.non_finite_outputs, key)
    }

    pub fn get_bool(&self, key: &str) -> Option<bool> {
        self.outputs.get(key).and_then(OutputScalar::as_bool)
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.outputs.get(key).and_then(OutputScalar::as_str)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeltaNodeAdd {
    pub node_id: u32,
    #[serde(default)]
    pub alloc_mode: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribute: Option<String>,
}

impl DeltaNodeAdd {
    pub fn new(node_id: u32, alloc_mode: u8) -> Self {
        Self {
            node_id,
            alloc_mode,
            attribute: None,
        }
    }

    pub fn global(node_id: u32) -> Self {
        Self {
            node_id,
            alloc_mode: 0,
            attribute: None,
        }
    }

    pub fn with_attribute(node_id: u32, alloc_mode: u8, attribute: impl Into<String>) -> Self {
        Self {
            node_id,
            alloc_mode,
            attribute: Some(attribute.into()),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DeltaOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub add_nodes: Option<Vec<DeltaNodeAdd>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remove_nodes: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rep_slot_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rep_item_raw: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toggle_flask: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toggle_charm: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weapon_set: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main_socket_group: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_full_dps: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skip_ehp: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conditions: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_mods: Option<Vec<String>>,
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
    pub rep_item_coverage: Option<ItemCoverage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_mods_coverage: Option<ItemCoverage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidSlotsResult {
    pub state_id: u64,
    pub item_name: String,
    pub base_name: String,
    pub item_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_type: Option<String>,
    pub rarity: String,
    #[serde(default)]
    pub is_two_handed: bool,
    #[serde(default)]
    pub valid_slots: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_coverage: Option<ItemCoverage>,
}

impl DeltaResult {
    pub fn get_f64(&self, key: &str) -> Option<f64> {
        lookup_output_f64(&self.outputs, &self.non_finite_outputs, key)
    }

    pub fn get_bool(&self, key: &str) -> Option<bool> {
        self.outputs.get(key).and_then(OutputScalar::as_bool)
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.outputs.get(key).and_then(OutputScalar::as_str)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeltaBatchResponse {
    pub state_id: u64,
    #[serde(default)]
    pub results: Vec<DeltaResult>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttributeChoice {
    Strength,
    Dexterity,
    Intelligence,
}

impl AttributeChoice {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Strength => "Strength",
            Self::Dexterity => "Dexterity",
            Self::Intelligence => "Intelligence",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MutateOp {
    MoveNodeWeaponSet {
        node_id: u32,
        weapon_set: u8,
    },
    SetAttributeChoice {
        node_id: u32,
        attribute: AttributeChoice,
    },
    SwapGem {
        group_index: usize,
        gem_index: usize,
        gem_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        level: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        quality: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        enabled: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        variant_id: Option<String>,
    },
    SetConfig {
        name: String,
        value: Option<ConfigValue>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveXmlResult {
    pub state_id: u64,
    pub xml: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DebugFaultKind {
    LuaError {
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    PromptError {
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    Inflate,
    Deflate,
    BusyWait {
        ms: u64,
    },
}

fn lookup_output_f64(
    outputs: &BTreeMap<String, OutputScalar>,
    non_finite: &BTreeMap<String, String>,
    key: &str,
) -> Option<f64> {
    if let Some(val) = outputs.get(key).and_then(OutputScalar::as_f64) {
        return Some(val);
    }
    match non_finite.get(key).map(String::as_str) {
        Some("inf") => Some(f64::INFINITY),
        Some("-inf") => Some(f64::NEG_INFINITY),
        Some("nan") => Some(f64::NAN),
        _ => None,
    }
}
