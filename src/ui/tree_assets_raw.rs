use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value as JsonValue;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct RawSkilltreeExport {
    pub(super) classes: Vec<RawClassEntry>,
    pub(super) nodes: BTreeMap<String, RawGeometryNode>,
    pub(super) skill_overrides: BTreeMap<String, RawSkillOverride>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct RawClassEntry {
    pub name: String,
    pub ascendancies: Vec<RawAscendancyEntry>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct RawAscendancyEntry {
    pub id: String,
    pub name: Option<String>,
    pub offset_x: Option<f64>,
    pub offset_y: Option<f64>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct RawSkillOverride {
    pub icon: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct RawUnlockConstraint {
    pub ascendancy: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct RawGeometryNode {
    pub id: Option<JsonValue>,
    pub is_mastery: bool,
    pub icon: Option<String>,
    pub active_effect_image: Option<String>,
    pub group: Option<u32>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub unlock_constraint: Option<RawUnlockConstraint>,
    pub connections: Vec<RawConnectionEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RawConnectionEntry {
    pub to: RawNodeId,
    #[serde(default)]
    pub orbit: Option<i32>,
    #[serde(default)]
    pub orbit_x: Option<f64>,
    #[serde(default)]
    pub orbit_y: Option<f64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum RawNodeId {
    Str(String),
    Num(u32),
}

impl RawNodeId {
    pub(super) fn as_u32(&self) -> Option<u32> {
        match self {
            Self::Str(s) => s.parse().ok(),
            Self::Num(n) => Some(*n),
        }
    }
}
