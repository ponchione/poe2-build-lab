use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::MilestoneContext;
use crate::config::WorkspacePaths;
use crate::db::IndexDb;

pub fn milestones_profile_path(paths: &WorkspacePaths) -> PathBuf {
    paths.root.join("profiles").join("milestones.toml")
}

pub fn guardrails_profile_path(paths: &WorkspacePaths) -> PathBuf {
    paths.root.join("profiles").join("guardrails.toml")
}

pub fn starter_gear_profile_path(paths: &WorkspacePaths) -> PathBuf {
    paths.root.join("profiles").join("starter_gear.toml")
}

// ---------------------------------------------------------------------------
// profiles/milestones.toml (§6.5)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MilestonesFile {
    pub schema_version: u32,
    pub default_milestone: String,
    pub milestones: BTreeMap<String, MilestoneProfile>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MilestoneProfile {
    pub name: String,
    pub level: u8,
    pub act: u8,
    pub quest_weapon_set_points: u8,
    pub resistance_penalty: i32,
    pub enemy_is_boss: String,
    pub ascendancy_points: u8,
    pub max_gem_level: u32,
    pub max_support_gems: u32,
    #[serde(default)]
    pub provisional_q7: bool,
    #[serde(default)]
    pub quest_rewards: BTreeMap<String, bool>,
}

impl MilestoneProfile {
    /// Convert this milestone profile into a [`MilestoneContext`] for XML rendering and tree validation.
    pub fn to_milestone_context(&self) -> MilestoneContext {
        MilestoneContext {
            name: self.name.clone(),
            level: self.level,
            act: self.act,
            quest_weapon_set_points: self.quest_weapon_set_points,
            resistance_penalty: self.resistance_penalty,
            enemy_is_boss: self.enemy_is_boss.clone(),
            ascendancy_points: self.ascendancy_points,
            quest_rewards: self.quest_rewards.clone(),
        }
    }
}

impl MilestonesFile {
    pub fn load_from_path(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))
    }

    pub fn load_from_workspace(paths: &WorkspacePaths) -> Result<Self> {
        Self::load_from_path(&milestones_profile_path(paths))
    }

    pub fn get(&self, name: &str) -> Result<&MilestoneProfile> {
        self.milestones.get(name).ok_or_else(|| {
            let valid: Vec<&str> = self.milestones.keys().map(String::as_str).collect();
            anyhow::anyhow!(
                "unknown milestone '{}' (available: {})",
                name,
                valid.join(", ")
            )
        })
    }

    /// Cross-verify that every milestone's `quest_weapon_set_points`, `resistance_penalty`,
    /// and `quest_rewards` checkboxes match ground truth in `data/poe2.db`.
    pub fn verify_against_db(&self, db: &IndexDb) -> Result<()> {
        // 1. Read cumulative quest weapon-set points and boolean quest checkboxes from `quest_reward`.
        let mut pts_by_act: BTreeMap<u8, u8> = BTreeMap::new();
        let mut checkboxes_by_var: BTreeMap<String, u8> = BTreeMap::new();
        {
            let mut stmt = db
                .connection()
                .prepare("SELECT json FROM entities WHERE kind = 'quest_reward'")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for row in rows {
                let raw = row?;
                let val: serde_json::Value = serde_json::from_str(&raw)?;
                let act = val
                    .get("act")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0) as u8;
                let pts = val
                    .get("quest_points")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0) as u8;
                *pts_by_act.entry(act).or_insert(0) += pts;

                let use_cfg = val
                    .get("use_config")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let has_options = val
                    .get("options")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|a| !a.is_empty());
                if use_cfg
                    && !has_options
                    && let Some(var) = val.get("config_var").and_then(serde_json::Value::as_str)
                {
                    checkboxes_by_var.insert(var.to_string(), act);
                }
            }
        }

        // 2. Read allowed `resistancePenalty` values from `config_option`.
        let res_pen_json_str: String = db
            .connection()
            .query_row(
                "SELECT json FROM entities WHERE kind = 'config_option' AND id = 'resistancePenalty' LIMIT 1",
                [],
                |r| r.get(0),
            )
            .context("data/poe2.db missing config_option 'resistancePenalty'")?;
        let res_pen_json: serde_json::Value = serde_json::from_str(&res_pen_json_str)?;
        let mut allowed_penalties: BTreeSet<i32> = BTreeSet::new();
        if let Some(list) = res_pen_json
            .get("list")
            .and_then(serde_json::Value::as_array)
        {
            for item in list {
                if let Some(v) = item.get("val").and_then(serde_json::Value::as_i64) {
                    allowed_penalties.insert(v as i32);
                }
            }
        }

        // 3. Verify each milestone entry.
        for (key, m) in &self.milestones {
            let expected_ws: u8 = pts_by_act
                .iter()
                .filter(|&(&a, _)| a <= m.act)
                .map(|(_, &p)| p)
                .sum();
            if m.quest_weapon_set_points != expected_ws {
                bail!(
                    "milestone '{}' has quest_weapon_set_points={} but data/poe2.db QuestRewards yields {} for act {}",
                    key,
                    m.quest_weapon_set_points,
                    expected_ws,
                    m.act
                );
            }
            if !allowed_penalties.contains(&m.resistance_penalty) {
                bail!(
                    "milestone '{}' has resistance_penalty={} which is not in data/poe2.db resistancePenalty options {:?}",
                    key,
                    m.resistance_penalty,
                    allowed_penalties
                );
            }
            for (var, &quest_act) in &checkboxes_by_var {
                let expected = quest_act <= m.act;
                let actual = m.quest_rewards.get(var).copied();
                if actual != Some(expected) {
                    bail!(
                        "milestone '{}' quest_rewards['{}'] is {:?}, expected Some({}) from data/poe2.db (act {})",
                        key,
                        var,
                        actual,
                        expected,
                        quest_act
                    );
                }
            }
        }

        Ok(())
    }
}

