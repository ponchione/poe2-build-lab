use std::collections::{BTreeMap, HashMap};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, MilestoneContext};
use crate::character::validate::non_empty_trimmed;
use crate::db::IndexDb;

use super::world_areas::WorldAreaCatalog;

/// Steam achievement ids that `Client.txt` logs when a campaign quest reward passive is used,
/// paired with the quest flag they prove. Only ids observed in a real log belong here.
const ACHIEVEMENT_QUEST_REWARDS: &[(&str, &str)] =
    &[("FRGemSkull1", "QuestFlagRewardPassiveSpiritDraught1Used")];

/// Variant choice entry for an `isMultipleChoiceVariant` campaign quest passive node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestVariantOption {
    pub effect_id: u32,
    pub name: String,
    pub label: String,
    #[serde(default)]
    pub stats: Vec<String>,
}

fn de_u8_or_null<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<u8, D::Error> {
    Ok(Option::<u8>::deserialize(d)?.unwrap_or(0))
}

/// Ground-truth campaign permanent quest reward entry joined with `WorldAreas.lua` IDs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuestRewardEntry {
    pub id: String,
    pub index: usize,
    #[serde(deserialize_with = "de_u8_or_null")]
    pub act: u8,
    pub description: String,
    pub area: String,
    pub area_ids: Vec<String>,
    pub info: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stat: Option<String>,
    pub options: Vec<String>,
    pub variant_options: Vec<QuestVariantOption>,
    pub quest_points: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area_level: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passive_node_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passive_string_id: Option<String>,
    pub is_overlay_hint: bool,
    pub upstream_drift: bool,
}

impl QuestRewardEntry {
    pub fn is_choice(&self) -> bool {
        !self.options.is_empty()
    }

    pub fn resolve_variant_effect_id(&self, choice: &str) -> Option<u32> {
        let trimmed = choice.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
            return None;
        }
        if let Ok(eid) = trimmed.parse::<u32>()
            && self.variant_options.iter().any(|opt| opt.effect_id == eid)
        {
            return Some(eid);
        }
        self.variant_options
            .iter()
            .find(|opt| {
                opt.label.eq_ignore_ascii_case(trimmed)
                    || (!opt.name.is_empty() && opt.name.eq_ignore_ascii_case(trimmed))
            })
            .map(|opt| opt.effect_id)
    }

    pub fn summary_label(&self) -> String {
        if let Some(stat) = non_empty_trimmed(self.stat.as_deref()) {
            return stat.to_string();
        }
        if !self.options.is_empty() {
            return format!("Choose 1 of {} rewards", self.options.len());
        }
        if self.quest_points > 0 {
            return format!("+{} Weapon Set Passive Skill Points", self.quest_points);
        }
        self.info.clone()
    }
}

/// Per-character status for one permanent campaign quest reward.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestRewardStatus {
    #[serde(flatten)]
    pub entry: QuestRewardEntry,
    pub claimed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_option: Option<String>,
}

/// Complete campaign permanent quest-reward checklist shown in the Tree Steps drawer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestTrackerView {
    pub entries: Vec<QuestRewardStatus>,
    pub claimed_count: usize,
    pub total_count: usize,
    pub earned_ws_points: u32,
    pub total_ws_points: u32,
}

/// Live alert emitted over SSE `quest_zone` when entering an area with unclaimed permanent rewards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestZoneAlert {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    pub area_id: String,
    pub area_name: String,
    pub act: u8,
    pub rewards: Vec<QuestRewardStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dialogue_hint: Option<String>,
}

/// In-memory catalog of all campaign quest rewards joined against [`WorldAreaCatalog`].
#[derive(Debug, Clone, Default)]
pub struct QuestRewardCatalog {
    entries: Vec<QuestRewardEntry>,
    by_id: HashMap<String, usize>,
    by_area_id_lower: HashMap<String, Vec<usize>>,
}

