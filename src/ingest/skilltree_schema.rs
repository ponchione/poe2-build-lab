use std::collections::{BTreeMap, HashMap};

use serde::Deserialize;
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::db::query::json_bool;
use crate::db::{
    CoverageLine, ENTITY_FLAG_ASCENDANCY, ENTITY_FLAG_ASCENDANCY_START,
    ENTITY_FLAG_BLANK_PLACEHOLDER, ENTITY_FLAG_HAS_RECIPE, ENTITY_FLAG_JEWEL_SOCKET,
    ENTITY_FLAG_KEYSTONE, ENTITY_FLAG_MASTERY, ENTITY_FLAG_NOTABLE, ENTITY_FLAG_STATLESS_MASTERY,
};

use super::lua_dump::{compute_table_mat_cols_from_json, json_str, json_strs};
use super::tables::EntityMatCols;
use super::types::PassiveCounts;
use super::util::clean_skilltree_stat_text;

#[derive(Debug, Deserialize)]
pub(super) struct LuaTreeDump {
    pub(super) classes: Vec<LuaTreeClass>,
    pub(super) passive_coverage: HashMap<String, LuaNodeCoverage>,
}

#[derive(Debug, Deserialize)]
pub(super) struct LuaTreeClass {
    pub(super) name: String,
    pub(super) integer_id: u32,
    pub(super) start_node_id: Option<u32>,
    #[serde(default)]
    pub(super) ascendancies: Vec<LuaTreeAscendancy>,
}

#[derive(Debug, Deserialize)]
pub(super) struct LuaTreeAscendancy {
    pub(super) ascend_class_id: u32,
    pub(super) internal_id: String,
    pub(super) start_node_id: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub(super) struct LuaNodeCoverage {
    pub(super) unknown: bool,
    pub(super) extra: bool,
    #[serde(default)]
    pub(super) no_radius: bool,
    #[serde(default)]
    pub(super) contain_jewel_socket: bool,
    #[serde(default)]
    pub(super) lines: Vec<CoverageLine>,
    #[serde(default)]
    pub(super) granted_skill_ids: Vec<String>,
    #[serde(default)]
    pub(super) overrides: HashMap<String, LuaNodeCoverage>,
    #[serde(default)]
    pub(super) variants: BTreeMap<String, LuaVariantCoverage>,
}

#[derive(Debug, Deserialize)]
pub(super) struct LuaVariantCoverage {
    #[serde(default)]
    pub(super) name: String,
    #[serde(default)]
    pub(super) lines: Vec<CoverageLine>,
}

#[derive(Debug, Deserialize)]
pub(super) struct SkilltreeExport {
    pub(super) classes: Vec<SkilltreeClass>,
    pub(super) nodes: BTreeMap<String, JsonValue>,
    #[serde(default, rename = "skillOverrides")]
    pub(super) skill_overrides: HashMap<String, JsonValue>,
}

#[derive(Debug, Deserialize)]
pub(super) struct SkilltreeClass {
    pub(super) name: String,
    #[serde(default)]
    pub(super) ascendancies: Vec<SkilltreeAscendancy>,
    #[serde(
        default,
        rename = "overridePairs",
        deserialize_with = "deserialize_override_pairs"
    )]
    pub(super) override_pairs: BTreeMap<String, u32>,
}

#[derive(Debug, Deserialize)]
pub(super) struct SkilltreeAscendancy {
    pub(super) id: String,
    #[serde(default)]
    pub(super) name: Option<String>,
    #[serde(
        default,
        rename = "overridePairs",
        deserialize_with = "deserialize_override_pairs"
    )]
    pub(super) override_pairs: BTreeMap<String, u32>,
}

/// GGG's `data.json` serializes empty `overridePairs` as `[]` and non-empty ones as `{nodeId: overrideId}`.
fn deserialize_override_pairs<'de, D>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, u32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match JsonValue::deserialize(deserializer)? {
        JsonValue::Null => Ok(BTreeMap::new()),
        JsonValue::Array(arr) if arr.is_empty() => Ok(BTreeMap::new()),
        pairs => serde_json::from_value(pairs).map_err(serde::de::Error::custom),
    }
}

fn has_non_empty_array(obj: &JsonMap<String, JsonValue>, key: &str) -> bool {
    obj.get(key)
        .and_then(JsonValue::as_array)
        .is_some_and(|a| !a.is_empty())
}

pub(super) fn tally_passive_flags(
    base_obj: &JsonMap<String, JsonValue>,
    counts: &mut PassiveCounts,
) {
    let bool_targets: [(&str, &mut usize); 10] = [
        ("isJewelSocket", &mut counts.jewel_sockets),
        ("isNotable", &mut counts.notables),
        ("isKeystone", &mut counts.keystones),
        ("isMastery", &mut counts.masteries),
        ("isGenericAttribute", &mut counts.generic_attributes),
        ("isBlighted", &mut counts.blighted),
        ("isFree", &mut counts.free_nodes),
        ("isMultipleChoiceVariant", &mut counts.variant_nodes),
        ("isMultipleChoice", &mut counts.multiple_choice_nodes),
        (
            "isMultipleChoiceOption",
            &mut counts.multiple_choice_options,
        ),
    ];
    for (key, dst) in bool_targets {
        if json_bool(base_obj, key) {
            *dst += 1;
        }
    }
    if base_obj
        .get("unlockConstraint")
        .is_some_and(|v| !v.is_null())
    {
        counts.unlock_constraints += 1;
    }
    if has_non_empty_array(base_obj, "recipe") {
        counts.anoint_recipes += 1;
    }
}

