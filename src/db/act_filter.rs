use std::borrow::Cow;
use std::collections::HashMap;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::db::IndexDb;

#[derive(Default, Deserialize)]
#[serde(default)]
struct LeanLevelReq {
    #[serde(rename = "levelRequirement")]
    level_requirement: u64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LeanBaseReq {
    level: u64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LeanActFilterJson<'a> {
    tier: Option<f64>,
    is_lineage: bool,
    legacy: bool,
    hidden: bool,
    level_1: LeanLevelReq,
    req: LeanBaseReq,
    #[serde(borrow)]
    raw: Cow<'a, str>,
    #[serde(borrow)]
    base_name: Cow<'a, str>,
    level: u64,
    act: u64,
    #[serde(borrow, rename = "ascendancyId")]
    ascendancy_id: Cow<'a, str>,
    #[serde(borrow, rename = "ascendancyName")]
    ascendancy_name: Cow<'a, str>,
}

/// Act-level availability bounds derived from a canonical milestone profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActFilter {
    pub milestone: String,
    pub act: u8,
    pub max_level: u8,
    pub max_gem_level: u32,
    pub max_support_tier: u32,
    pub allow_lineage_supports: bool,
    pub allow_ascendancy: bool,
}

impl ActFilter {
    /// Returns true if a support gem with the given `tier` and `is_lineage` flag is available in this act.
    pub fn allows_support_tier(&self, tier: Option<f64>, is_lineage: bool) -> bool {
        if is_lineage {
            return self.allow_lineage_supports;
        }
        match tier {
            None => true,
            Some(t) => {
                let rounded = t.round().max(0.0) as u32;
                if rounded == 0 {
                    self.allow_lineage_supports
                } else {
                    rounded <= self.max_support_tier
                }
            }
        }
    }

    fn fast_path(&self, kind: &str) -> Option<bool> {
        if kind == "ascendancy" {
            return Some(self.allow_ascendancy);
        }
        if kind == "passive" && self.allow_ascendancy {
            return Some(true);
        }
        if !matches!(
            kind,
            "gem" | "support" | "base" | "unique" | "mod" | "quest_reward" | "passive"
        ) {
            return Some(true);
        }
        None
    }

    /// Returns true if an indexed entity row `(kind, json)` is available by this act split.
    pub fn allows_entity(
        &self,
        kind: &str,
        json: &JsonValue,
        base_levels: Option<&HashMap<String, u8>>,
    ) -> bool {
        self.allows_parsed(kind, || LeanActFilterJson::deserialize(json), base_levels)
    }

    /// Parses raw JSON via a lean borrowed projection only for entity kinds that require inspection.
    pub fn allows_entity_str(
        &self,
        kind: &str,
        json_str: &str,
        base_levels: Option<&HashMap<String, u8>>,
    ) -> bool {
        self.allows_parsed(kind, || serde_json::from_str(json_str), base_levels)
    }

    fn allows_parsed<'a>(
        &self,
        kind: &str,
        parse: impl FnOnce() -> serde_json::Result<LeanActFilterJson<'a>>,
        base_levels: Option<&HashMap<String, u8>>,
    ) -> bool {
        if let Some(res) = self.fast_path(kind) {
            return res;
        }
        let Ok(val) = parse() else {
            return true;
        };
        match kind {
            "gem" => {
                val.tier.unwrap_or(0.0).round() <= f64::from(self.max_gem_level)
                    && val.level_1.level_requirement <= u64::from(self.max_level)
            }
            "support" => {
                !val.legacy
                    && !val.hidden
                    && self.allows_support_tier(val.tier, val.is_lineage)
                    && val.level_1.level_requirement <= u64::from(self.max_level)
            }
            "base" => val.req.level <= u64::from(self.max_level),
            "unique" => {
                let raw_lvl = parse_raw_level_requirement(&val.raw).unwrap_or(0);
                let base_lvl = base_levels
                    .and_then(|map| map.get(&val.base_name.trim().to_ascii_lowercase()))
                    .copied()
                    .unwrap_or(0);
                raw_lvl.max(base_lvl) <= self.max_level
            }
            "mod" => val.level <= u64::from(self.max_level),
            "quest_reward" => val.act <= u64::from(self.act),
            "passive" => {
                val.ascendancy_id.trim().is_empty() && val.ascendancy_name.trim().is_empty()
            }
            _ => true,
        }
    }
}

