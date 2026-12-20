use std::collections::HashMap;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::db::IndexDb;

use super::client_log::infer_milestone_from_area;

/// High-level PoE 2 v1.0 zone classification derived from `WorldAreas.lua`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZoneCategory {
    Campaign,
    TrialSekhemas,
    TrialChaos,
    Conqueror,
    Pinnacle,
    Map,
    Hideout,
    Other,
}

impl ZoneCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Campaign => "campaign",
            Self::TrialSekhemas => "trial_sekhemas",
            Self::TrialChaos => "trial_chaos",
            Self::Conqueror => "conqueror",
            Self::Pinnacle => "pinnacle",
            Self::Map => "map",
            Self::Hideout => "hideout",
            Self::Other => "other",
        }
    }

    pub fn from_category_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "campaign" => Self::Campaign,
            "trial_sekhemas" => Self::TrialSekhemas,
            "trial_chaos" => Self::TrialChaos,
            "conqueror" => Self::Conqueror,
            "pinnacle" => Self::Pinnacle,
            "map" => Self::Map,
            "hideout" => Self::Hideout,
            _ => Self::Other,
        }
    }
}

/// Ground-truth PoE 2 v1.0 world area row loaded from `data/poe2.db`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldAreaInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub act: u8,
    #[serde(default)]
    pub level: u8,
    #[serde(default)]
    pub is_map: bool,
    #[serde(default)]
    pub is_hideout: bool,
    #[serde(default)]
    pub is_town: bool,
    #[serde(default = "default_other_category")]
    pub category: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub boss_varieties: Vec<String>,
}

fn default_other_category() -> String {
    "other".to_string()
}

impl WorldAreaInfo {
    pub fn zone_category(&self) -> ZoneCategory {
        ZoneCategory::from_category_str(&self.category)
    }
}

/// Resolved telemetry for a live `Client.txt` `ZoneEntered` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedZone {
    pub area_id: String,
    pub area_name: Option<String>,
    pub act: Option<u8>,
    pub area_level: u8,
    pub is_town: bool,
    pub is_hideout: bool,
    pub is_map: bool,
    pub category: ZoneCategory,
    pub zone_tag: String,
    pub inferred_milestone: Option<String>,
}

/// Normalize an area name for case-insensitive, leading-article-insensitive matching.
pub fn normalize_area_name(name: &str) -> String {
    let trimmed = name.trim().to_ascii_lowercase();
    let stripped = trimmed.strip_prefix("the ").unwrap_or(&trimmed);
    let mut out = String::with_capacity(stripped.len());
    let mut prev_space = true;
    for ch in stripped.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim_end().to_string()
}

fn milestone_for_campaign_act(act: u8) -> Option<&'static str> {
    match act {
        1 => Some("act1"),
        2 => Some("act2"),
        3 => Some("act3"),
        4 => Some("act4"),
        5 => Some("act5"),
        6 => Some("act6"),
        _ => None,
    }
}

fn infer_milestone_for_info(info: &WorldAreaInfo, effective_level: u8) -> Option<&'static str> {
    let cat = info.zone_category();
    match cat {
        ZoneCategory::Hideout | ZoneCategory::Other => None,
        ZoneCategory::Pinnacle | ZoneCategory::Map
            if effective_level < 65 && milestone_for_campaign_act(info.act).is_some() =>
        {
            milestone_for_campaign_act(info.act)
        }
        ZoneCategory::Pinnacle | ZoneCategory::Map => Some(if effective_level >= 75 {
            "endgame"
        } else {
            "early-maps"
        }),
        ZoneCategory::Conqueror => {
            if info.act >= 10 || info.is_map {
                Some(if effective_level >= 75 {
                    "endgame"
                } else {
                    "early-maps"
                })
            } else {
                milestone_for_campaign_act(info.act)
            }
        }
        ZoneCategory::TrialSekhemas | ZoneCategory::TrialChaos => {
            if effective_level >= 75 {
                Some("endgame")
            } else if effective_level >= 65 {
                Some("early-maps")
            } else {
                milestone_for_campaign_act(info.act)
            }
        }
        ZoneCategory::Campaign => milestone_for_campaign_act(info.act),
    }
}

/// In-memory lookup index over all `world_area` entities in `data/poe2.db`.
#[derive(Debug, Clone, Default)]
pub struct WorldAreaCatalog {
    by_id_lower: HashMap<String, WorldAreaInfo>,
    by_act_norm_name: HashMap<(u8, String), Vec<String>>,
}

