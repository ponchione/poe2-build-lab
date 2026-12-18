use std::collections::{BTreeMap, HashMap};

use serde::Deserialize;
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::db::{
    ENTITY_FLAG_ASCENDANCY, ENTITY_FLAG_ASCENDANCY_START, ENTITY_FLAG_BLANK_PLACEHOLDER,
    ENTITY_FLAG_HAS_RECIPE, ENTITY_FLAG_JEWEL_SOCKET, ENTITY_FLAG_KEYSTONE, ENTITY_FLAG_MASTERY,
    ENTITY_FLAG_NOTABLE, ENTITY_FLAG_STATLESS_MASTERY,
};

use super::lua_dump::{LuaCoverageLine, compute_table_mat_cols_from_json};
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
    pub(super) lines: Vec<LuaCoverageLine>,
    #[serde(default)]
    pub(super) granted_skill_ids: Vec<String>,
    #[serde(default)]
    pub(super) overrides: HashMap<String, LuaNodeCoverage>,
    #[serde(default)]
    pub(super) variants: HashMap<String, LuaVariantCoverage>,
}

#[derive(Debug, Deserialize)]
pub(super) struct LuaVariantCoverage {
    #[serde(default)]
    pub(super) name: String,
    #[serde(default)]
    pub(super) lines: Vec<LuaCoverageLine>,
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
    let val = JsonValue::deserialize(deserializer)?;
    match val {
        JsonValue::Null => Ok(BTreeMap::new()),
        JsonValue::Array(arr) if arr.is_empty() => Ok(BTreeMap::new()),
        JsonValue::Object(map) => {
            let mut out = BTreeMap::new();
            for (k, v) in map {
                let id = match v {
                    JsonValue::Number(n) => n
                        .as_u64()
                        .and_then(|x| u32::try_from(x).ok())
                        .ok_or_else(|| {
                            serde::de::Error::custom(format!("invalid override id for {k}"))
                        })?,
                    JsonValue::String(s) => s.parse::<u32>().map_err(|_| {
                        serde::de::Error::custom(format!("invalid override id '{s}' for {k}"))
                    })?,
                    other => {
                        return Err(serde::de::Error::custom(format!(
                            "unexpected override id type for {k}: {other}"
                        )));
                    }
                };
                out.insert(k, id);
            }
            Ok(out)
        }
        other => Err(serde::de::Error::custom(format!(
            "expected object or empty array for overridePairs, got {other}"
        ))),
    }
}

pub(super) fn is_json_true(obj: &JsonMap<String, JsonValue>, key: &str) -> bool {
    obj.get(key).and_then(JsonValue::as_bool).unwrap_or(false)
}

pub(super) fn tally_passive_flags(
    base_obj: &JsonMap<String, JsonValue>,
    counts: &mut PassiveCounts,
) {
    if is_json_true(base_obj, "isJewelSocket") {
        counts.jewel_sockets += 1;
    }
    if is_json_true(base_obj, "isNotable") {
        counts.notables += 1;
    }
    if is_json_true(base_obj, "isKeystone") {
        counts.keystones += 1;
    }
    if is_json_true(base_obj, "isMastery") {
        counts.masteries += 1;
    }
    if is_json_true(base_obj, "isGenericAttribute") {
        counts.generic_attributes += 1;
    }
    if base_obj
        .get("unlockConstraint")
        .is_some_and(|v| !v.is_null())
    {
        counts.unlock_constraints += 1;
    }
    if is_json_true(base_obj, "isBlighted") {
        counts.blighted += 1;
    }
    if base_obj
        .get("recipe")
        .and_then(JsonValue::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        counts.anoint_recipes += 1;
    }
    if is_json_true(base_obj, "isFree") {
        counts.free_nodes += 1;
    }
    if is_json_true(base_obj, "isMultipleChoiceVariant") {
        counts.variant_nodes += 1;
    }
    if is_json_true(base_obj, "isMultipleChoice") {
        counts.multiple_choice_nodes += 1;
    }
    if is_json_true(base_obj, "isMultipleChoiceOption") {
        counts.multiple_choice_options += 1;
    }
}

pub(super) fn compute_passive_mat_cols(
    obj: &JsonMap<String, JsonValue>,
    clean_stats: &[String],
) -> (i64, i64) {
    let is_keystone = is_json_true(obj, "isKeystone");
    let is_notable = is_json_true(obj, "isNotable");
    let is_mastery = is_json_true(obj, "isMastery");
    let has_recipe = obj
        .get("recipe")
        .and_then(JsonValue::as_array)
        .is_some_and(|a| !a.is_empty());
    let has_variants = obj
        .get("variantEffects")
        .and_then(JsonValue::as_array)
        .is_some_and(|a| !a.is_empty());
    let is_statless_mastery = is_mastery && clean_stats.is_empty() && !has_variants;
    let mut flags = 0i64;
    if is_keystone {
        flags |= ENTITY_FLAG_KEYSTONE;
    }
    if is_notable {
        flags |= ENTITY_FLAG_NOTABLE;
    }
    if is_mastery {
        flags |= ENTITY_FLAG_MASTERY;
    }
    if is_statless_mastery {
        flags |= ENTITY_FLAG_STATLESS_MASTERY;
    }
    if has_recipe {
        flags |= ENTITY_FLAG_HAS_RECIPE;
    }
    if is_json_true(obj, "isJewelSocket") {
        flags |= ENTITY_FLAG_JEWEL_SOCKET;
    }
    if obj
        .get("ascendancyId")
        .and_then(JsonValue::as_str)
        .is_some_and(|s| !s.is_empty())
    {
        flags |= ENTITY_FLAG_ASCENDANCY;
    }
    if is_json_true(obj, "isAscendancyStart") {
        flags |= ENTITY_FLAG_ASCENDANCY_START;
    }
    if is_json_true(obj, "is_blank_placeholder") {
        flags |= ENTITY_FLAG_BLANK_PLACEHOLDER;
    }
    let rank_tier = if is_keystone || is_notable { 0 } else { 2 };
    (rank_tier, flags)
}

