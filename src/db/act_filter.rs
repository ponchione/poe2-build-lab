use std::borrow::Cow;
use std::collections::HashMap;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::db::IndexDb;

#[derive(Deserialize)]
struct LeanLevelReq {
    #[serde(default, rename = "levelRequirement")]
    level_requirement: Option<u64>,
}

#[derive(Deserialize)]
struct LeanBaseReq {
    #[serde(default)]
    level: Option<u64>,
}

#[derive(Deserialize)]
struct LeanActFilterJson<'a> {
    #[serde(default)]
    tier: Option<f64>,
    #[serde(default)]
    is_lineage: Option<bool>,
    #[serde(default)]
    legacy: Option<bool>,
    #[serde(default)]
    hidden: Option<bool>,
    #[serde(default)]
    level_1: Option<LeanLevelReq>,
    #[serde(default)]
    req: Option<LeanBaseReq>,
    #[serde(default, borrow)]
    raw: Option<Cow<'a, str>>,
    #[serde(default, borrow)]
    base_name: Option<Cow<'a, str>>,
    #[serde(default)]
    level: Option<u64>,
    #[serde(default)]
    act: Option<u64>,
    #[serde(default, borrow, rename = "ascendancyId")]
    ascendancy_id: Option<Cow<'a, str>>,
    #[serde(default, borrow, rename = "ascendancyName")]
    ascendancy_name: Option<Cow<'a, str>>,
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

    /// Returns true if an indexed entity row `(kind, json)` is available by this act split.
    pub fn allows_entity(
        &self,
        kind: &str,
        json: &JsonValue,
        base_levels: Option<&HashMap<String, u8>>,
    ) -> bool {
        match kind {
            "gem" => self.allows_gem(json),
            "support" => self.allows_support(json),
            "base" => self.allows_base(json),
            "unique" => self.allows_unique(json, base_levels),
            "mod" => self.allows_mod(json),
            "quest_reward" => self.allows_quest_reward(json),
            "ascendancy" => self.allow_ascendancy,
            "passive" => self.allows_passive(json),
            _ => true,
        }
    }

    /// Parses raw JSON via a lean borrowed projection only for entity kinds that require inspection.
    pub fn allows_entity_str(
        &self,
        kind: &str,
        json_str: &str,
        base_levels: Option<&HashMap<String, u8>>,
    ) -> bool {
        if kind == "ascendancy" {
            return self.allow_ascendancy;
        }
        if kind == "passive" && self.allow_ascendancy {
            return true;
        }
        if !matches!(
            kind,
            "gem" | "support" | "base" | "unique" | "mod" | "quest_reward" | "passive"
        ) {
            return true;
        }
        let Ok(val) = serde_json::from_str::<LeanActFilterJson<'_>>(json_str) else {
            return true;
        };
        match kind {
            "gem" => {
                let tier = val.tier.map(|t| t.round().max(0.0) as u32).unwrap_or(0);
                if tier > 0 && tier > self.max_gem_level {
                    return false;
                }
                val.level_1.and_then(|l| l.level_requirement).unwrap_or(0)
                    <= u64::from(self.max_level)
            }
            "support" => {
                if val.legacy.unwrap_or(false)
                    || val.hidden.unwrap_or(false)
                    || !self.allows_support_tier(val.tier, val.is_lineage.unwrap_or(false))
                {
                    return false;
                }
                val.level_1.and_then(|l| l.level_requirement).unwrap_or(0)
                    <= u64::from(self.max_level)
            }
            "base" => val.req.and_then(|r| r.level).unwrap_or(0) <= u64::from(self.max_level),
            "unique" => {
                let raw_lvl = val
                    .raw
                    .as_deref()
                    .and_then(parse_raw_level_requirement)
                    .unwrap_or(0);
                let base_lvl = base_levels
                    .and_then(|map| {
                        val.base_name
                            .as_deref()
                            .map(|s| s.trim().to_ascii_lowercase())
                            .and_then(|k| map.get(&k).copied())
                    })
                    .unwrap_or(0);
                raw_lvl.max(base_lvl) <= self.max_level
            }
            "mod" => val.level.unwrap_or(0) <= u64::from(self.max_level),
            "quest_reward" => {
                let q_act = val.act.unwrap_or(0);
                q_act == 0 || q_act <= u64::from(self.act)
            }
            "passive" => {
                let has_asc_id = val
                    .ascendancy_id
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty());
                let has_asc_name = val
                    .ascendancy_name
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty());
                !has_asc_id && !has_asc_name
            }
            _ => true,
        }
    }

    fn allows_gem(&self, json: &JsonValue) -> bool {
        let tier = json
            .get("tier")
            .and_then(JsonValue::as_f64)
            .map(|t| t.round().max(0.0) as u32)
            .unwrap_or(0);
        if tier > 0 && tier > self.max_gem_level {
            return false;
        }
        let req_lvl = json
            .pointer("/level_1/levelRequirement")
            .and_then(JsonValue::as_u64)
            .unwrap_or(0);
        req_lvl <= u64::from(self.max_level)
    }

    fn allows_support(&self, json: &JsonValue) -> bool {
        let is_legacy = json
            .get("legacy")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let is_hidden = json
            .get("hidden")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        if is_legacy || is_hidden {
            return false;
        }
        let is_lineage = json
            .get("is_lineage")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let tier = json.get("tier").and_then(JsonValue::as_f64);
        if !self.allows_support_tier(tier, is_lineage) {
            return false;
        }
        let req_lvl = json
            .pointer("/level_1/levelRequirement")
            .and_then(JsonValue::as_u64)
            .unwrap_or(0);
        req_lvl <= u64::from(self.max_level)
    }

    fn allows_base(&self, json: &JsonValue) -> bool {
        let req_lvl = json
            .pointer("/req/level")
            .and_then(JsonValue::as_u64)
            .unwrap_or(0);
        req_lvl <= u64::from(self.max_level)
    }

    fn allows_unique(&self, json: &JsonValue, base_levels: Option<&HashMap<String, u8>>) -> bool {
        let raw_lvl = json
            .get("raw")
            .and_then(JsonValue::as_str)
            .and_then(parse_raw_level_requirement)
            .unwrap_or(0);
        let base_lvl = base_levels
            .and_then(|map| {
                json.get("base_name")
                    .and_then(JsonValue::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .and_then(|k| map.get(&k).copied())
            })
            .unwrap_or(0);
        raw_lvl.max(base_lvl) <= self.max_level
    }

    fn allows_mod(&self, json: &JsonValue) -> bool {
        let lvl = json.get("level").and_then(JsonValue::as_u64).unwrap_or(0);
        lvl <= u64::from(self.max_level)
    }

    fn allows_quest_reward(&self, json: &JsonValue) -> bool {
        let q_act = json.get("act").and_then(JsonValue::as_u64).unwrap_or(0);
        q_act == 0 || q_act <= u64::from(self.act)
    }

    fn allows_passive(&self, json: &JsonValue) -> bool {
        if self.allow_ascendancy {
            return true;
        }
        let has_asc_id = json
            .get("ascendancyId")
            .and_then(JsonValue::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        let has_asc_name = json
            .get("ascendancyName")
            .and_then(JsonValue::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        !has_asc_id && !has_asc_name
    }
}

/// Loads lowercase base-item name to required character level mapping for unique-item act filtering.
pub fn load_base_level_requirements(db: &IndexDb) -> Result<HashMap<String, u8>> {
    let mut stmt = db.connection().prepare_cached(
        "SELECT name, json_extract(json, '$.req.level') FROM entities WHERE kind = 'base' AND scope = ''",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?))
    })?;
    let mut map = HashMap::with_capacity(2048);
    for row in rows {
        let (name, lvl_opt) = row?;
        if let Some(lvl) = lvl_opt
            && lvl > 0
        {
            let clamped = lvl.min(100) as u8;
            let key = name.trim().to_ascii_lowercase();
            map.entry(key)
                .and_modify(|cur: &mut u8| *cur = (*cur).min(clamped))
                .or_insert(clamped);
        }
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
