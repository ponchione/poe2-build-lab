use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::config::WorkspacePaths;

use super::BuildSpecError;
use super::schema::ConfigValue;

/// Canonical campaign-to-endgame milestone progression order (`profiles/milestones.toml`).
pub const CANONICAL_MILESTONES: &[&str] = &[
    "act1",
    "act2",
    "act3",
    "act4",
    "act5",
    "act6",
    "early-maps",
    "endgame",
];

/// Human-friendly milestone title for `.build` headers and summaries.
pub fn milestone_display_label(milestone: &str) -> &str {
    match milestone {
        "act1" => "Act 1",
        "act2" => "Act 2",
        "act3" => "Act 3",
        "act4" => "Act 4",
        "act5" => "Act 5",
        "act6" => "Act 6",
        "early-maps" => "Early Maps",
        "endgame" => "Endgame",
        other => other,
    }
}

/// Boolean quest-reward config inputs from `Data/QuestRewards.lua` + `Modules/ConfigOptions.lua:72`,
/// paired with the act in which each reward is earned.
/// In PoB2 all 9 default to `true`, so earlier milestones must explicitly set later-act keys to `false`.
pub const QUEST_REWARD_CHECKBOXES: &[(u8, &str)] = &[
    (1, "questAct 1ClearfellBeira"),
    (1, "questAct 1FreythornKing In The Mists"),
    (1, "questAct 1Ogham ManorCandlemass"),
    (2, "questAct 2Spires of DesharSisters of Garukhan Shrine"),
    (3, "questAct 3Azak BogIgnagduk"),
    (3, "questAct 3Jiquani's MachinariumBlackjaw"),
    (4, "questAct 4Eye of HinekoraSilent Hall"),
    (5, "questInterlude 2Khari CrossingMolten Shrine"),
    (5, "questInterlude 3Kriar VillageLythara"),
];

/// Act-gated choice quest-reward config inputs (`Options` + `useConfig = true`) from
/// `vendor/PathOfBuilding-PoE2/src/Data/QuestRewards.lua` + `Modules/ConfigOptions.lua:72`,
/// paired with the act in which each reward is earned.
/// In PoB2 all 8 default to `"None"`, so evaluating an earlier milestone must reset any choice
/// whose `act > milestone.act` back to `"None"` (and strip it on XML/share-code milestone override).
pub const QUEST_REWARD_CHOICES: &[(u8, &str)] = &[
    (2, "questAct 2Valley of the TitansMedallion"),
    (3, "questAct 3Venom CryptsVenom Draught"),
    (4, "questAct 4Eye of HinekoraTribal Medicine"),
    (4, "questAct 4Halls Of The DeadTawhoa's Test"),
    (4, "questAct 4Halls Of The DeadTasalio's Test"),
    (4, "questAct 4Halls Of The DeadNgamahu's Test"),
    (4, "questAct 4Abandoned PrisonGoddess of Justice"),
    (5, "questInterlude 2QimahSeven Pillars"),
];

/// Evaluation checkpoint context.
/// XML rendering always writes explicit `resistancePenalty`, quest reward flags,
/// and `enemyIsBoss` from this context rather than relying on PoB2 endgame defaults.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MilestoneContext {
    pub name: String,
    pub level: u8,
    pub act: u8,
    pub quest_weapon_set_points: u8,
    pub resistance_penalty: i32,
    pub enemy_is_boss: String,
    #[serde(default)]
    pub ascendancy_points: u8,
    /// Explicit boolean quest reward config vars (`quest...` -> enabled).
    #[serde(default)]
    pub quest_rewards: BTreeMap<String, bool>,
}

