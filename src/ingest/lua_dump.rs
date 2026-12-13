use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use super::skilltree_schema::LuaTreeDump;

#[derive(Debug, Deserialize)]
pub(super) struct LuaGamedataDump {
    pub(super) meta: LuaDumpMeta,
    pub(super) gems: Vec<LuaGemEntry>,
    pub(super) skills: Vec<LuaSkillEntry>,
    pub(super) uniques: Vec<LuaUniqueEntry>,
    pub(super) bases: Vec<LuaBaseEntry>,
    pub(super) mods: Vec<LuaModEntry>,
    pub(super) quest_rewards: Vec<LuaQuestRewardEntry>,
    pub(super) config_options: Vec<LuaConfigOptionEntry>,
    pub(super) inventory_slots: Vec<LuaInventorySlotEntry>,
    pub(super) tree: LuaTreeDump,
}

#[derive(Debug, Deserialize)]
pub(super) struct LuaDumpMeta {
    pub(super) tree_version: String,
    pub(super) pob2_version: String,
    pub(super) luajit_version: String,
    pub(super) mod_cache_entries: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct LuaCoverageLine {
    pub(super) line: String,
    pub(super) status: String,
    #[serde(default)]
    pub(super) extra: Option<String>,
    #[serde(default)]
    pub(super) stat: Option<String>,
    #[serde(default)]
    pub(super) stat_set: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct LuaStatSet {
    #[serde(default)]
    pub(super) granted_effect_id: Option<String>,
    #[serde(default)]
    pub(super) label: String,
    #[serde(default)]
    pub(super) stat_description_scope: Option<String>,
    #[serde(default)]
    pub(super) base_flags: Vec<String>,
    #[serde(default)]
    pub(super) stats: Vec<String>,
    #[serde(default)]
    pub(super) constant_stats: Vec<JsonValue>,
    #[serde(default)]
    pub(super) described_lines: Vec<String>,
    #[serde(default)]
    pub(super) describe_error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct LuaGrantedEffectSummary {
    #[serde(default)]
    pub(super) id: Option<String>,
    #[serde(default)]
    pub(super) name: Option<String>,
    #[serde(default)]
    pub(super) is_support: bool,
    #[serde(default)]
    pub(super) skill_types: Vec<String>,
    #[serde(default)]
    pub(super) minion_skill_types: Vec<String>,
    #[serde(default)]
    pub(super) require_skill_types: Vec<String>,
    #[serde(default)]
    pub(super) exclude_skill_types: Vec<String>,
    #[serde(default)]
    pub(super) add_skill_types: Vec<String>,
    #[serde(default)]
    pub(super) ignore_minion_types: bool,
    #[serde(default)]
    pub(super) support_gems_only: bool,
    #[serde(default)]
    pub(super) cannot_be_supported: bool,
    #[serde(default)]
    pub(super) is_trigger: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct LuaGemEntry {
    pub(super) id: String,
    pub(super) pob_id: String,
    #[serde(default)]
    pub(super) variant_id: Option<String>,
    #[serde(default)]
    pub(super) granted_effect_id: Option<String>,
    #[serde(default)]
    pub(super) additional_granted_effect_ids: Vec<String>,
    pub(super) name: String,
    #[serde(default)]
    pub(super) base_type_name: Option<String>,
    #[serde(default)]
    pub(super) gem_type: Option<String>,
    #[serde(default)]
    pub(super) gem_family: Option<String>,
    #[serde(default)]
    pub(super) tier: Option<f64>,
    pub(super) is_support: bool,
    #[serde(default)]
    pub(super) req_str: f64,
    #[serde(default)]
    pub(super) req_dex: f64,
    #[serde(default)]
    pub(super) req_int: f64,
    #[serde(default)]
    pub(super) natural_max_level: u32,
    #[serde(default)]
    pub(super) tag_string: String,
    #[serde(default)]
    pub(super) tags: Vec<String>,
    #[serde(default)]
    pub(super) color: Option<u32>,
    #[serde(default)]
    pub(super) cast_time: Option<f64>,
    #[serde(default)]
    pub(super) description: Option<String>,
    #[serde(default)]
    pub(super) additional_descriptions: Vec<String>,
    #[serde(default)]
    pub(super) skill_types: Vec<String>,
    #[serde(default)]
    pub(super) minion_skill_types: Vec<String>,
    #[serde(default)]
    pub(super) require_skill_types: Vec<String>,
    #[serde(default)]
    pub(super) exclude_skill_types: Vec<String>,
    #[serde(default)]
    pub(super) add_skill_types: Vec<String>,
    #[serde(default)]
    pub(super) ignore_minion_types: bool,
    #[serde(default)]
    pub(super) support_gems_only: bool,
    #[serde(default)]
    pub(super) cannot_be_supported: bool,
    #[serde(default)]
    pub(super) is_trigger: bool,
    #[serde(default)]
    pub(super) granted_effects: Vec<LuaGrantedEffectSummary>,
    #[serde(default)]
    pub(super) levels_count: usize,
    #[serde(default)]
    pub(super) default_level: usize,
    #[serde(default)]
    pub(super) level_1: Option<JsonValue>,
    #[serde(default)]
    pub(super) level_max: Option<JsonValue>,
    #[serde(default)]
    pub(super) stat_sets: Vec<LuaStatSet>,
    #[serde(default)]
    pub(super) coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct LuaSkillEntry {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) is_support: bool,
    #[serde(default)]
    pub(super) from_item: bool,
    #[serde(default)]
    pub(super) color: Option<u32>,
    #[serde(default)]
    pub(super) cast_time: Option<f64>,
    #[serde(default)]
    pub(super) description: Option<String>,
    #[serde(default)]
    pub(super) gem_family: Vec<String>,
    #[serde(default)]
    pub(super) skill_types: Vec<String>,
    #[serde(default)]
    pub(super) minion_skill_types: Vec<String>,
    #[serde(default)]
    pub(super) require_skill_types: Vec<String>,
    #[serde(default)]
    pub(super) exclude_skill_types: Vec<String>,
    #[serde(default)]
    pub(super) add_skill_types: Vec<String>,
    #[serde(default)]
    pub(super) ignore_minion_types: bool,
    #[serde(default)]
    pub(super) support_gems_only: bool,
    #[serde(default)]
    pub(super) cannot_be_supported: bool,
    #[serde(default)]
    pub(super) is_trigger: bool,
    #[serde(default)]
    pub(super) levels_count: usize,
    #[serde(default)]
    pub(super) default_level: usize,
    #[serde(default)]
    pub(super) level_1: Option<JsonValue>,
    #[serde(default)]
    pub(super) level_max: Option<JsonValue>,
    #[serde(default)]
    pub(super) stat_sets: Vec<LuaStatSet>,
    #[serde(default)]
    pub(super) coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct LuaUniqueEntry {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) full_name: String,
    #[serde(default)]
    pub(super) base_name: Option<String>,
    #[serde(default)]
    pub(super) item_type: Option<String>,
    pub(super) category: String,
    #[serde(default)]
    pub(super) league: Option<String>,
    #[serde(default)]
    pub(super) variants: Vec<String>,
    pub(super) raw: String,
    #[serde(default)]
    pub(super) buff_lines: Vec<String>,
    #[serde(default)]
    pub(super) enchant_lines: Vec<String>,
    #[serde(default)]
    pub(super) rune_lines: Vec<String>,
    #[serde(default)]
    pub(super) implicit_lines: Vec<String>,
    #[serde(default)]
    pub(super) explicit_lines: Vec<String>,
    #[serde(default)]
    pub(super) coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct LuaBaseEntry {
    pub(super) id: String,
    pub(super) name: String,
    #[serde(rename = "type")]
    pub(super) item_type: String,
    #[serde(default)]
    pub(super) sub_type: Option<String>,
    #[serde(default)]
    pub(super) socket_limit: Option<u32>,
    #[serde(default)]
    pub(super) quality: Option<u32>,
    #[serde(default)]
    pub(super) hidden: bool,
    #[serde(default)]
    pub(super) implicit: Option<String>,
    #[serde(default)]
    pub(super) implicit_lines: Vec<String>,
    #[serde(default)]
    pub(super) implicit_mod_types: Option<JsonValue>,
    #[serde(default)]
    pub(super) req: Option<JsonValue>,
    #[serde(default)]
    pub(super) tags: Vec<String>,
    #[serde(default)]
    pub(super) weapon: Option<JsonValue>,
    #[serde(default)]
    pub(super) armour: Option<JsonValue>,
    #[serde(default)]
    pub(super) flask: Option<JsonValue>,
    #[serde(default)]
    pub(super) charm: Option<JsonValue>,
    #[serde(default)]
    pub(super) coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct LuaModEntry {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) category: String,
    #[serde(default)]
    pub(super) mod_type: Option<String>,
    #[serde(default)]
    pub(super) affix: Option<String>,
    #[serde(default)]
    pub(super) group: Option<String>,
    #[serde(default)]
    pub(super) level: Option<u32>,
    #[serde(default)]
    pub(super) lines: Vec<String>,
    #[serde(default)]
    pub(super) slots: Option<JsonValue>,
    #[serde(default)]
    pub(super) mod_tags: Vec<String>,
    #[serde(default)]
    pub(super) weight_key: Vec<String>,
    #[serde(default)]
    pub(super) weight_val: Vec<JsonValue>,
    #[serde(default)]
    pub(super) stat_order: Vec<JsonValue>,
    #[serde(default)]
    pub(super) coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct LuaQuestRewardEntry {
    pub(super) id: String,
    pub(super) index: usize,
    #[serde(default)]
    pub(super) act: Option<u32>,
    pub(super) description: String,
    pub(super) area: String,
    pub(super) info: String,
    #[serde(default)]
    pub(super) stat: Option<String>,
    #[serde(default)]
    pub(super) options: Vec<String>,
    #[serde(default)]
    pub(super) quest_points: u32,
    #[serde(default)]
    pub(super) area_level: Option<u32>,
    pub(super) use_config: bool,
    #[serde(default)]
    pub(super) config_var: Option<String>,
    #[serde(default)]
    pub(super) coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct LuaConfigOptionEntry {
    pub(super) index: usize,
    pub(super) occurrence: usize,
    pub(super) section: String,
    pub(super) var: String,
    #[serde(rename = "type", default)]
    pub(super) option_type: Option<String>,
    pub(super) label: String,
    pub(super) clean_label: String,
    #[serde(default)]
    pub(super) default_state: Option<JsonValue>,
    #[serde(default)]
    pub(super) default_index: Option<u32>,
    #[serde(default)]
    pub(super) list: Option<JsonValue>,
    #[serde(default)]
    pub(super) tooltip: Option<String>,
    #[serde(default)]
    pub(super) if_cond: Option<JsonValue>,
    #[serde(default)]
    pub(super) if_enemy_cond: Option<JsonValue>,
    #[serde(default)]
    pub(super) if_flag: Option<JsonValue>,
    #[serde(default)]
    pub(super) if_mod: Option<JsonValue>,
    #[serde(default)]
    pub(super) if_skill_data: Option<JsonValue>,
    #[serde(default)]
    pub(super) if_skill_type: Option<JsonValue>,
    #[serde(default)]
    pub(super) if_option: Option<JsonValue>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct LuaInventorySlotEntry {
    pub(super) slot_name: String,
    pub(super) id: String,
    pub(super) slot_x: u32,
}
