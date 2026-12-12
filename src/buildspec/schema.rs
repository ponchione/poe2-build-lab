use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::WorkspacePaths;

use super::BuildSpecError;

/// Canonical PoB2 / GGG PoE 2 v1.0 class metadata, sourced from
/// `vendor/PathOfBuilding-PoE2/src/TreeData/1_0/tree.lua`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClassInfo {
    /// Display name used in `<Build className="...">` and `BuildSpec.character.class`.
    pub name: &'static str,
    /// PoB2 `integerId` / `<Spec classInternalId="...">`.
    pub integer_id: u32,
    /// Implied main-tree starting node ID for this class.
    pub start_node_id: u32,
}

/// Canonical PoB2 / GGG PoE 2 v1.0 ascendancy metadata, sourced from
/// `vendor/PathOfBuilding-PoE2/src/TreeData/1_0/tree.lua`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AscendancyInfo {
    /// Owning base class display name (e.g. `"Shadow"`).
    pub class_name: &'static str,
    /// GGG internal ascendancy ID (e.g. `"Shadow1"`), written to `<Spec ascendancyInternalId="...">`.
    pub internal_id: &'static str,
    /// Display name (e.g. `"Assassin"`), written to `<Build ascendClassName="...">`.
    pub display_name: &'static str,
    /// Legacy 1-based ascendancy index within the class (`<Spec ascendClassId="...">`).
    pub ascend_class_id: u32,
    /// Implied ascendancy start node ID allocated by PoB2 `SelectAscendClass`.
    pub start_node_id: u32,
}

/// All playable PoE 2 v1.0 classes from `TreeData/1_0/tree.lua`.
pub const CLASSES_1_0: &[ClassInfo] = &[
    ClassInfo {
        name: "Witch",
        integer_id: 1,
        start_node_id: 54447,
    },
    ClassInfo {
        name: "Ranger",
        integer_id: 2,
        start_node_id: 50459,
    },
    ClassInfo {
        name: "Duelist",
        integer_id: 3,
        start_node_id: 50986,
    },
    ClassInfo {
        name: "Shadow",
        integer_id: 4,
        start_node_id: 44683,
    },
    ClassInfo {
        name: "Warrior",
        integer_id: 6,
        start_node_id: 47175,
    },
    ClassInfo {
        name: "Sorceress",
        integer_id: 7,
        start_node_id: 54447,
    },
    ClassInfo {
        name: "Huntress",
        integer_id: 8,
        start_node_id: 50459,
    },
    ClassInfo {
        name: "Mercenary",
        integer_id: 9,
        start_node_id: 50986,
    },
    ClassInfo {
        name: "Monk",
        integer_id: 10,
        start_node_id: 44683,
    },
    ClassInfo {
        name: "Druid",
        integer_id: 11,
        start_node_id: 61525,
    },
];

