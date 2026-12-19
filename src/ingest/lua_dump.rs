use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::db::{
    ENTITY_FLAG_HIDDEN, ENTITY_FLAG_LINEAGE, ENTITY_FLAG_META_GEM, ENTITY_FLAG_PROSPEROS_COIN_BASE,
};

use super::skilltree_schema::{LuaTreeDump, MaterializedEntityCols};

#[derive(Debug, Deserialize)]
pub(super) struct LuaGamedataDump {
    pub(super) meta: LuaDumpMeta,
    #[serde(default)]
    pub(super) renamed_bases: BTreeMap<String, String>,
    pub(super) gems: Vec<LuaGemEntry>,
    pub(super) skills: Vec<LuaSkillEntry>,
    pub(super) uniques: Vec<LuaUniqueEntry>,
    pub(super) bases: Vec<LuaBaseEntry>,
    pub(super) mods: Vec<LuaModEntry>,
    pub(super) quest_rewards: Vec<LuaQuestRewardEntry>,
    pub(super) config_options: Vec<LuaConfigOptionEntry>,
    pub(super) inventory_slots: Vec<LuaInventorySlotEntry>,
    #[serde(default)]
    pub(super) world_areas: Vec<LuaWorldAreaEntry>,
    pub(super) tree: LuaTreeDump,
}

