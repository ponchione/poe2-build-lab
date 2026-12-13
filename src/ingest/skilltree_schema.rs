use std::collections::{BTreeMap, HashMap};

use serde::Deserialize;
use serde_json::Value as JsonValue;

use super::lua_dump::LuaCoverageLine;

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
    pub(super) lines: Vec<LuaCoverageLine>,
    #[serde(default)]
    pub(super) overrides: HashMap<String, LuaNodeCoverage>,
    #[serde(default)]
    pub(super) variants: HashMap<String, LuaVariantCoverage>,
}

#[derive(Debug, Deserialize)]
pub(super) struct LuaVariantCoverage {
    #[serde(default)]
    pub(super) name: String,
    pub(super) unknown: bool,
    pub(super) extra: bool,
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
