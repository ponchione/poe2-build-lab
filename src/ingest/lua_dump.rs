use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::db::query::json_bool;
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

pub(super) fn json_str<'a>(map: &'a JsonMap<String, JsonValue>, key: &str) -> &'a str {
    map.get(key).and_then(JsonValue::as_str).unwrap_or("")
}

/// Collects the strings under `keys` in key order, flattening string arrays.
pub(super) fn json_strs<'a>(map: &'a JsonMap<String, JsonValue>, keys: &[&str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    for value in keys.iter().filter_map(|key| map.get(*key)) {
        match value {
            JsonValue::String(s) => out.push(s.as_str()),
            JsonValue::Array(arr) => out.extend(arr.iter().filter_map(JsonValue::as_str)),
            _ => {}
        }
    }
    out
}

fn is_meta_gem(map: &JsonMap<String, JsonValue>) -> bool {
    json_strs(map, &["gem_type", "tags", "skill_types"])
        .into_iter()
        .chain(json_str(map, "tag_string").split(',').map(str::trim))
        .any(|tag| tag.eq_ignore_ascii_case("meta"))
}

pub(super) fn compute_table_mat_cols_from_json<'a>(
    kind: &str,
    map: &'a JsonMap<String, JsonValue>,
) -> EntityMatCols<'a> {
    let is_gem = matches!(kind, "gem" | "support");
    let is_unique = kind == "unique";
    let mut flags = 0;
    if is_gem && is_meta_gem(map) {
        flags |= ENTITY_FLAG_META_GEM;
    }
    if (is_gem || kind == "skill") && json_bool(map, "is_lineage") {
        flags |= ENTITY_FLAG_LINEAGE;
    }
    if (is_gem || matches!(kind, "skill" | "base")) && json_bool(map, "hidden") {
        flags |= ENTITY_FLAG_HIDDEN;
    }
    if kind == "base"
        && map
            .get("type")
            .or_else(|| map.get("item_type"))
            .and_then(JsonValue::as_str)
            .is_some_and(|t| t.eq_ignore_ascii_case("Prospero's Coin"))
    {
        flags |= ENTITY_FLAG_PROSPEROS_COIN_BASE;
    }
    EntityMatCols {
        rank_tier: if is_gem || is_unique { 0 } else { 1 },
        flags,
        pob_id: if is_gem { json_str(map, "pob_id") } else { "" },
        full_name: if is_unique {
            json_str(map, "full_name")
        } else {
            ""
        },
        ascendancy_id: "",
    }
}