#[derive(Debug, Deserialize)]
pub(super) struct LuaDumpMeta {
    pub(super) tree_version: String,
    pub(super) pob2_version: String,
    pub(super) luajit_version: String,
    pub(super) mod_cache_entries: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct LuaCoverageLine {
    pub(super) line: String,
    pub(super) status: String,
    pub(super) extra: Option<String>,
    pub(super) stat: Option<String>,
    pub(super) stat_set: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct LuaStatSet {
    pub(super) granted_effect_id: Option<String>,
    pub(super) label: String,
    pub(super) stat_description_scope: Option<String>,
    pub(super) base_flags: Vec<String>,
    pub(super) stats: Vec<String>,
    pub(super) constant_stats: Vec<JsonValue>,
    pub(super) described_lines: Vec<String>,
    pub(super) describe_error: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct LuaGrantedEffectSummary {
    pub(super) id: Option<String>,
    pub(super) name: Option<String>,
    pub(super) is_support: bool,
    pub(super) is_lineage: bool,
    pub(super) cast_time: Option<f64>,
    pub(super) description: Option<String>,
    pub(super) levels_count: usize,
    pub(super) default_level: usize,
    pub(super) level_1: Option<JsonValue>,
    pub(super) level_max: Option<JsonValue>,
    pub(super) skill_types: Vec<String>,
    pub(super) minion_skill_types: Vec<String>,
    pub(super) require_skill_types: Vec<String>,
    pub(super) exclude_skill_types: Vec<String>,
    pub(super) add_skill_types: Vec<String>,
    pub(super) ignore_minion_types: bool,
    pub(super) support_gems_only: bool,
    pub(super) cannot_be_supported: bool,
    pub(super) is_trigger: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct LuaGemEntry {
    pub(super) id: String,
    pub(super) pob_id: String,
    pub(super) variant_id: Option<String>,
    pub(super) granted_effect_id: Option<String>,
    pub(super) additional_granted_effect_ids: Vec<String>,
    pub(super) name: String,
    pub(super) base_type_name: Option<String>,
    pub(super) gem_type: Option<String>,
    pub(super) gem_family: Option<String>,
    pub(super) tier: Option<f64>,
    pub(super) is_support: bool,
    pub(super) is_lineage: bool,
    pub(super) weapon_requirements: Option<String>,
    pub(super) weapon_types: Vec<String>,
    pub(super) minion_list: Vec<String>,
    pub(super) from_tree: bool,
    pub(super) unique_triggered: bool,
    pub(super) hidden: bool,
    pub(super) legacy: bool,
    pub(super) support_context: Option<JsonValue>,
    pub(super) quality_stats: Option<JsonValue>,
    pub(super) alt_quality_stats: Option<JsonValue>,
    pub(super) req_str: f64,
    pub(super) req_dex: f64,
    pub(super) req_int: f64,
    pub(super) natural_max_level: u32,
    pub(super) tag_string: String,
    pub(super) tags: Vec<String>,
    pub(super) color: Option<u32>,
    pub(super) cast_time: Option<f64>,
    pub(super) description: Option<String>,
    pub(super) additional_descriptions: Vec<String>,
    pub(super) skill_types: Vec<String>,
    pub(super) minion_skill_types: Vec<String>,
    pub(super) require_skill_types: Vec<String>,
    pub(super) exclude_skill_types: Vec<String>,
    pub(super) add_skill_types: Vec<String>,
    pub(super) ignore_minion_types: bool,
    pub(super) support_gems_only: bool,
    pub(super) cannot_be_supported: bool,
    pub(super) is_trigger: bool,
    pub(super) granted_effects: Vec<LuaGrantedEffectSummary>,
    pub(super) levels_count: usize,
    pub(super) default_level: usize,
    pub(super) level_1: Option<JsonValue>,
    pub(super) level_max: Option<JsonValue>,
    pub(super) stat_sets: Vec<LuaStatSet>,
    pub(super) coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct LuaSkillEntry {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) is_support: bool,
    pub(super) is_lineage: bool,
    pub(super) parent_gem_id: Option<String>,
    pub(super) from_item: bool,
    pub(super) from_tree: bool,
    pub(super) unique_triggered: bool,
    pub(super) hidden: bool,
    pub(super) legacy: bool,
    pub(super) color: Option<u32>,
    pub(super) cast_time: Option<f64>,
    pub(super) description: Option<String>,
    pub(super) gem_family: Vec<String>,
    pub(super) weapon_types: Vec<String>,
    pub(super) minion_list: Vec<String>,
    pub(super) support_context: Option<JsonValue>,
    pub(super) quality_stats: Option<JsonValue>,
    pub(super) alt_quality_stats: Option<JsonValue>,
    pub(super) skill_types: Vec<String>,
    pub(super) minion_skill_types: Vec<String>,
    pub(super) require_skill_types: Vec<String>,
    pub(super) exclude_skill_types: Vec<String>,
    pub(super) add_skill_types: Vec<String>,
    pub(super) ignore_minion_types: bool,
    pub(super) support_gems_only: bool,
    pub(super) cannot_be_supported: bool,
    pub(super) is_trigger: bool,
    pub(super) levels_count: usize,
    pub(super) default_level: usize,
    pub(super) level_1: Option<JsonValue>,
    pub(super) level_max: Option<JsonValue>,
    pub(super) stat_sets: Vec<LuaStatSet>,
    pub(super) coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct LuaUniqueEntry {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) full_name: String,
    pub(super) base_name: Option<String>,
    pub(super) item_type: Option<String>,
    pub(super) category: String,
    pub(super) league: Option<String>,
    pub(super) source: Option<String>,
    pub(super) corrupted: bool,
    pub(super) socket_limit: Option<u32>,
    pub(super) jewel_radius_index: Option<u32>,
    pub(super) variants: Vec<String>,
    pub(super) base_variants: Vec<String>,
    pub(super) version_list: Vec<String>,
    pub(super) granted_skills: Vec<JsonValue>,
    pub(super) raw: String,
    pub(super) buff_lines: Vec<String>,
    pub(super) enchant_lines: Vec<String>,
    pub(super) rune_lines: Vec<String>,
    pub(super) implicit_lines: Vec<String>,
    pub(super) explicit_lines: Vec<String>,
    pub(super) coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct LuaBaseEntry {
    pub(super) id: String,
    pub(super) name: String,
    #[serde(rename = "type")]
    pub(super) item_type: String,
    pub(super) sub_type: Option<String>,
    pub(super) socket_limit: Option<u32>,
    pub(super) quality: Option<u32>,
    pub(super) spirit: Option<u32>,
    pub(super) charm_limit: Option<u32>,
    pub(super) variant_list: Vec<String>,
    pub(super) granted_skills_have_no_reservation: bool,
    pub(super) hidden: bool,
    pub(super) implicit: Option<String>,
    pub(super) implicit_lines: Vec<String>,
    pub(super) implicit_mod_types: Option<JsonValue>,
    pub(super) req: Option<JsonValue>,
    pub(super) tags: Vec<String>,
    pub(super) weapon: Option<JsonValue>,
    pub(super) armour: Option<JsonValue>,
    pub(super) flask: Option<JsonValue>,
    pub(super) charm: Option<JsonValue>,
    pub(super) coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct LuaModEntry {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) category: String,
    pub(super) mod_type: Option<String>,
    pub(super) affix: Option<String>,
    pub(super) group: Option<String>,
    pub(super) level: Option<u32>,
    pub(super) node_type: Option<u32>,
    pub(super) unscalable: Option<bool>,
    pub(super) tags: Vec<String>,
    pub(super) lines: Vec<String>,
    pub(super) slots: Option<JsonValue>,
    pub(super) mod_tags: Vec<String>,
    pub(super) weight_key: Vec<String>,
    pub(super) weight_val: Vec<JsonValue>,
    pub(super) stat_order: Vec<JsonValue>,
    pub(super) coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct LuaQuestVariantOption {
    pub(super) effect_id: u32,
    pub(super) name: String,
    pub(super) label: String,
    pub(super) stats: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct LuaQuestRewardEntry {
    pub(super) id: String,
    pub(super) index: usize,
    pub(super) act: Option<u32>,
    pub(super) description: String,
    pub(super) area: String,
    pub(super) area_ids: Vec<String>,
    pub(super) info: String,
    pub(super) stat: Option<String>,
    pub(super) options: Vec<String>,
    pub(super) variant_options: Vec<LuaQuestVariantOption>,
    pub(super) quest_points: u32,
    pub(super) area_level: Option<u32>,
    pub(super) passive_node_id: Option<u32>,
    pub(super) passive_string_id: Option<String>,
    pub(super) coverage_lines: Vec<LuaCoverageLine>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct LuaConfigOptionEntry {
    pub(super) index: usize,
    pub(super) occurrence: usize,
    pub(super) section: String,
    pub(super) var: String,
    #[serde(rename = "type")]
    pub(super) option_type: Option<String>,
    pub(super) label: String,
    pub(super) clean_label: String,
    pub(super) default_state: Option<JsonValue>,
    pub(super) default_placeholder_state: Option<JsonValue>,
    pub(super) default_index: Option<u32>,
    pub(super) list: Option<JsonValue>,
    pub(super) tooltip: Option<String>,
    pub(super) if_cond: Option<JsonValue>,
    pub(super) if_enemy_cond: Option<JsonValue>,
    pub(super) if_flag: Option<JsonValue>,
    pub(super) if_mod: Option<JsonValue>,
    pub(super) if_skill: Option<JsonValue>,
    pub(super) if_skill_data: Option<JsonValue>,
    pub(super) if_skill_type: Option<JsonValue>,
    pub(super) if_skill_flag: Option<JsonValue>,
    pub(super) if_option: Option<JsonValue>,
    pub(super) if_mult: Option<JsonValue>,
    pub(super) if_enemy_mult: Option<JsonValue>,
    pub(super) if_minion_cond: Option<JsonValue>,
    pub(super) if_stat: Option<JsonValue>,
    pub(super) imply_cond: Option<JsonValue>,
    pub(super) imply_cond_list: Option<JsonValue>,
    pub(super) include_transfigured: Option<bool>,
    pub(super) hide_if_invalid: Option<bool>,
    pub(super) legacy: Option<bool>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct LuaInventorySlotEntry {
    pub(super) slot_name: String,
    pub(super) id: String,
    pub(super) slot_x: u32,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct LuaWorldAreaEntry {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) display_name: String,
    pub(super) act: u8,
    pub(super) level: u8,
    pub(super) is_map: bool,
    pub(super) is_hideout: bool,
    pub(super) is_town: bool,
    pub(super) category: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) description: Option<String>,
    pub(super) tags: Vec<String>,
    pub(super) boss_varieties: Vec<String>,
}

fn json_str<'a>(map: &'a JsonMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    map.get(key).and_then(JsonValue::as_str)
}

fn json_bool(map: &JsonMap<String, JsonValue>, key: &str) -> bool {
    map.get(key).and_then(JsonValue::as_bool).unwrap_or(false)
}

fn json_str_array_any(
    map: &JsonMap<String, JsonValue>,
    key: &str,
    pred: impl Fn(&str) -> bool,
) -> bool {
    map.get(key)
        .and_then(JsonValue::as_array)
        .is_some_and(|arr| arr.iter().filter_map(JsonValue::as_str).any(pred))
}

pub(super) fn compute_table_mat_cols_from_json<'a>(
    kind: &str,
    obj: Option<&'a JsonMap<String, JsonValue>>,
) -> MaterializedEntityCols<'a> {
    let mut flags = 0i64;
    let Some(map) = obj else {
        let rank_tier = match kind {
            "gem" | "support" | "unique" => 0,
            _ => 1,
        };
        return MaterializedEntityCols {
            rank_tier,
            ..Default::default()
        };
    };
    match kind {
        "gem" | "support" => {
            let is_meta = json_str(map, "gem_type")
                .is_some_and(|gt| gt.eq_ignore_ascii_case("Meta"))
                || json_str_array_any(map, "tags", |t| t.eq_ignore_ascii_case("meta"))
                || json_str_array_any(map, "skill_types", |t| t.eq_ignore_ascii_case("Meta"))
                || json_str(map, "tag_string")
                    .is_some_and(|ts| ts.split(',').any(|p| p.trim().eq_ignore_ascii_case("meta")));
            if is_meta {
                flags |= ENTITY_FLAG_META_GEM;
            }
            if json_bool(map, "is_lineage") {
                flags |= ENTITY_FLAG_LINEAGE;
            }
            if json_bool(map, "hidden") {
                flags |= ENTITY_FLAG_HIDDEN;
            }
            MaterializedEntityCols {
                rank_tier: 0,
                flags,
                pob_id: json_str(map, "pob_id").unwrap_or(""),
                ..Default::default()
            }
        }
        "skill" => {
            if json_bool(map, "is_lineage") {
                flags |= ENTITY_FLAG_LINEAGE;
            }
            if json_bool(map, "hidden") {
                flags |= ENTITY_FLAG_HIDDEN;
            }
            MaterializedEntityCols {
                rank_tier: 1,
                flags,
                ..Default::default()
            }
        }
        "unique" => MaterializedEntityCols {
            rank_tier: 0,
            full_name: json_str(map, "full_name").unwrap_or(""),
            ..Default::default()
        },
        "base" => {
            if json_bool(map, "hidden") {
                flags |= ENTITY_FLAG_HIDDEN;
            }
            if json_str(map, "type")
                .or_else(|| json_str(map, "item_type"))
                .is_some_and(|t| t.eq_ignore_ascii_case("Prospero's Coin"))
            {
                flags |= ENTITY_FLAG_PROSPEROS_COIN_BASE;
            }
            MaterializedEntityCols {
                rank_tier: 1,
                flags,
                ..Default::default()
            }
        }
        _ => MaterializedEntityCols::default(),
    }
}