/// All 27 named PoE 2 v1.0 ascendancies from `TreeData/1_0/tree.lua`.
pub const ASCENDANCIES_1_0: &[AscendancyInfo] = &[
    // Witch (integerId = 1)
    AscendancyInfo {
        class_name: "Witch",
        internal_id: "Witch1",
        display_name: "Infernalist",
        ascend_class_id: 1,
        start_node_id: 32699,
    },
    AscendancyInfo {
        class_name: "Witch",
        internal_id: "Witch2",
        display_name: "Blood Mage",
        ascend_class_id: 2,
        start_node_id: 59822,
    },
    AscendancyInfo {
        class_name: "Witch",
        internal_id: "Witch3",
        display_name: "Lich",
        ascend_class_id: 3,
        start_node_id: 23710,
    },
    AscendancyInfo {
        class_name: "Witch",
        internal_id: "Witch3b",
        display_name: "Abyssal Lich",
        ascend_class_id: 4,
        start_node_id: 23710,
    },
    // Ranger (integerId = 2)
    AscendancyInfo {
        class_name: "Ranger",
        internal_id: "Ranger1",
        display_name: "Deadeye",
        ascend_class_id: 1,
        start_node_id: 46990,
    },
    AscendancyInfo {
        class_name: "Ranger",
        internal_id: "Ranger3",
        display_name: "Pathfinder",
        ascend_class_id: 2,
        start_node_id: 1583,
    },
    // Duelist (integerId = 3)
    AscendancyInfo {
        class_name: "Duelist",
        internal_id: "Duelist1",
        display_name: "Master at Arms",
        ascend_class_id: 1,
        start_node_id: 62386,
    },
    AscendancyInfo {
        class_name: "Duelist",
        internal_id: "Duelist2",
        display_name: "Knight",
        ascend_class_id: 2,
        start_node_id: 39383,
    },
    // Shadow (integerId = 4)
    AscendancyInfo {
        class_name: "Shadow",
        internal_id: "Shadow1",
        display_name: "Assassin",
        ascend_class_id: 1,
        start_node_id: 5162,
    },
    AscendancyInfo {
        class_name: "Shadow",
        internal_id: "Shadow2",
        display_name: "Infiltrator",
        ascend_class_id: 2,
        start_node_id: 45406,
    },
    // Warrior (integerId = 6)
    AscendancyInfo {
        class_name: "Warrior",
        internal_id: "Warrior1",
        display_name: "Titan",
        ascend_class_id: 1,
        start_node_id: 32534,
    },
    AscendancyInfo {
        class_name: "Warrior",
        internal_id: "Warrior2",
        display_name: "Warbringer",
        ascend_class_id: 2,
        start_node_id: 33812,
    },
    AscendancyInfo {
        class_name: "Warrior",
        internal_id: "Warrior3",
        display_name: "Smith of Kitava",
        ascend_class_id: 3,
        start_node_id: 5852,
    },
    // Sorceress (integerId = 7)
    AscendancyInfo {
        class_name: "Sorceress",
        internal_id: "Sorceress1",
        display_name: "Stormweaver",
        ascend_class_id: 1,
        start_node_id: 40721,
    },
    AscendancyInfo {
        class_name: "Sorceress",
        internal_id: "Sorceress2",
        display_name: "Chronomancer",
        ascend_class_id: 2,
        start_node_id: 22147,
    },
    AscendancyInfo {
        class_name: "Sorceress",
        internal_id: "Sorceress3",
        display_name: "Disciple of Varashta",
        ascend_class_id: 3,
        start_node_id: 8305,
    },
    // Huntress (integerId = 8)
    AscendancyInfo {
        class_name: "Huntress",
        internal_id: "Huntress1",
        display_name: "Amazon",
        ascend_class_id: 1,
        start_node_id: 41736,
    },
    AscendancyInfo {
        class_name: "Huntress",
        internal_id: "Huntress2",
        display_name: "Spirit Walker",
        ascend_class_id: 2,
        start_node_id: 63493,
    },
    AscendancyInfo {
        class_name: "Huntress",
        internal_id: "Huntress3",
        display_name: "Ritualist",
        ascend_class_id: 3,
        start_node_id: 36365,
    },
    // Mercenary (integerId = 9)
    AscendancyInfo {
        class_name: "Mercenary",
        internal_id: "Mercenary1",
        display_name: "Tactician",
        ascend_class_id: 1,
        start_node_id: 36252,
    },
    AscendancyInfo {
        class_name: "Mercenary",
        internal_id: "Mercenary2",
        display_name: "Witchhunter",
        ascend_class_id: 2,
        start_node_id: 7120,
    },
    AscendancyInfo {
        class_name: "Mercenary",
        internal_id: "Mercenary3",
        display_name: "Gemling Legionnaire",
        ascend_class_id: 3,
        start_node_id: 55536,
    },
    // Monk (integerId = 10)
    AscendancyInfo {
        class_name: "Monk",
        internal_id: "Monk1",
        display_name: "Martial Artist",
        ascend_class_id: 1,
        start_node_id: 11495,
    },
    AscendancyInfo {
        class_name: "Monk",
        internal_id: "Monk2",
        display_name: "Invoker",
        ascend_class_id: 2,
        start_node_id: 9994,
    },
    AscendancyInfo {
        class_name: "Monk",
        internal_id: "Monk3",
        display_name: "Acolyte of Chayula",
        ascend_class_id: 3,
        start_node_id: 74,
    },
    // Druid (integerId = 11)
    AscendancyInfo {
        class_name: "Druid",
        internal_id: "Druid1",
        display_name: "Oracle",
        ascend_class_id: 1,
        start_node_id: 42761,
    },
    AscendancyInfo {
        class_name: "Druid",
        internal_id: "Druid2",
        display_name: "Shaman",
        ascend_class_id: 2,
        start_node_id: 35535,
    },
];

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

pub fn lookup_class(name: &str) -> Option<&'static ClassInfo> {
    CLASSES_1_0
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(name))
}

pub fn lookup_class_by_id(integer_id: u32) -> Option<&'static ClassInfo> {
    CLASSES_1_0.iter().find(|c| c.integer_id == integer_id)
}

pub fn lookup_ascendancy(internal_id: &str) -> Option<&'static AscendancyInfo> {
    ASCENDANCIES_1_0
        .iter()
        .find(|a| a.internal_id == internal_id)
}

pub fn lookup_ascendancy_by_name(display_name: &str) -> Option<&'static AscendancyInfo> {
    ASCENDANCIES_1_0
        .iter()
        .find(|a| a.display_name.eq_ignore_ascii_case(display_name))
}

