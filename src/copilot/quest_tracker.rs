use std::collections::{BTreeMap, HashMap};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, ConfigValue, MilestoneContext};
use crate::db::IndexDb;

use super::world_areas::WorldAreaCatalog;

/// Ground-truth campaign permanent quest reward entry joined with `WorldAreas.lua` IDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestRewardEntry {
    pub id: String,
    pub index: usize,
    pub act: u8,
    pub description: String,
    pub area: String,
    #[serde(default)]
    pub area_ids: Vec<String>,
    pub info: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stat: Option<String>,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub quest_points: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_level: Option<u8>,
    #[serde(default)]
    pub use_config: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_var: Option<String>,
    #[serde(default)]
    pub is_overlay_hint: bool,
    #[serde(default)]
    pub upstream_drift: bool,
}

impl QuestRewardEntry {
    pub fn is_choice(&self) -> bool {
        !self.options.is_empty()
    }

    pub fn summary_label(&self) -> String {
        if let Some(stat) = self
            .stat
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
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

/// Complete campaign permanent quest-reward checklist rendered in the Co-Pilot panel.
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

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawQuestRewardJson {
    id: String,
    index: usize,
    act: Option<u8>,
    description: String,
    area: String,
    area_ids: Vec<String>,
    info: String,
    stat: Option<String>,
    options: Vec<String>,
    quest_points: u8,
    area_level: Option<u8>,
    use_config: bool,
    config_var: Option<String>,
    is_overlay_hint: bool,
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
            let raw = row?;
            let Ok(parsed) = serde_json::from_str::<RawQuestRewardJson>(&raw) else {
                continue;
            };
            if parsed.id.trim().is_empty() {
                continue;
            }
            let act = parsed.act.unwrap_or(0);
            let mut area_ids: Vec<String> = parsed
                .area_ids
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if area_ids.is_empty() && act > 0 {
                area_ids = world_areas.find_ids_by_act_and_name(act, &parsed.area);
            }
            let upstream_drift = !parsed.is_overlay_hint && area_ids.is_empty();
            entries.push(QuestRewardEntry {
                id: parsed.id,
                index: parsed.index,
                act,
                description: parsed.description,
                area: parsed.area,
                area_ids,
                info: parsed.info,
                stat: parsed.stat,
                options: parsed.options,
                quest_points: parsed.quest_points,
                area_level: parsed.area_level,
                use_config: parsed.use_config,
                config_var: parsed.config_var,
                is_overlay_hint: parsed.is_overlay_hint,
                upstream_drift,
            });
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

    pub fn entries(&self) -> &[QuestRewardEntry] {
        &self.entries
    }

    pub fn get(&self, quest_id: &str) -> Option<&QuestRewardEntry> {
        self.by_id
            .get(quest_id.trim())
            .map(|&idx| &self.entries[idx])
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

    /// Apply explicit character quest overrides onto `spec.config` and `milestone_ctx` for live PoB2 evaluation.
    pub fn apply_character_quest_overrides(
        &self,
        spec: &mut BuildSpec,
        milestone_ctx: &mut MilestoneContext,
        quest_flags: &BTreeMap<String, bool>,
        quest_choices: &BTreeMap<String, String>,
    ) {
        for (quest_id, &claimed) in quest_flags {
            let Some(entry) = self.get(quest_id) else {
                continue;
            };
            if entry.use_config
                && !entry.is_choice()
                && let Some(var) = entry.config_var.as_deref()
            {
                milestone_ctx.quest_rewards.insert(var.to_string(), claimed);
                spec.config
                    .insert(var.to_string(), ConfigValue::Bool(claimed));
            }
        }
        for (quest_id, choice) in quest_choices {
            let Some(entry) = self.get(quest_id) else {
                continue;
            };
            if entry.use_config
                && entry.is_choice()
                && entry.act <= milestone_ctx.act
                && let Some(var) = entry.config_var.as_deref()
            {
                let trimmed = choice.trim();
                if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
                    spec.config
                        .insert(var.to_string(), ConfigValue::String("None".to_string()));
                } else if entry.options.iter().any(|opt| opt == trimmed) {
                    spec.config
                        .insert(var.to_string(), ConfigValue::String(trimmed.to_string()));
                }
            }
        }
    }

    /// Sync one quest reward update into a `live.toml` `BuildSpec`'s `[config]` section when applicable.
    pub fn sync_live_spec_quest_config(
        &self,
        live_spec: &mut BuildSpec,
        quest_id: &str,
        claimed: bool,
        option: Option<&str>,
    ) -> bool {
        let Some(entry) = self.get(quest_id) else {
            return false;
        };
        if !entry.use_config {
            return false;
        }
        let Some(var) = entry.config_var.as_deref() else {
            return false;
        };
        if entry.is_choice() {
            let val = option
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none"))
                .unwrap_or("None");
            live_spec
                .config
                .insert(var.to_string(), ConfigValue::String(val.to_string()));
            true
        } else {
            live_spec
                .config
                .insert(var.to_string(), ConfigValue::Bool(claimed));
            true
        }
    }
}
