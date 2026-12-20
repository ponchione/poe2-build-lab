use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::db::{
    ENTITY_FLAG_HIDDEN, ENTITY_FLAG_LINEAGE, ENTITY_FLAG_META_GEM, ENTITY_FLAG_PROSPEROS_COIN_BASE,
};

use super::skilltree_schema::LuaTreeDump;
use super::tables::EntityMatCols;

#[derive(Debug, Deserialize)]
pub(super) struct LuaGamedataDump {
    pub(super) meta: LuaDumpMeta,
    #[serde(default)]
    pub(super) renamed_bases: BTreeMap<String, String>,
    pub(super) gems: Vec<JsonMap<String, JsonValue>>,
    pub(super) skills: Vec<JsonMap<String, JsonValue>>,
    pub(super) uniques: Vec<JsonMap<String, JsonValue>>,
    pub(super) bases: Vec<JsonMap<String, JsonValue>>,
    pub(super) mods: Vec<JsonMap<String, JsonValue>>,
    pub(super) quest_rewards: Vec<JsonMap<String, JsonValue>>,
    pub(super) config_options: Vec<JsonMap<String, JsonValue>>,
    pub(super) inventory_slots: Vec<JsonMap<String, JsonValue>>,
    #[serde(default)]
    pub(super) world_areas: Vec<JsonMap<String, JsonValue>>,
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

pub(super) fn json_str<'a>(map: &'a JsonMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    map.get(key).and_then(JsonValue::as_str)
}

pub(super) fn json_bool(map: &JsonMap<String, JsonValue>, key: &str) -> bool {
    map.get(key).and_then(JsonValue::as_bool).unwrap_or(false)
}

pub(super) fn json_str_iter<'a>(
    map: &'a JsonMap<String, JsonValue>,
    key: &str,
) -> impl Iterator<Item = &'a str> {
    map.get(key)
        .and_then(JsonValue::as_array)
        .into_iter()
        .flat_map(|arr| arr.iter().filter_map(JsonValue::as_str))
}

pub(super) fn compute_table_mat_cols_from_json<'a>(
    kind: &str,
    obj: Option<&'a JsonMap<String, JsonValue>>,
) -> EntityMatCols<'a> {
    let mut flags = 0i64;
    let Some(map) = obj else {
        let rank_tier = match kind {
            "gem" | "support" | "unique" => 0,
            _ => 1,
        };
        return EntityMatCols {
            rank_tier,
            ..Default::default()
        };
    };
    match kind {
        "gem" | "support" => {
            let is_meta = json_str(map, "gem_type")
                .is_some_and(|gt| gt.eq_ignore_ascii_case("Meta"))
                || json_str_iter(map, "tags").any(|t| t.eq_ignore_ascii_case("meta"))
                || json_str_iter(map, "skill_types").any(|t| t.eq_ignore_ascii_case("Meta"))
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
            EntityMatCols {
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
            EntityMatCols {
                rank_tier: 1,
                flags,
                ..Default::default()
            }
        }
        "unique" => EntityMatCols {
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
            EntityMatCols {
                rank_tier: 1,
                flags,
                ..Default::default()
            }
        }
        _ => EntityMatCols::default(),
    }
}