pub(super) struct MaterializedEntityCols<'a> {
    pub(super) rank_tier: i64,
    pub(super) flags: i64,
    pub(super) pob_id: &'a str,
    pub(super) full_name: &'a str,
    pub(super) ascendancy_id: &'a str,
}

impl Default for MaterializedEntityCols<'_> {
    fn default() -> Self {
        Self {
            rank_tier: 1,
            flags: 0,
            pob_id: "",
            full_name: "",
            ascendancy_id: "",
        }
    }
}

pub(super) fn compute_entity_mat_cols_from_json<'a>(
    kind: &str,
    id: &'a str,
    obj: Option<&'a JsonMap<String, JsonValue>>,
) -> MaterializedEntityCols<'a> {
    match kind {
        "passive" => {
            if let Some(map) = obj {
                let mut clean_stats = extract_clean_stats(map);
                if clean_stats.is_empty()
                    && let Some(arr) = map.get("clean_stats").and_then(JsonValue::as_array)
                {
                    clean_stats = arr
                        .iter()
                        .filter_map(JsonValue::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(ToString::to_string)
                        .collect();
                }
                let (rank_tier, flags) = compute_passive_mat_cols(map, &clean_stats);
                let pob_id = map
                    .get("id")
                    .or_else(|| map.get("pob_id"))
                    .and_then(JsonValue::as_str)
                    .unwrap_or("");
                let ascendancy_id = map
                    .get("ascendancyId")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("");
                MaterializedEntityCols {
                    rank_tier,
                    flags,
                    pob_id,
                    full_name: "",
                    ascendancy_id,
                }
            } else {
                MaterializedEntityCols {
                    rank_tier: 2,
                    ..Default::default()
                }
            }
        }
        "ascendancy" => MaterializedEntityCols {
            rank_tier: 0,
            ascendancy_id: obj
                .and_then(|m| m.get("id").and_then(JsonValue::as_str))
                .filter(|s| !s.is_empty())
                .unwrap_or(id),
            ..Default::default()
        },
        _ => compute_table_mat_cols_from_json(kind, obj),
    }
}

pub(super) fn extract_clean_stats(obj: &JsonMap<String, JsonValue>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = obj.get("stats").and_then(JsonValue::as_array) {
        for raw in arr.iter().filter_map(JsonValue::as_str) {
            for piece in raw.split('\n') {
                let cleaned = clean_skilltree_stat_text(piece.trim());
                if !cleaned.is_empty() {
                    out.push(cleaned);
                }
            }
        }
    }
    out
}

pub(super) fn build_passive_tags(
    obj: &JsonMap<String, JsonValue>,
    asc_id: Option<&str>,
    asc_id_to_meta: &HashMap<&str, (&str, &str)>,
    scope_tag: Option<&str>,
) -> String {
    let mut tags: Vec<String> = Vec::new();
    if is_json_true(obj, "isKeystone") {
        tags.push("keystone".to_string());
    }
    if is_json_true(obj, "isNotable") {
        tags.push("notable".to_string());
    }
    if is_json_true(obj, "isJewelSocket") {
        tags.push("jewel_socket".to_string());
    }
    if is_json_true(obj, "isMastery") {
        tags.push("mastery".to_string());
    }
    if is_json_true(obj, "isGenericAttribute") {
        tags.push("attribute".to_string());
    }
    if is_json_true(obj, "isBlighted") {
        tags.push("blighted".to_string());
    }
    if is_json_true(obj, "isFree") {
        tags.push("free".to_string());
    }
    if is_json_true(obj, "isMultipleChoiceVariant") {
        tags.push("variant".to_string());
    }
    if obj.get("unlockConstraint").is_some_and(|v| !v.is_null()) {
        tags.push("unlock_constraint".to_string());
    }
    if obj
        .get("recipe")
        .and_then(JsonValue::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        tags.push("anointable".to_string());
    }
    if let Some(aid) = asc_id {
        tags.push("ascendancy".to_string());
        tags.push(aid.to_string());
        if let Some((aname, cname)) = asc_id_to_meta.get(aid) {
            tags.push((*aname).to_string());
            tags.push((*cname).to_string());
        }
    }
    if let Some(sc) = scope_tag {
        tags.push("override".to_string());
        tags.push(sc.to_string());
    }
    tags.join(" ")
}