impl MilestoneContext {
    /// Construct the default context for one of the canonical milestones:
    /// `act1`..`act6`, `early-maps`, `endgame`.
    pub fn for_milestone(name: &str) -> Result<Self, BuildSpecError> {
        let (level, act, quest_ws_points, res_penalty, enemy_is_boss, asc_points) = match name {
            "act1" => (16, 1, 4, 0, "Boss", 0),
            "act2" => (32, 2, 8, -10, "Boss", 2),
            "act3" => (40, 3, 12, -20, "Boss", 2),
            "act4" => (53, 4, 16, -30, "Boss", 4),
            "act5" => (60, 5, 22, -40, "Boss", 4),
            "act6" => (62, 6, 24, -50, "Boss", 4),
            "early-maps" => (78, 6, 24, -60, "Boss", 6),
            "endgame" => (92, 6, 24, -60, "Pinnacle", 8),
            other => {
                return Err(BuildSpecError::UnknownMilestone {
                    milestone: other.to_string(),
                });
            }
        };

        Ok(Self {
            name: name.to_string(),
            level,
            act,
            quest_weapon_set_points: quest_ws_points,
            resistance_penalty: res_penalty,
            enemy_is_boss: enemy_is_boss.to_string(),
            ascendancy_points: asc_points,
            quest_rewards: default_quest_rewards_for_act(act),
        })
    }

    pub fn endgame() -> Self {
        Self::for_milestone("endgame").expect("endgame milestone is always valid")
    }

    /// Resolve a `MilestoneContext` from `<paths.root>/profiles/milestones.toml` when `paths` is
    /// provided and that file exists; otherwise fall back to [`Self::for_milestone`].
    ///
    /// If `profiles/milestones.toml` exists under `paths`, parse errors and unknown milestone names
    /// are returned directly rather than silently falling back to hardcoded defaults.
    pub fn resolve_for_workspace(
        name: &str,
        paths: Option<&WorkspacePaths>,
    ) -> Result<Self, BuildSpecError> {
        match WorkspaceMilestonesToml::load_for_workspace(paths)? {
            Some(file) => file.resolve_context(name),
            None => Self::for_milestone(name),
        }
    }

    pub(crate) fn resolve_effective_for_workspace(
        explicit_milestone: Option<&str>,
        spec_milestone: Option<&str>,
        is_xml_or_code: bool,
        paths: Option<&WorkspacePaths>,
    ) -> Result<(String, Self), BuildSpecError> {
        let ws_file = WorkspaceMilestonesToml::load_for_workspace(paths)?;
        let default_ms = ws_file
            .as_ref()
            .map(|f| f.default_milestone.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(default_milestone);

        let effective = if is_xml_or_code {
            explicit_milestone.unwrap_or(&default_ms).to_string()
        } else {
            explicit_milestone
                .map(str::to_string)
                .or_else(|| {
                    spec_milestone
                        .map(str::trim)
                        .filter(|m| !m.is_empty())
                        .map(str::to_string)
                })
                .unwrap_or(default_ms)
        };

        let ctx = match ws_file {
            Some(file) => file.resolve_context(&effective)?,
            None => Self::for_milestone(&effective)?,
        };

        Ok((effective, ctx))
    }

    /// Iterator over all act-gated choice quest config keys from `Data/QuestRewards.lua`
    /// that belong to a later act than `self.act` and must be reset to `"None"`.
    pub fn future_act_quest_choices(&self) -> impl Iterator<Item = &'static str> {
        let act = self.act;
        QUEST_REWARD_CHOICES
            .iter()
            .filter(move |&&(quest_act, _)| quest_act > act)
            .map(|&(_, key)| key)
    }

    /// Strip only the milestone environment keys (`resistancePenalty`, `enemyIsBoss`) while
    /// preserving explicit quest-reward flags stored in `live.toml`.
    pub fn strip_milestone_env_config(&self, config: &mut BTreeMap<String, ConfigValue>) {
        config.remove("resistancePenalty");
        config.remove("enemyIsBoss");
    }

    /// Strip milestone-owned config keys (`resistancePenalty`, `enemyIsBoss`, all quest reward
    /// checkboxes, and any choice quest rewards from acts later than `self.act`) so overriding
    /// a milestone on an XML or share-code build applies cleanly without leaking baseline keys
    /// or future-act quest choices.
    pub fn strip_milestone_owned_config(&self, config: &mut BTreeMap<String, ConfigValue>) {
        self.strip_milestone_env_config(config);
        for &(_, quest_key) in QUEST_REWARD_CHECKBOXES {
            config.remove(quest_key);
        }
        for quest_key in self.quest_rewards.keys() {
            config.remove(quest_key.as_str());
        }
        for choice_key in self.future_act_quest_choices() {
            config.remove(choice_key);
        }
    }
}

