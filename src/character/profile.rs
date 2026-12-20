use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::synergy::radar::DEFAULT_LEAGUE;

use super::store::{DEFAULT_ACTIVE_SPEC, DEFAULT_GUARDRAIL_PROFILE};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterProfile {
    pub schema_version: u32,
    pub slug: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_game_name: Option<String>,
    pub class: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy: Option<String>,
    #[serde(default = "default_league")]
    pub league: String,
    #[serde(default = "default_level_one")]
    pub current_level: u8,
    #[serde(default = "default_milestone_act1")]
    pub current_milestone: String,
    #[serde(default = "default_guardrail_profile")]
    pub guardrail_profile: String,
    #[serde(default = "default_active_spec")]
    pub active_spec: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub quest_flags: BTreeMap<String, bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub quest_choices: BTreeMap<String, String>,
    /// `Client.txt` timestamp of the last passive allocation applied to `live.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passive_log_cursor: Option<String>,
    /// Generic attribute nodes whose Str/Dex/Int choice the player confirmed (attribute prompt, Tree
    /// view toggle with an attribute, or a PoB2 code import). Other allocated ones are provisional.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confirmed_attribute_nodes: Vec<u32>,
    #[serde(default)]
    pub archived: bool,
    pub created_at: String,
    pub updated_at: String,
}

pub(super) fn default_league() -> String {
    DEFAULT_LEAGUE.to_string()
}
fn default_level_one() -> u8 {
    1
}
fn default_milestone_act1() -> String {
    "act1".to_string()
}
fn default_guardrail_profile() -> String {
    DEFAULT_GUARDRAIL_PROFILE.to_string()
}
fn default_active_spec() -> String {
    DEFAULT_ACTIVE_SPEC.to_string()
}