/// Loads lowercase base-item name to required character level mapping for unique-item act filtering.
pub fn load_base_level_requirements(db: &IndexDb) -> Result<HashMap<String, u8>> {
    let rows: Vec<(String, i64)> = db.rows(
        "SELECT name, json_extract(json, '$.req.level') AS level FROM entities \
         WHERE kind = 'base' AND scope = '' AND level > 0",
        [],
    )?;
    let mut map = HashMap::with_capacity(2048);
    for (name, level) in rows {
        let clamped = level.min(100) as u8;
        map.entry(name.trim().to_ascii_lowercase())
            .and_modify(|cur: &mut u8| *cur = (*cur).min(clamped))
            .or_insert(clamped);
    }
    Ok(map)
}

fn parse_raw_level_requirement(raw: &str) -> Option<u8> {
    let mut max_req: Option<u8> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        let rest = trimmed
            .strip_prefix("Requires Level ")
            .or_else(|| trimmed.strip_prefix("LevelReq:"))
            .map(str::trim);
        if let Some(val_str) = rest {
            let digits: String = val_str.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(parsed) = digits.parse::<u8>() {
                max_req = Some(max_req.map_or(parsed, |cur| cur.max(parsed)));
            }
        }
    }
    max_req
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn act1_filter() -> ActFilter {
        ActFilter {
            milestone: "act1".to_string(),
            act: 1,
            max_level: 16,
            max_gem_level: 5,
            max_support_tier: 1,
            allow_lineage_supports: false,
            allow_ascendancy: false,
        }
    }

    #[test]
    fn act_filter_gates_gems_supports_uniques_mods_quests_and_ascendancy() {
        let af = act1_filter();
        let mut bases = HashMap::new();
        bases.insert("siphoning wand".to_string(), 65);
        bases.insert("wooden club".to_string(), 1);

        assert!(af.allows_entity(
            "gem",
            &json!({"tier": 3.0, "level_1": {"levelRequirement": 0}}),
            None
        ));
        assert!(!af.allows_entity(
            "gem",
            &json!({"tier": 11.0, "level_1": {"levelRequirement": 0}}),
            None
        ));

        assert!(af.allows_entity("support", &json!({"tier": 1.0, "is_lineage": false}), None));
        assert!(!af.allows_entity("support", &json!({"tier": 3.0, "is_lineage": false}), None));
        assert!(!af.allows_entity("support", &json!({"tier": 0.0, "is_lineage": true}), None));
        assert!(!af.allows_entity("support", &json!({"tier": 0.0, "is_lineage": false}), None));
        assert!(!af.allows_entity(
            "support",
            &json!({"tier": 1.0, "is_lineage": false, "legacy": true}),
            None
        ));

        let endgame = ActFilter {
            milestone: "endgame".to_string(),
            act: 6,
            max_level: 92,
            max_gem_level: 20,
            max_support_tier: 99,
            allow_lineage_supports: true,
            allow_ascendancy: true,
        };
        assert!(endgame.allows_entity("support", &json!({"tier": 0.0, "is_lineage": true}), None));
        assert!(endgame.allows_entity("support", &json!({"tier": 0.0, "is_lineage": false}), None));
        assert!(!endgame.allows_entity(
            "support",
            &json!({"tier": 0.0, "is_lineage": false, "legacy": true}),
            None
        ));
        assert!(!endgame.allows_entity(
            "support",
            &json!({"tier": 1.0, "is_lineage": false, "hidden": true}),
            None
        ));

        assert!(af.allows_entity(
            "unique",
            &json!({"base_name": "Wooden Club", "raw": "Rarity: UNIQUE"}),
            Some(&bases)
        ));
        assert!(!af.allows_entity(
            "unique",
            &json!({"base_name": "Siphoning Wand", "raw": "Requires Level 65"}),
            Some(&bases)
        ));

        assert!(af.allows_entity("mod", &json!({"level": 12}), None));
        assert!(!af.allows_entity("mod", &json!({"level": 45}), None));

        assert!(af.allows_entity("quest_reward", &json!({"act": 1}), None));
        assert!(!af.allows_entity("quest_reward", &json!({"act": 3}), None));

        assert!(!af.allows_entity("ascendancy", &json!({"id": "Ranger1"}), None));
        assert!(!af.allows_entity("passive", &json!({"ascendancyId": "Ranger1"}), None));
        assert!(af.allows_entity("passive", &json!({"name": "Shock Chance"}), None));
    }
}