pub(super) fn default_milestone() -> String {
    "endgame".to_string()
}

#[derive(Debug, Deserialize)]
struct WorkspaceMilestonesToml {
    #[serde(default = "default_milestone")]
    default_milestone: String,
    #[serde(default)]
    milestones: BTreeMap<String, WorkspaceMilestoneEntry>,
}

#[derive(Debug, Deserialize)]
struct WorkspaceMilestoneEntry {
    #[serde(default)]
    name: String,
    level: u8,
    act: u8,
    quest_weapon_set_points: u8,
    resistance_penalty: i32,
    enemy_is_boss: String,
    #[serde(default)]
    ascendancy_points: u8,
    #[serde(default)]
    quest_rewards: BTreeMap<String, bool>,
}

fn default_quest_rewards_for_act(act: u8) -> BTreeMap<String, bool> {
    QUEST_REWARD_CHECKBOXES
        .iter()
        .map(|&(quest_act, key)| (key.to_string(), quest_act <= act))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MilestonesStamp {
    len: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
}

fn milestones_file_stamp(path: &Path) -> Option<MilestonesStamp> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let (mtime_secs, mtime_nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
    Some(MilestonesStamp {
        len: meta.len(),
        mtime_secs,
        mtime_nanos,
    })
}

impl WorkspaceMilestonesToml {
    fn load(path: &Path) -> Result<Self, BuildSpecError> {
        let text = fs::read_to_string(path).map_err(|source| BuildSpecError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        toml::from_str(&text).map_err(|e| BuildSpecError::TomlParse(e.to_string()))
    }

    fn load_for_workspace(
        paths: Option<&WorkspacePaths>,
    ) -> Result<Option<Arc<Self>>, BuildSpecError> {
        type MilestonesCacheEntry = (MilestonesStamp, Arc<WorkspaceMilestonesToml>);
        static CACHE: OnceLock<Mutex<HashMap<PathBuf, MilestonesCacheEntry>>> = OnceLock::new();
        let Some(ws) = paths else {
            return Ok(None);
        };
        let profile_path = ws.root.join("profiles").join("milestones.toml");
        let Some(stamp) = milestones_file_stamp(&profile_path) else {
            return Ok(None);
        };
        let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(guard) = cache.lock()
            && let Some((prev_stamp, parsed)) = guard.get(&profile_path)
            && *prev_stamp == stamp
        {
            return Ok(Some(Arc::clone(parsed)));
        }
        let parsed = Arc::new(Self::load(&profile_path)?);
        if let Ok(mut guard) = cache.lock() {
            guard.insert(profile_path, (stamp, Arc::clone(&parsed)));
        }
        Ok(Some(parsed))
    }

    fn resolve_context(&self, name: &str) -> Result<MilestoneContext, BuildSpecError> {
        let entry = self
            .milestones
            .get(name)
            .ok_or_else(|| BuildSpecError::UnknownMilestone {
                milestone: name.to_string(),
            })?;
        Ok(entry.to_context(name))
    }
}

impl WorkspaceMilestoneEntry {
    fn to_context(&self, key: &str) -> MilestoneContext {
        let name = if self.name.trim().is_empty() {
            key.to_string()
        } else {
            self.name.clone()
        };
        let quest_rewards = if self.quest_rewards.is_empty() {
            default_quest_rewards_for_act(self.act)
        } else {
            self.quest_rewards.clone()
        };
        MilestoneContext {
            name,
            level: self.level,
            act: self.act,
            quest_weapon_set_points: self.quest_weapon_set_points,
            resistance_penalty: self.resistance_penalty,
            enemy_is_boss: self.enemy_is_boss.clone(),
            ascendancy_points: self.ascendancy_points,
            quest_rewards,
        }
    }
}