pub(super) fn compute_passive_mat_cols<'a>(
    obj: &'a JsonMap<String, JsonValue>,
    clean_stats: &[String],
) -> EntityMatCols<'a> {
    let mut flags = 0;
    for (key, bit) in [
        ("isKeystone", ENTITY_FLAG_KEYSTONE),
        ("isNotable", ENTITY_FLAG_NOTABLE),
        ("isMastery", ENTITY_FLAG_MASTERY),
        ("isJewelSocket", ENTITY_FLAG_JEWEL_SOCKET),
        ("isAscendancyStart", ENTITY_FLAG_ASCENDANCY_START),
        ("is_blank_placeholder", ENTITY_FLAG_BLANK_PLACEHOLDER),
    ] {
        if json_bool(obj, key) {
            flags |= bit;
        }
    }
    if json_bool(obj, "isMastery")
        && clean_stats.is_empty()
        && !has_non_empty_array(obj, "variantEffects")
    {
        flags |= ENTITY_FLAG_STATLESS_MASTERY;
    }
    if has_non_empty_array(obj, "recipe") {
        flags |= ENTITY_FLAG_HAS_RECIPE;
    }
    let ascendancy_id = json_str(obj, "ascendancyId");
    if !ascendancy_id.is_empty() {
        flags |= ENTITY_FLAG_ASCENDANCY;
    }
    let is_prominent = flags & (ENTITY_FLAG_KEYSTONE | ENTITY_FLAG_NOTABLE) != 0;
    EntityMatCols {
        rank_tier: if is_prominent { 0 } else { 2 },
        flags,
        pob_id: json_str(obj, "id"),
        full_name: "",
        ascendancy_id,
    }
}

pub(super) fn compute_entity_mat_cols_from_json<'a>(
    kind: &str,
    id: &'a str,
    obj: &'a JsonMap<String, JsonValue>,
) -> EntityMatCols<'a> {
    match kind {
        "passive" => {
            let mut clean_stats = extract_clean_stats(obj);
            if clean_stats.is_empty() {
                clean_stats = json_strs(obj, &["clean_stats"])
                    .into_iter()
                    .filter(|s| !s.trim().is_empty())
                    .map(ToString::to_string)
                    .collect();
            }
            let mut cols = compute_passive_mat_cols(obj, &clean_stats);
            if !obj.contains_key("id") {
                cols.pob_id = json_str(obj, "pob_id");
            }
            cols
        }
        "ascendancy" => {
            let payload_id = json_str(obj, "id");
            EntityMatCols {
                ascendancy_id: if payload_id.is_empty() {
                    id
                } else {
                    payload_id
                },
                ..Default::default()
            }
        }
        _ => compute_table_mat_cols_from_json(kind, obj),
    }
}

pub(super) fn extract_clean_stats(obj: &JsonMap<String, JsonValue>) -> Vec<String> {
    json_strs(obj, &["stats"])
        .into_iter()
        .flat_map(|raw| raw.split('\n'))
        .map(|line| clean_skilltree_stat_text(line.trim()))
        .filter(|line| !line.is_empty())
        .collect()
}

pub(super) fn build_passive_tags(
    obj: &JsonMap<String, JsonValue>,
    asc_id_to_meta: &HashMap<&str, (&str, &str)>,
    scope_tag: Option<&str>,
) -> String {
    let mut tags: Vec<&str> = Vec::new();
    for (key, tag) in [
        ("isKeystone", "keystone"),
        ("isNotable", "notable"),
        ("isJewelSocket", "jewel_socket"),
        ("isMastery", "mastery"),
        ("isGenericAttribute", "attribute"),
        ("isBlighted", "blighted"),
        ("isFree", "free"),
        ("isMultipleChoiceVariant", "variant"),
    ] {
        if json_bool(obj, key) {
            tags.push(tag);
        }
    }
    if obj.get("unlockConstraint").is_some_and(|v| !v.is_null()) {
        tags.push("unlock_constraint");
    }
    if has_non_empty_array(obj, "recipe") {
        tags.push("anointable");
    }
    if let Some(aid) = obj.get("ascendancyId").and_then(JsonValue::as_str) {
        tags.push("ascendancy");
        tags.push(aid);
        if let Some((aname, cname)) = asc_id_to_meta.get(aid) {
            tags.push(aname);
            tags.push(cname);
        }
    }
    if let Some(sc) = scope_tag {
        tags.push("override");
        tags.push(sc);
    }
    tags.join(" ")
}