// ---------------------------------------------------------------------------
// profiles/guardrails.toml (§6.6)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GuardrailsFile {
    pub schema_version: u32,
    pub default_profile: String,
    pub profiles: BTreeMap<String, GuardrailProfile>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GuardrailProfile {
    pub description: String,
    pub config: ConfigGuardrailSettings,
    pub starter_gear: StarterGearGuardrailSettings,
    pub resources: ResourceGuardrailSettings,
    pub playability: PlayabilityGuardrailSettings,
    pub survivability: BTreeMap<String, SurvivabilityFloors>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConfigGuardrailSettings {
    pub headline_min_uptime: f64,
    #[serde(default)]
    pub allow_custom_mods: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StarterGearGuardrailSettings {
    pub max_build_enabler_uniques: usize,
    pub enforce_survivability_floors: bool,
    pub enforce_resource_checks: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ResourceGuardrailSettings {
    pub max_swap_ehp_drop_pct: f64,
    pub max_swap_phys_max_hit_drop_pct: f64,
    pub require_spirit_non_negative: bool,
    pub require_mana_non_negative: bool,
    pub require_attributes_met: bool,
    pub require_mana_sustain: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlayabilityGuardrailSettings {
    pub max_clear_buttons: usize,
    pub max_active_combat_buttons: usize,
    pub min_maintenance_loop_secs: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SurvivabilityFloors {
    pub elem_capped: bool,
    pub elem_resist_min: f64,
    pub elem_overcap_min: f64,
    pub chaos_capped_or_ci: bool,
    pub chaos_resist_min: f64,
    pub phys_max_hit: f64,
    pub elem_max_hit: f64,
    pub chaos_max_hit: f64,
    pub require_net_positive_regen: bool,
    pub require_recovery_plan: bool,
    pub min_recovery_pct_of_pool: f64,
    #[serde(default)]
    pub required_ailments: Vec<String>,
}

impl GuardrailsFile {
    pub fn load_from_path(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))
    }

    pub fn load_from_workspace(paths: &WorkspacePaths) -> Result<Self> {
        Self::load_from_path(&guardrails_profile_path(paths))
    }

    pub fn get(&self, name: &str) -> Result<&GuardrailProfile> {
        self.profiles.get(name).ok_or_else(|| {
            let valid: Vec<&str> = self.profiles.keys().map(String::as_str).collect();
            anyhow::anyhow!(
                "unknown guardrail profile '{}' (available: {})",
                name,
                valid.join(", ")
            )
        })
    }
}

impl GuardrailProfile {
    pub fn survivability_for_milestone(&self, milestone: &str) -> Result<&SurvivabilityFloors> {
        self.survivability.get(milestone).ok_or_else(|| {
            let valid: Vec<&str> = self.survivability.keys().map(String::as_str).collect();
            anyhow::anyhow!(
                "guardrail profile missing survivability floors for milestone '{}' (available: {})",
                milestone,
                valid.join(", ")
            )
        })
    }
}

// ---------------------------------------------------------------------------
// profiles/starter_gear.toml (§6.6 Pass 3 & §6.10 benchmark jewels)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StarterGearProfileFile {
    pub schema_version: u32,
    pub milestones: BTreeMap<String, StarterGearMilestoneTemplate>,
    pub priority_mappings: BTreeMap<String, Vec<String>>,
    pub slot_fallback_groups: BTreeMap<String, Vec<String>>,
    pub benchmark_jewels: BTreeMap<String, BenchmarkJewelTemplate>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StarterGearMilestoneTemplate {
    pub item_level: u32,
    pub affix_count: usize,
    pub max_prefixes: usize,
    pub max_suffixes: usize,
    pub tier_offset_from_top: usize,
    pub roll_fraction: f64,
    pub quality: u32,
    pub max_charms: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BenchmarkJewelTemplate {
    pub base_name: String,
    pub base_id: String,
    pub base_tag: String,
    pub title: String,
    pub mod_ids: Vec<String>,
    pub raw: String,
}

impl StarterGearProfileFile {
    pub fn load_from_path(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))
    }

    pub fn load_from_workspace(paths: &WorkspacePaths) -> Result<Self> {
        Self::load_from_path(&starter_gear_profile_path(paths))
    }

    pub fn for_milestone(&self, milestone: &str) -> Result<&StarterGearMilestoneTemplate> {
        self.milestones.get(milestone).ok_or_else(|| {
            let valid: Vec<&str> = self.milestones.keys().map(String::as_str).collect();
            anyhow::anyhow!(
                "starter_gear.toml missing milestone '{}' (available: {})",
                milestone,
                valid.join(", ")
            )
        })
    }

    /// Resolve a fixed benchmark rare jewel by base name (`"Ruby"`, `"Emerald"`, `"Sapphire"`)
    /// or key (`"ruby"`, `"emerald"`, `"sapphire"`), falling back to `"ruby"`.
    pub fn benchmark_jewel_for_base(&self, base_or_key: &str) -> Option<&BenchmarkJewelTemplate> {
        let lower = base_or_key.trim().to_ascii_lowercase();
        if let Some(j) = self.benchmark_jewels.get(&lower) {
            return Some(j);
        }
        self.benchmark_jewels
            .values()
            .find(|j| j.base_name.eq_ignore_ascii_case(&lower))
            .or_else(|| self.benchmark_jewels.get("ruby"))
            .or_else(|| self.benchmark_jewels.values().next())
    }
}
