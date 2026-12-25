use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, MilestoneContext};
use crate::config::WorkspacePaths;
use crate::db::{ActFilter, IndexDb};

pub fn milestones_profile_path(paths: &WorkspacePaths) -> PathBuf {
    paths.root.join("profiles").join("milestones.toml")
}

pub fn guardrails_profile_path(paths: &WorkspacePaths) -> PathBuf {
    paths.root.join("profiles").join("guardrails.toml")
}

pub fn starter_gear_profile_path(paths: &WorkspacePaths) -> PathBuf {
    paths.root.join("profiles").join("starter_gear.toml")
}

fn load_toml_file<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let text =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))
}

fn lookup_profile_entry<'a, T>(
    map: &'a BTreeMap<String, T>,
    key: &str,
    label: &str,
) -> Result<&'a T> {
    map.get(key).ok_or_else(|| {
        let valid: Vec<&str> = map.keys().map(String::as_str).collect();
        anyhow::anyhow!("{label} '{}' (available: {})", key, valid.join(", "))
    })
}

fn requested_or_own<'a>(requested: Option<&'a str>, own: &'a str, fallback: &'a str) -> &'a str {
    let own = Some(own.trim()).filter(|s| !s.is_empty());
    requested.or(own).unwrap_or(fallback)
}

pub(crate) fn resolve_milestone_name<'a>(
    override_name: Option<&'a str>,
    spec: &'a BuildSpec,
    default_name: &'a str,
) -> &'a str {
    requested_or_own(override_name, &spec.meta.milestone, default_name)
}

pub(crate) fn resolve_profile_name<'a>(
    override_name: Option<&'a str>,
    spec: &'a BuildSpec,
    default_name: &'a str,
) -> &'a str {
    requested_or_own(override_name, &spec.meta.profile, default_name)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MilestonesFile {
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
        }
    }

    /// Convert this milestone profile into an [`ActFilter`] for gating gems, supports, items, and ascendancies.
    pub fn to_act_filter(&self) -> ActFilter {
        let is_maps = matches!(self.name.as_str(), "early-maps" | "endgame");
        ActFilter {
            milestone: self.name.clone(),
            act: self.act,
            max_level: self.level,
            max_gem_level: self.max_gem_level,
            max_support_tier: if is_maps {
                u32::MAX
            } else {
                u32::from(self.act.clamp(1, 5))
            },
            allow_lineage_supports: is_maps,
            allow_ascendancy: self.ascendancy_points > 0,
        }
    }
}

macro_rules! impl_profile_loaders {
    ($ty:ty, $path_fn:ident) => {
        impl $ty {
            pub fn load_from_path(path: &Path) -> Result<Self> {
                load_toml_file(path)
            }

            pub fn load_from_workspace(paths: &WorkspacePaths) -> Result<Self> {
                Self::load_from_path(&$path_fn(paths))
            }
        }
    };
}

impl_profile_loaders!(MilestonesFile, milestones_profile_path);
impl_profile_loaders!(GuardrailsFile, guardrails_profile_path);
impl_profile_loaders!(StarterGearProfileFile, starter_gear_profile_path);

impl MilestonesFile {
    pub fn get(&self, name: &str) -> Result<&MilestoneProfile> {
        lookup_profile_entry(&self.milestones, name, "unknown milestone")
    }

    /// Cross-verify that every milestone's `quest_weapon_set_points` and `resistance_penalty`
    /// match ground truth in `data/poe2.db`, and that permanent quest passive nodes are indexed.
    pub fn verify_against_db(&self, db: &IndexDb) -> Result<()> {
        let mut pts_by_act: BTreeMap<u8, u8> = BTreeMap::new();
        let mut quest_passive_count = 0usize;
        {
            let mut stmt = db.connection().prepare(
                "SELECT COALESCE(CAST(json_extract(json, '$.act') AS INTEGER), 0), \
                        COALESCE(CAST(json_extract(json, '$.quest_points') AS INTEGER), 0), \
                        json_extract(json, '$.passive_node_id') IS NOT NULL \
                 FROM entities WHERE kind = 'quest_reward'",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)? as u8,
                    r.get::<_, i64>(1)? as u8,
                    r.get::<_, bool>(2)?,
                ))
            })?;
            for row in rows {
                let (act, pts, has_passive) = row?;
                if pts > 0 {
                    *pts_by_act.entry(act).or_insert(0) += pts;
                }
                quest_passive_count += usize::from(has_passive);
            }
        }
        if pts_by_act.is_empty() {
            bail!("data/poe2.db has no quest_reward weapon-set skill point entries");
        }
        if quest_passive_count == 0 {
            bail!("data/poe2.db has no QuestFlagRewardPassive quest_reward entries");
        }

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

        for (key, m) in &self.milestones {
            let expected_ws: u8 = pts_by_act
                .iter()
                .filter(|&(&a, _)| a <= m.act)
                .map(|(_, &p)| p)
                .sum();
            if m.quest_weapon_set_points != expected_ws {
                bail!(
                    "milestone '{}' has quest_weapon_set_points={} but data/poe2.db quest_reward yields {} for act {}",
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
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GuardrailsFile {
    pub default_profile: String,
    pub profiles: BTreeMap<String, GuardrailProfile>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GuardrailProfile {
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
    pub fn get(&self, name: &str) -> Result<&GuardrailProfile> {
        lookup_profile_entry(&self.profiles, name, "unknown guardrail profile")
    }
}

impl GuardrailProfile {
    pub fn survivability_for_milestone(&self, milestone: &str) -> Result<&SurvivabilityFloors> {
        lookup_profile_entry(
            &self.survivability,
            milestone,
            "guardrail profile missing survivability floors for milestone",
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StarterGearProfileFile {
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
    pub mod_ids: Vec<String>,
    pub raw: String,
}

impl StarterGearProfileFile {
    pub fn for_milestone(&self, milestone: &str) -> Result<&StarterGearMilestoneTemplate> {
        lookup_profile_entry(
            &self.milestones,
            milestone,
            "starter_gear.toml missing milestone",
        )
    }

    /// Resolve a fixed benchmark rare jewel by base name (`"Ruby"`, `"Emerald"`, `"Sapphire"`,
    /// or Time-Lost variants) or key (`"ruby"`, `"emerald"`, `"sapphire"`), falling back to `"ruby"`.
    pub fn benchmark_jewel_for_base(&self, base_or_key: &str) -> Option<&BenchmarkJewelTemplate> {
        let lower = base_or_key.trim().to_ascii_lowercase();
        let jewels = &self.benchmark_jewels;
        let color = ["sapphire", "emerald", "ruby"]
            .into_iter()
            .find(|color| lower.contains(color));
        jewels
            .get(&lower)
            .or_else(|| {
                jewels
                    .values()
                    .find(|j| j.base_name.eq_ignore_ascii_case(&lower))
            })
            .or_else(|| jewels.get(color?))
            .or_else(|| jewels.get("ruby"))
            .or_else(|| jewels.values().next())
    }
}