impl QuestRewardCatalog {
    /// Load `quest_reward` entities from `data/poe2.db` and resolve their `WorldAreas.lua` zone IDs.
    pub fn load_from_db(db: &IndexDb, world_areas: &WorldAreaCatalog) -> Result<Self> {
        let mut stmt = db
            .connection()
            .prepare("SELECT json FROM entities WHERE kind = 'quest_reward'")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut entries = Vec::new();
        for row in rows {
            let Ok(mut entry) = serde_json::from_str::<QuestRewardEntry>(&row?) else {
                continue;
            };
            if entry.id.trim().is_empty() {
                continue;
            }
            entry.area_ids = entry
                .area_ids
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if entry.area_ids.is_empty() && entry.act > 0 {
                entry.area_ids = world_areas.find_ids_by_act_and_name(entry.act, &entry.area);
            }
            entry.upstream_drift = !entry.is_overlay_hint
                && entry.quest_points == 0
                && entry.act <= 6
                && entry.area_ids.is_empty();
            entries.push(entry);
        }
        entries.sort_by_key(|e| (e.act, e.is_overlay_hint, e.index, e.id.clone()));

        let mut by_id = HashMap::with_capacity(entries.len());
        let mut by_area_id_lower: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, entry) in entries.iter().enumerate() {
            by_id.insert(entry.id.clone(), idx);
            for area_id in &entry.area_ids {
                by_area_id_lower
                    .entry(area_id.to_ascii_lowercase())
                    .or_default()
                    .push(idx);
            }
        }
        Ok(Self {
            entries,
            by_id,
            by_area_id_lower,
        })
    }

    pub fn get(&self, quest_id: &str) -> Option<&QuestRewardEntry> {
        self.by_id
            .get(quest_id.trim())
            .map(|&idx| &self.entries[idx])
    }

    pub fn quest_for_achievement(&self, achievement_id: &str) -> Option<&QuestRewardEntry> {
        let (_, quest_id) = ACHIEVEMENT_QUEST_REWARDS
            .iter()
            .find(|&&(id, _)| id == achievement_id)?;
        self.get(quest_id)
    }

    pub fn entry_status(
        entry: &QuestRewardEntry,
        quest_flags: &BTreeMap<String, bool>,
        quest_choices: &BTreeMap<String, String>,
    ) -> QuestRewardStatus {
        let selected_option = if entry.is_choice() {
            quest_choices
                .get(&entry.id)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none"))
                .map(ToOwned::to_owned)
        } else {
            None
        };
        let claimed = if entry.is_choice() {
            selected_option.is_some()
        } else {
            quest_flags.get(&entry.id).copied().unwrap_or(false)
        };
        QuestRewardStatus {
            entry: entry.clone(),
            claimed,
            selected_option,
        }
    }

    pub fn build_tracker_view(
        &self,
        quest_flags: &BTreeMap<String, bool>,
        quest_choices: &BTreeMap<String, String>,
    ) -> QuestTrackerView {
        let mut statuses = Vec::with_capacity(self.entries.len());
        let mut claimed_count = 0usize;
        let mut total_count = 0usize;
        let mut earned_ws_points = 0u32;
        let mut total_ws_points = 0u32;

        for entry in &self.entries {
            let status = Self::entry_status(entry, quest_flags, quest_choices);
            if !entry.is_overlay_hint {
                total_count += 1;
                total_ws_points += u32::from(entry.quest_points);
                if status.claimed {
                    claimed_count += 1;
                    earned_ws_points += u32::from(entry.quest_points);
                }
            }
            statuses.push(status);
        }

        QuestTrackerView {
            entries: statuses,
            claimed_count,
            total_count,
            earned_ws_points,
            total_ws_points,
        }
    }

    pub fn unclaimed_for_area(
        &self,
        area_id: &str,
        quest_flags: &BTreeMap<String, bool>,
        quest_choices: &BTreeMap<String, String>,
    ) -> Vec<QuestRewardStatus> {
        let Some(indices) = self
            .by_area_id_lower
            .get(&area_id.trim().to_ascii_lowercase())
        else {
            return Vec::new();
        };
        indices
            .iter()
            .map(|&idx| Self::entry_status(&self.entries[idx], quest_flags, quest_choices))
            .filter(|st| !st.claimed)
            .collect()
    }

    /// Passively check whether a spoken NPC/boss line matches an unclaimed reward in `area_id`.
    pub fn match_dialogue_hint(
        &self,
        area_id: &str,
        speaker: &str,
        quest_flags: &BTreeMap<String, bool>,
        quest_choices: &BTreeMap<String, String>,
    ) -> Option<String> {
        let clean_speaker = speaker.trim().to_ascii_lowercase();
        if clean_speaker.len() < 3 {
            return None;
        }
        let unclaimed = self.unclaimed_for_area(area_id, quest_flags, quest_choices);
        for st in unclaimed {
            let info_lower = st.entry.info.trim().to_ascii_lowercase();
            let first_token = info_lower.split([' ', ',', '\'']).next().unwrap_or("");
            let matches = (!info_lower.is_empty()
                && (clean_speaker.contains(&info_lower) || info_lower.contains(&clean_speaker)))
                || (first_token.len() >= 4 && clean_speaker.contains(first_token));
            if matches {
                return Some(format!(
                    "{speaker} spoke in {} — mark {} claimed when finished",
                    st.entry.area, st.entry.info
                ));
            }
        }
        None
    }

    /// Apply explicit character quest passive allocations onto `spec.tree` for live PoB2 evaluation.
    pub fn apply_character_quest_overrides(
        &self,
        spec: &mut BuildSpec,
        milestone_ctx: &MilestoneContext,
        quest_flags: &BTreeMap<String, bool>,
        quest_choices: &BTreeMap<String, String>,
    ) {
        let reached = |entry: &QuestRewardEntry| entry.act <= milestone_ctx.act;
        for (quest_id, &claimed) in quest_flags {
            if let Some(entry) = self.get(quest_id).filter(|e| !e.is_choice()) {
                set_quest_passive(spec, entry, claimed && reached(entry), None);
            }
        }
        for (quest_id, choice) in quest_choices {
            if let Some(entry) = self.get(quest_id).filter(|e| e.is_choice()) {
                set_quest_passive(spec, entry, reached(entry), Some(choice));
            }
        }
    }

    /// Sync one quest reward update into a `live.toml` `BuildSpec`'s `[tree]` passive allocations.
    pub fn sync_live_spec_quest_reward(
        &self,
        live_spec: &mut BuildSpec,
        quest_id: &str,
        claimed: bool,
        option: Option<&str>,
    ) -> bool {
        self.get(quest_id)
            .is_some_and(|entry| set_quest_passive(live_spec, entry, claimed, option))
    }
}

/// Allocates the passive node a quest reward grants while it is claimed, and removes it otherwise.
/// A choice reward also needs an `option` that names one of its variants. Returns `false` when the
/// reward grants no passive node.
fn set_quest_passive(
    spec: &mut BuildSpec,
    entry: &QuestRewardEntry,
    claimed: bool,
    option: Option<&str>,
) -> bool {
    let Some(nid) = entry.passive_node_id else {
        return false;
    };
    let variant = option
        .filter(|_| entry.is_choice())
        .and_then(|choice| entry.resolve_variant_effect_id(choice));
    let allocated = claimed && (variant.is_some() || !entry.is_choice());

    let tree = &mut spec.tree;
    tree.weapon_set_1.retain(|&id| id != nid);
    tree.weapon_set_2.retain(|&id| id != nid);
    tree.weapon_set_3.retain(|&id| id != nid);
    if !allocated {
        tree.nodes.retain(|&id| id != nid);
        tree.variants.remove(&nid);
    } else if !tree.nodes.contains(&nid) {
        tree.nodes.push(nid);
    }
    if allocated && let Some(effect_id) = variant {
        tree.variants.insert(nid, effect_id);
    }
    true
}