impl WorldAreaCatalog {
    /// Load every `world_area` entity from `data/poe2.db` into memory.
    pub fn load_from_db(db: &IndexDb) -> Result<Self> {
        let mut stmt = db
            .connection()
            .prepare("SELECT json FROM entities WHERE kind = 'world_area'")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut by_id_lower = HashMap::with_capacity(600);
        let mut by_act_norm_name: HashMap<(u8, String), Vec<String>> = HashMap::with_capacity(600);
        for row in rows {
            let raw = row?;
            let Ok(info) = serde_json::from_str::<WorldAreaInfo>(&raw) else {
                continue;
            };
            if info.id.trim().is_empty() {
                continue;
            }
            let norm = normalize_area_name(&info.name);
            if !norm.is_empty() {
                let ids = by_act_norm_name.entry((info.act, norm)).or_default();
                if !ids.iter().any(|existing| existing == &info.id) {
                    ids.push(info.id.clone());
                }
            }
            by_id_lower.insert(info.id.to_ascii_lowercase(), info);
        }
        for ids in by_act_norm_name.values_mut() {
            ids.sort();
        }
        Ok(Self {
            by_id_lower,
            by_act_norm_name,
        })
    }

    pub fn len(&self) -> usize {
        self.by_id_lower.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_id_lower.is_empty()
    }

    pub fn get(&self, area_id: &str) -> Option<&WorldAreaInfo> {
        self.by_id_lower.get(&area_id.trim().to_ascii_lowercase())
    }

    pub fn find_ids_by_act_and_name(&self, act: u8, area_name: &str) -> Vec<String> {
        let norm = normalize_area_name(area_name);
        if norm.is_empty() {
            return Vec::new();
        }
        self.by_act_norm_name
            .get(&(act, norm))
            .cloned()
            .unwrap_or_default()
    }

    /// Resolve a `Client.txt` `area_id` and `area_level` to ground-truth name, act, milestone, and zone tag.
    pub fn resolve(&self, area_id: &str, runtime_level: u8) -> ResolvedZone {
        let trimmed = area_id.trim();
        if let Some(info) = self.get(trimmed) {
            let eff_level = if runtime_level > 0 {
                runtime_level
            } else {
                info.level
            };
            let category = info.zone_category();
            let act = (info.act > 0).then_some(info.act);
            let inferred_milestone = infer_milestone_for_info(info, eff_level).map(str::to_string);
            let area_name = (!info.name.trim().is_empty()).then(|| info.name.clone());
            return ResolvedZone {
                area_id: info.id.clone(),
                area_name,
                act,
                area_level: eff_level,
                is_town: info.is_town,
                is_hideout: info.is_hideout,
                is_map: info.is_map,
                category,
                zone_tag: category.as_str().to_string(),
                inferred_milestone,
            };
        }

        let lower = trimmed.to_ascii_lowercase();
        let is_hideout = lower.contains("hideout");
        let is_town = lower.ends_with("_town");
        let category = if is_hideout {
            ZoneCategory::Hideout
        } else if lower.starts_with("sanctum_") {
            ZoneCategory::TrialSekhemas
        } else if lower.starts_with("mapuberboss_") {
            ZoneCategory::Pinnacle
        } else if lower.starts_with("conquerors_") {
            ZoneCategory::Conqueror
        } else if lower.starts_with("map") || lower.starts_with("endgame") {
            ZoneCategory::Map
        } else if lower.starts_with("g1_")
            || lower.starts_with("g2_")
            || lower.starts_with("g3_")
            || lower.starts_with("g4_")
            || lower.starts_with("g5_")
            || lower.starts_with("g6_")
        {
            ZoneCategory::Campaign
        } else {
            ZoneCategory::Other
        };
        let inferred_milestone =
            infer_milestone_from_area(trimmed, runtime_level).map(str::to_string);
        ResolvedZone {
            area_id: trimmed.to_string(),
            area_name: None,
            act: None,
            area_level: runtime_level,
            is_town,
            is_hideout,
            is_map: matches!(category, ZoneCategory::Map | ZoneCategory::Pinnacle),
            category,
            zone_tag: category.as_str().to_string(),
            inferred_milestone,
        }
    }
}