pub fn lookup_ascendancy_by_legacy_id(
    class_name: &str,
    ascend_class_id: u32,
) -> Option<&'static AscendancyInfo> {
    ASCENDANCIES_1_0
        .iter()
        .find(|a| a.class_name == class_name && a.ascend_class_id == ascend_class_id)
}

/// Evaluation checkpoint context per `docs/SPEC.md` §6.5.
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
    /// Construct the §6.5 default context for one of the five canonical milestones:
    /// `act1`, `act3`, `act6`, `early-maps`, `endgame`.
    pub fn for_milestone(name: &str) -> Result<Self, BuildSpecError> {
        let (level, act, quest_ws_points, res_penalty, enemy_is_boss, asc_points) = match name {
            "act1" => (16, 1, 4, 0, "Boss", 0),
            "act3" => (40, 3, 12, -20, "Boss", 2),
            "act6" => (62, 6, 24, -50, "Boss", 4),
            "early-maps" => (78, 6, 24, -60, "Boss", 6),
            "endgame" => (92, 6, 24, -60, "Pinnacle", 8),
            other => {
                return Err(BuildSpecError::UnknownMilestone {
                    milestone: other.to_string(),
                });
            }
        };

        let mut quest_rewards = BTreeMap::new();
        for &(quest_act, key) in QUEST_REWARD_CHECKBOXES {
            quest_rewards.insert(key.to_string(), quest_act <= act);
        }

        Ok(Self {
            name: name.to_string(),
            level,
            act,
            quest_weapon_set_points: quest_ws_points,
            resistance_penalty: res_penalty,
            enemy_is_boss: enemy_is_boss.to_string(),
            ascendancy_points: asc_points,
            quest_rewards,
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
        if let Some(ws) = paths {
            let profile_path = ws.root.join("profiles").join("milestones.toml");
            if profile_path.is_file() {
                let file = WorkspaceMilestonesToml::load(&profile_path)?;
                let entry =
                    file.milestones
                        .get(name)
                        .ok_or_else(|| BuildSpecError::UnknownMilestone {
                            milestone: name.to_string(),
                        })?;
                return Ok(entry.to_context(name));
            }
        }
        Self::for_milestone(name)
    }

    /// Return the default milestone name from `<paths.root>/profiles/milestones.toml` if present,
    /// or `"endgame"` otherwise.
    pub fn default_milestone_for_workspace(
        paths: Option<&WorkspacePaths>,
    ) -> Result<String, BuildSpecError> {
        if let Some(ws) = paths {
            let profile_path = ws.root.join("profiles").join("milestones.toml");
            if profile_path.is_file() {
                let file = WorkspaceMilestonesToml::load(&profile_path)?;
                let default = file.default_milestone.trim();
                if !default.is_empty() {
                    return Ok(default.to_string());
                }
            }
        }
        Ok(default_milestone())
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

    /// Strip milestone-owned config keys (`resistancePenalty`, `enemyIsBoss`, all quest reward
    /// checkboxes, and any choice quest rewards from acts later than `self.act`) so overriding
    /// a milestone on an XML or share-code build applies cleanly without leaking baseline keys
    /// or future-act quest choices.
    pub fn strip_milestone_owned_config(&self, config: &mut BTreeMap<String, ConfigValue>) {
        config.remove("resistancePenalty");
        config.remove("enemyIsBoss");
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

impl WorkspaceMilestonesToml {
    fn load(path: &Path) -> Result<Self, BuildSpecError> {
        let text = fs::read_to_string(path).map_err(|source| BuildSpecError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        toml::from_str(&text).map_err(|e| BuildSpecError::TomlParse(e.to_string()))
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
            let mut defaults = BTreeMap::new();
            for &(quest_act, qkey) in QUEST_REWARD_CHECKBOXES {
                defaults.insert(qkey.to_string(), quest_act <= self.act);
            }
            defaults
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

/// PoB2 `<Config><ConfigSet><CustomModifierBlock enabled="..." title="...">...</CustomModifierBlock>`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CustomModifierBlock {
    #[serde(default = "default_custom_mod_title")]
    pub title: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub text: String,
}

impl Default for CustomModifierBlock {
    fn default() -> Self {
        Self {
            title: default_custom_mod_title(),
            enabled: true,
            text: String::new(),
        }
    }
}

/// Top-level typed build description (`docs/SPEC.md` §6.3).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BuildSpec {
    #[serde(default)]
    pub meta: MetaSpec,
    pub character: CharacterSpec,
    #[serde(default)]
    pub tree: TreeSpec,
    #[serde(default)]
    pub skills: Vec<SkillGroup>,
    #[serde(default)]
    pub items: Vec<ItemSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub runes: BTreeMap<String, String>,
    #[serde(default)]
    pub starter_gear: StarterGearSpec,
    #[serde(default)]
    pub objective: ObjectiveSpec,
    #[serde(default)]
    pub answers: Vec<AilmentAnswer>,
    /// Explicit PoB2 `<Config><ConfigSet><Input>` overrides (including quest option choices
    /// and inputs loaded back from desktop/worker PoB2 XML).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, ConfigValue>,
    /// PoB2 `<Config><ConfigSet><CustomModifierBlock>` blocks preserved across XML round-trips.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_modifier_blocks: Vec<CustomModifierBlock>,
    /// PoB2 `<Build><Spectre id="..."/>` library entries preserved across XML round-trips.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spectres: Vec<String>,
    /// PoB2 `<Build><BeastCompanion id="..."/>` library entries preserved across XML round-trips.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub beast_companions: Vec<String>,
    #[serde(default)]
    pub uptime_claims: Vec<UptimeClaim>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MetaSpec {
    #[serde(default)]
    pub slug: String,
    #[serde(default = "default_milestone")]
    pub milestone: String,
    #[serde(default = "default_profile")]
    pub profile: String,
    #[serde(default)]
    pub core_mechanics: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl Default for MetaSpec {
    fn default() -> Self {
        Self {
            slug: String::new(),
            milestone: default_milestone(),
            profile: default_profile(),
            core_mechanics: Vec::new(),
            author: None,
            description: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CharacterSpec {
    pub class: String,
    #[serde(default)]
    pub ascendancy: String,
    pub level: u8,
    #[serde(default = "default_one")]
    pub main_socket_group: u32,
    #[serde(default = "default_weapon_set")]
    pub weapon_set: u8,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TreeSpec {
    /// Weapon-set-0 node IDs; class start and ascendancy start are implied.
    #[serde(default)]
    pub nodes: Vec<u32>,
    #[serde(default)]
    pub weapon_set_1: Vec<u32>,
    #[serde(default)]
    pub weapon_set_2: Vec<u32>,
    #[serde(default)]
    pub weapon_set_3: Vec<u32>,
    #[serde(default)]
    pub attributes: AttributeOverrides,
    /// Variant node ID -> selected `effectId`.
    #[serde(default, with = "u32_map_serde")]
    pub variants: BTreeMap<u32, u32>,
    /// Jewel socket node ID -> item `key` in `BuildSpec.items`.
    #[serde(default, with = "u32_map_serde")]
    pub jewels: BTreeMap<u32, String>,
    /// Optimizer backbone nodes (`docs/SPEC.md` §6.10).
    #[serde(default)]
    pub required: Vec<u32>,
    /// Solver allocation order for milestone prefix staging (`docs/SPEC.md` §6.3, §6.10, M15).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allocation_order: Vec<u32>,
    /// Optional legacy mastery selections (`masteryNodeId -> effectId`).
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        with = "u32_map_serde"
    )]
    pub mastery_effects: BTreeMap<u32, u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AttributeOverrides {
    #[serde(default)]
    pub str: Vec<u32>,
    #[serde(default)]
    pub dex: Vec<u32>,
    #[serde(default)]
    pub int: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillGroup {
    #[serde(default)]
    pub role: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Weapon sets (1..=3) this socket group is enabled on.
    #[serde(default = "default_all_weapon_sets")]
    pub sets: Vec<u8>,
    #[serde(default)]
    pub full_dps: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_count: Option<u32>,
    #[serde(default = "default_one")]
    pub main_active_skill: u32,
    #[serde(default)]
    pub gems: Vec<GemSpec>,
}

impl Default for SkillGroup {
    fn default() -> Self {
        Self {
            role: String::new(),
            enabled: true,
            sets: default_all_weapon_sets(),
            full_dps: false,
            label: None,
            slot: None,
            source: None,
            group_count: None,
            main_active_skill: 1,
            gems: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GemSpec {
    /// Upstream PoB2 / GGG `gameId` (e.g. `"Metadata/Items/Gem/SkillGemFireball"`).
    /// May be empty when `skill_id` identifies a non-gem granted skill (item, tree, Default Attack).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// PoB2 `skillId` (e.g. `"ChaosBoltPlayer"`) for item-, tree-, or Default-Attack-granted skills
    /// that have no `gemId` (`Classes/SkillsTab.lua:352-358`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_id: Option<String>,
    /// Optional PoB2 `nameSpec`, preserved for Spectre/Companion gems (`"Spectre: ..."` /
    /// `"Companion: ..."`) where `SkillsTab.lua:1332` retains the monster identity via `nameSpec`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_spec: Option<String>,
    /// Gem level (defaults to 1, matching all PoE 2 support gems' `naturalMaxLevel = 1`
    /// and avoiding PoB2 `validateGemLevel` nil-level errors).
    #[serde(default = "default_one")]
    pub level: u32,
    #[serde(default)]
    pub quality: u32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// PoB2 `enableGlobal1` flag (defaults to `true`, matching `SkillsTab.lua:365`).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enable_global1: bool,
    /// PoB2 `enableGlobal2` flag (defaults to `false`, matching `SkillsTab.lua:366`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub enable_global2: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_part: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_part_calcs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_stage_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_stage_count_calcs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_mine_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_mine_count_calcs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_minion: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_minion_calcs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_minion_item_set: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_minion_item_set_calcs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_minion_skill: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_minion_skill_calcs: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub corrupted: bool,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub corrupt_level: i32,
    /// `<StatSetIndex grantedEffect="..." index="..."/>` entries.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stat_set: BTreeMap<String, u32>,
    /// `<StatSetCalcsIndex grantedEffect="..." index="..."/>` entries.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stat_set_calcs: BTreeMap<String, u32>,
    /// `<MinionSkillIndexLookup grantedEffect="..."><MinionSkillIndexMap .../></MinionSkillIndexLookup>`.
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        with = "nested_u32_map_serde"
    )]
    pub minion_skill_stat_set_lookup: BTreeMap<String, BTreeMap<u32, u32>>,
    /// `<MinionSkillIndexLookupCalcs grantedEffect="..."><MinionSkillIndexMap .../></MinionSkillIndexLookupCalcs>`.
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        with = "nested_u32_map_serde"
    )]
    pub minion_skill_stat_set_lookup_calcs: BTreeMap<String, BTreeMap<u32, u32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl Default for GemSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            skill_id: None,
            name_spec: None,
            level: 1,
            quality: 0,
            enabled: true,
            enable_global1: true,
            enable_global2: false,
            variant_id: None,
            count: None,
            skill_part: None,
            skill_part_calcs: None,
            skill_stage_count: None,
            skill_stage_count_calcs: None,
            skill_mine_count: None,
            skill_mine_count_calcs: None,
            skill_minion: None,
            skill_minion_calcs: None,
            skill_minion_item_set: None,
            skill_minion_item_set_calcs: None,
            skill_minion_skill: None,
            skill_minion_skill_calcs: None,
            corrupted: false,
            corrupt_level: 0,
            stat_set: BTreeMap::new(),
            stat_set_calcs: BTreeMap::new(),
            minion_skill_stat_set_lookup: BTreeMap::new(),
            minion_skill_stat_set_lookup_calcs: BTreeMap::new(),
            note: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ItemSpec {
    pub key: String,
    /// PoB2 slot name (e.g. `"Ring 1"`, `"Weapon 1"`). Omitted for passive-tree jewels
    /// linked via `tree.jewels` or unequipped items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    pub raw: String,
    /// Flask / Charm active toggle (`<Slot active="true"/>`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variant_alts: Vec<u32>,
    /// Tag for Pass 3 starter-gear gate (`docs/SPEC.md` §6.6).
    #[serde(default, skip_serializing_if = "is_false")]
    pub build_enabler: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct StarterGearSpec {
    #[serde(default)]
    pub priorities: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ObjectiveSpec {
    #[serde(default)]
    pub clear_dps_floor: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AilmentAnswer {
    pub ailment: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClaimSource {
    pub kind: String,
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UptimeClaim {
    pub var: String,
    pub value: ConfigValue,
    pub source: ClaimSource,
    pub uptime: f64,
}

/// Typed PoB2 `<Config><ConfigSet><Input>` value.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum ConfigValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
}

/// Partial override spec for milestone variant files (`spec.<milestone>.toml` / `.json`).
/// Any `Some(...)` field replaces the corresponding field in the base `BuildSpec`, while `None`
/// retains the base value.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BuildSpecOverride {
    #[serde(default)]
    pub meta: Option<MetaOverride>,
    #[serde(default)]
    pub character: Option<CharacterOverride>,
    #[serde(default)]
    pub tree: Option<TreeOverride>,
    #[serde(default)]
    pub skills: Option<Vec<SkillGroup>>,
    #[serde(default)]
    pub items: Option<Vec<ItemSpec>>,
    #[serde(default)]
    pub runes: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub starter_gear: Option<StarterGearSpec>,
    #[serde(default)]
    pub objective: Option<ObjectiveSpec>,
    #[serde(default)]
    pub answers: Option<Vec<AilmentAnswer>>,
    #[serde(default)]
    pub config: Option<BTreeMap<String, ConfigValue>>,
    #[serde(default)]
    pub custom_modifier_blocks: Option<Vec<CustomModifierBlock>>,
    #[serde(default)]
    pub spectres: Option<Vec<String>>,
    #[serde(default)]
    pub beast_companions: Option<Vec<String>>,
    #[serde(default)]
    pub uptime_claims: Option<Vec<UptimeClaim>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MetaOverride {
    pub slug: Option<String>,
    pub milestone: Option<String>,
    pub profile: Option<String>,
    pub core_mechanics: Option<Vec<String>>,
    pub author: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CharacterOverride {
    pub class: Option<String>,
    pub ascendancy: Option<String>,
    pub level: Option<u8>,
    pub main_socket_group: Option<u32>,
    pub weapon_set: Option<u8>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TreeOverride {
    pub nodes: Option<Vec<u32>>,
    pub weapon_set_1: Option<Vec<u32>>,
    pub weapon_set_2: Option<Vec<u32>>,
    pub weapon_set_3: Option<Vec<u32>>,
    pub attributes: Option<AttributeOverrides>,
    #[serde(default, with = "u32_map_opt_serde")]
    pub variants: Option<BTreeMap<u32, u32>>,
    #[serde(default, with = "u32_map_opt_serde")]
    pub jewels: Option<BTreeMap<u32, String>>,
    pub required: Option<Vec<u32>>,
    pub allocation_order: Option<Vec<u32>>,
    #[serde(default, with = "u32_map_opt_serde")]
    pub mastery_effects: Option<BTreeMap<u32, u32>>,
}

impl BuildSpec {
    pub fn from_toml_str(input: &str) -> Result<Self, BuildSpecError> {
        toml::from_str(input).map_err(|e| BuildSpecError::TomlParse(e.to_string()))
    }

    pub fn from_json_str(input: &str) -> Result<Self, BuildSpecError> {
        serde_json::from_str(input).map_err(|e| BuildSpecError::JsonParse(e.to_string()))
    }

    pub fn to_toml_string(&self) -> Result<String, BuildSpecError> {
        toml::to_string_pretty(self).map_err(|e| BuildSpecError::TomlSerialize(e.to_string()))
    }

    pub fn to_json_string(&self) -> Result<String, BuildSpecError> {
        serde_json::to_string_pretty(self).map_err(|e| BuildSpecError::JsonSerialize(e.to_string()))
    }

    /// Load a `BuildSpec` from a `.toml` or `.json` file.
    pub fn from_file(path: &Path) -> Result<Self, BuildSpecError> {
        let text = fs::read_to_string(path).map_err(|source| BuildSpecError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        match path.extension().and_then(|s| s.to_str()) {
            Some("toml") => Self::from_toml_str(&text),
            Some("json") => Self::from_json_str(&text),
            _ => Self::from_toml_str(&text).or_else(|_| Self::from_json_str(&text)),
        }
    }

    /// Load a base `BuildSpec` and, if `milestone` is `Some(m)`, merge a sibling
    /// `<stem>.<m>.toml` / `<stem>.<m>.json` (falling back to `spec.<m>.toml` / `spec.<m>.json`)
    /// override file if present.
    pub fn load_with_milestone(
        base_path: &Path,
        milestone: Option<&str>,
    ) -> Result<Self, BuildSpecError> {
        let mut spec = Self::from_file(base_path)?;
        if let Some(m) = milestone {
            if let Some(parent) = base_path.parent() {
                let stem = base_path.file_stem().and_then(|s| s.to_str());
                let mut candidates = Vec::new();
                if let Some(s) = stem.filter(|s| !s.is_empty()) {
                    candidates.push(parent.join(format!("{s}.{m}.toml")));
                    candidates.push(parent.join(format!("{s}.{m}.json")));
                }
                if stem != Some("spec") {
                    candidates.push(parent.join(format!("spec.{m}.toml")));
                    candidates.push(parent.join(format!("spec.{m}.json")));
                }
                if let Some(override_path) = candidates.into_iter().find(|p| p.is_file()) {
                    let ov = BuildSpecOverride::from_file(&override_path)?;
                    spec.apply_override(ov);
                }
            }
            spec.meta.milestone = m.to_string();
        }
        Ok(spec)
    }

    /// Apply a partial milestone override onto this spec in place.
    ///
    /// Map fields (`tree.variants`, `tree.jewels`, `tree.mastery_effects`, `runes`, `config`)
    /// merge incoming keys when non-empty and clear the base map when explicitly empty (`{}`).
    pub fn apply_override(&mut self, ov: BuildSpecOverride) {
        if let Some(meta) = ov.meta {
            if let Some(slug) = meta.slug {
                self.meta.slug = slug;
            }
            if let Some(milestone) = meta.milestone {
                self.meta.milestone = milestone;
            }
            if let Some(profile) = meta.profile {
                self.meta.profile = profile;
            }
            if let Some(core_mechanics) = meta.core_mechanics {
                self.meta.core_mechanics = core_mechanics;
            }
            if let Some(author) = meta.author {
                self.meta.author = Some(author);
            }
            if let Some(description) = meta.description {
                self.meta.description = Some(description);
            }
        }
        if let Some(ch) = ov.character {
            if let Some(class) = ch.class {
                self.character.class = class;
            }
            if let Some(ascendancy) = ch.ascendancy {
                self.character.ascendancy = ascendancy;
            }
            if let Some(level) = ch.level {
                self.character.level = level;
            }
            if let Some(main_socket_group) = ch.main_socket_group {
                self.character.main_socket_group = main_socket_group;
            }
            if let Some(weapon_set) = ch.weapon_set {
                self.character.weapon_set = weapon_set;
            }
        }
        if let Some(tree) = ov.tree {
            if let Some(nodes) = tree.nodes {
                self.tree.nodes = nodes;
            }
            if let Some(ws1) = tree.weapon_set_1 {
                self.tree.weapon_set_1 = ws1;
            }
            if let Some(ws2) = tree.weapon_set_2 {
                self.tree.weapon_set_2 = ws2;
            }
            if let Some(ws3) = tree.weapon_set_3 {
                self.tree.weapon_set_3 = ws3;
            }
            if let Some(attributes) = tree.attributes {
                self.tree.attributes = attributes;
            }
            if let Some(variants) = tree.variants {
                merge_override_map(&mut self.tree.variants, variants);
            }
            if let Some(jewels) = tree.jewels {
                merge_override_map(&mut self.tree.jewels, jewels);
            }
            if let Some(required) = tree.required {
                self.tree.required = required;
            }
            if let Some(allocation_order) = tree.allocation_order {
                self.tree.allocation_order = allocation_order;
            }
            if let Some(mastery_effects) = tree.mastery_effects {
                merge_override_map(&mut self.tree.mastery_effects, mastery_effects);
            }
        }
        if let Some(skills) = ov.skills {
            self.skills = skills;
        }
        if let Some(items) = ov.items {
            self.items = items;
        }
        if let Some(runes) = ov.runes {
            merge_override_map(&mut self.runes, runes);
        }
        if let Some(starter_gear) = ov.starter_gear {
            self.starter_gear = starter_gear;
        }
        if let Some(objective) = ov.objective {
            self.objective = objective;
        }
        if let Some(answers) = ov.answers {
            self.answers = answers;
        }
        if let Some(config) = ov.config {
            merge_override_map(&mut self.config, config);
        }
        if let Some(custom_modifier_blocks) = ov.custom_modifier_blocks {
            self.custom_modifier_blocks = custom_modifier_blocks;
        }
        if let Some(spectres) = ov.spectres {
            self.spectres = spectres;
        }
        if let Some(beast_companions) = ov.beast_companions {
            self.beast_companions = beast_companions;
        }
        if let Some(uptime_claims) = ov.uptime_claims {
            self.uptime_claims = uptime_claims;
        }
    }
}

impl BuildSpecOverride {
    pub fn from_toml_str(input: &str) -> Result<Self, BuildSpecError> {
        toml::from_str(input).map_err(|e| BuildSpecError::TomlParse(e.to_string()))
    }

    pub fn from_json_str(input: &str) -> Result<Self, BuildSpecError> {
        serde_json::from_str(input).map_err(|e| BuildSpecError::JsonParse(e.to_string()))
    }

    pub fn from_file(path: &Path) -> Result<Self, BuildSpecError> {
        let text = fs::read_to_string(path).map_err(|source| BuildSpecError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        match path.extension().and_then(|s| s.to_str()) {
            Some("toml") => Self::from_toml_str(&text),
            Some("json") => Self::from_json_str(&text),
            _ => Self::from_toml_str(&text).or_else(|_| Self::from_json_str(&text)),
        }
    }
}

fn merge_override_map<K: Ord, V>(target: &mut BTreeMap<K, V>, incoming: BTreeMap<K, V>) {
    if incoming.is_empty() {
        target.clear();
    } else {
        target.extend(incoming);
    }
}

fn default_milestone() -> String {
    "endgame".to_string()
}

fn default_profile() -> String {
    "balanced".to_string()
}

fn default_custom_mod_title() -> String {
    "Default".to_string()
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero_i32(value: &i32) -> bool {
    *value == 0
}

fn default_one() -> u32 {
    1
}

fn default_weapon_set() -> u8 {
    1
}

fn default_all_weapon_sets() -> Vec<u8> {
    vec![1, 2, 3]
}

/// Serde adapter for `BTreeMap<u32, V>` using decimal string keys so both TOML
/// (`{ 26725 = "jewel-1" }`) and JSON (`{ "26725": "jewel-1" }`) deserialize cleanly.
mod u32_map_serde {
    use std::collections::BTreeMap;
    use std::fmt;

    use serde::de::{Deserializer, MapAccess, Visitor};
    use serde::ser::{SerializeMap, Serializer};
    use serde::{Deserialize, Serialize};

    pub fn serialize<S, V>(map: &BTreeMap<u32, V>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
        V: Serialize,
    {
        let mut ser_map = serializer.serialize_map(Some(map.len()))?;
        for (k, v) in map {
            ser_map.serialize_entry(&k.to_string(), v)?;
        }
        ser_map.end()
    }

    pub fn deserialize<'de, D, V>(deserializer: D) -> Result<BTreeMap<u32, V>, D::Error>
    where
        D: Deserializer<'de>,
        V: Deserialize<'de>,
    {
        struct U32MapVisitor<V>(std::marker::PhantomData<V>);

        impl<'de, V: Deserialize<'de>> Visitor<'de> for U32MapVisitor<V> {
            type Value = BTreeMap<u32, V>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map with unsigned integer keys")
            }

            fn visit_map<M>(self, mut access: M) -> Result<Self::Value, M::Error>
            where
                M: MapAccess<'de>,
            {
                let mut map = BTreeMap::new();
                while let Some((k, v)) = access.next_entry::<String, V>()? {
                    let parsed = k.parse::<u32>().map_err(|_| {
                        serde::de::Error::custom(format!("expected u32 map key, got `{k}`"))
                    })?;
                    map.insert(parsed, v);
                }
                Ok(map)
            }
        }

        deserializer.deserialize_map(U32MapVisitor(std::marker::PhantomData))
    }
}

/// Optional wrapper around `u32_map_serde` for `Option<BTreeMap<u32, V>>` in override structs.
mod u32_map_opt_serde {
    use std::collections::BTreeMap;

    use serde::de::Deserializer;
    use serde::ser::Serializer;
    use serde::{Deserialize, Serialize};

    #[derive(Deserialize)]
    #[serde(transparent)]
    #[serde(bound(deserialize = "V: Deserialize<'de>"))]
    struct Wrapper<V>(#[serde(with = "super::u32_map_serde")] BTreeMap<u32, V>);

    pub fn serialize<S, V>(
        opt: &Option<BTreeMap<u32, V>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
        V: Serialize,
    {
        match opt {
            Some(map) => super::u32_map_serde::serialize(map, serializer),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D, V>(
        deserializer: D,
    ) -> Result<Option<BTreeMap<u32, V>>, D::Error>
    where
        D: Deserializer<'de>,
        V: Deserialize<'de>,
    {
        let opt = Option::<Wrapper<V>>::deserialize(deserializer)?;
        Ok(opt.map(|w| w.0))
    }
}

/// Serde adapter for `BTreeMap<String, BTreeMap<u32, u32>>` using decimal string inner keys
/// so both TOML and JSON round-trip `MinionSkillIndexLookup` tables cleanly.
mod nested_u32_map_serde {
    use std::collections::BTreeMap;
    use std::fmt;

    use serde::de::{Deserializer, MapAccess, Visitor};
    use serde::ser::{SerializeMap, Serializer};
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize)]
    #[serde(transparent)]
    struct InnerMap(#[serde(with = "super::u32_map_serde")] BTreeMap<u32, u32>);

    pub fn serialize<S>(
        map: &BTreeMap<String, BTreeMap<u32, u32>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut ser_map = serializer.serialize_map(Some(map.len()))?;
        for (k, inner) in map {
            ser_map.serialize_entry(k, &InnerMap(inner.clone()))?;
        }
        ser_map.end()
    }

    pub fn deserialize<'de, D>(
        deserializer: D,
    ) -> Result<BTreeMap<String, BTreeMap<u32, u32>>, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct OuterVisitor;

        impl<'de> Visitor<'de> for OuterVisitor {
            type Value = BTreeMap<String, BTreeMap<u32, u32>>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map of grantedEffect names to u32->u32 maps")
            }

            fn visit_map<M>(self, mut access: M) -> Result<Self::Value, M::Error>
            where
                M: MapAccess<'de>,
            {
                let mut out = BTreeMap::new();
                while let Some((k, v)) = access.next_entry::<String, InnerMap>()? {
                    out.insert(k, v.0);
                }
                Ok(out)
            }
        }

        deserializer.deserialize_map(OuterVisitor)
    }
}
