use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::BuildSpecError;
use super::milestones::default_milestone;
use super::visitors::{nested_u32_map_serde, u32_map_opt_serde, u32_map_serde};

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

const fn cls(name: &'static str, integer_id: u32, start_node_id: u32) -> ClassInfo {
    ClassInfo {
        name,
        integer_id,
        start_node_id,
    }
}

const fn asc(
    class_name: &'static str,
    internal_id: &'static str,
    display_name: &'static str,
    ascend_class_id: u32,
    start_node_id: u32,
) -> AscendancyInfo {
    AscendancyInfo {
        class_name,
        internal_id,
        display_name,
        ascend_class_id,
        start_node_id,
    }
}

/// All playable PoE 2 v1.0 classes from `TreeData/1_0/tree.lua`.
pub const CLASSES_1_0: &[ClassInfo] = &[
    cls("Witch", 1, 54447),
    cls("Ranger", 2, 50459),
    cls("Duelist", 3, 50986),
    cls("Shadow", 4, 44683),
    cls("Warrior", 6, 47175),
    cls("Sorceress", 7, 54447),
    cls("Huntress", 8, 50459),
    cls("Mercenary", 9, 50986),
    cls("Monk", 10, 44683),
    cls("Druid", 11, 61525),
];

/// All 27 named PoE 2 v1.0 ascendancies from `TreeData/1_0/tree.lua`.
pub const ASCENDANCIES_1_0: &[AscendancyInfo] = &[
    asc("Witch", "Witch1", "Infernalist", 1, 32699),
    asc("Witch", "Witch2", "Blood Mage", 2, 59822),
    asc("Witch", "Witch3", "Lich", 3, 23710),
    asc("Witch", "Witch3b", "Abyssal Lich", 4, 23710),
    asc("Ranger", "Ranger1", "Deadeye", 1, 46990),
    asc("Ranger", "Ranger3", "Pathfinder", 2, 1583),
    asc("Duelist", "Duelist1", "Master at Arms", 1, 62386),
    asc("Duelist", "Duelist2", "Knight", 2, 39383),
    asc("Shadow", "Shadow1", "Assassin", 1, 5162),
    asc("Shadow", "Shadow2", "Infiltrator", 2, 45406),
    asc("Warrior", "Warrior1", "Titan", 1, 32534),
    asc("Warrior", "Warrior2", "Warbringer", 2, 33812),
    asc("Warrior", "Warrior3", "Smith of Kitava", 3, 5852),
    asc("Sorceress", "Sorceress1", "Stormweaver", 1, 40721),
    asc("Sorceress", "Sorceress2", "Chronomancer", 2, 22147),
    asc("Sorceress", "Sorceress3", "Disciple of Varashta", 3, 8305),
    asc("Huntress", "Huntress1", "Amazon", 1, 41736),
    asc("Huntress", "Huntress2", "Spirit Walker", 2, 63493),
    asc("Huntress", "Huntress3", "Ritualist", 3, 36365),
    asc("Mercenary", "Mercenary1", "Tactician", 1, 36252),
    asc("Mercenary", "Mercenary2", "Witchhunter", 2, 7120),
    asc("Mercenary", "Mercenary3", "Gemling Legionnaire", 3, 55536),
    asc("Monk", "Monk1", "Martial Artist", 1, 11495),
    asc("Monk", "Monk2", "Invoker", 2, 9994),
    asc("Monk", "Monk3", "Acolyte of Chayula", 3, 74),
    asc("Druid", "Druid1", "Oracle", 1, 42761),
    asc("Druid", "Druid2", "Shaman", 2, 35535),
];

pub fn lookup_class(name: &str) -> Option<&'static ClassInfo> {
    CLASSES_1_0
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(name))
}

pub(super) fn lookup_class_by_id(integer_id: u32) -> Option<&'static ClassInfo> {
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

pub(super) fn lookup_ascendancy_by_legacy_id(
    class_name: &str,
    ascend_class_id: u32,
) -> Option<&'static AscendancyInfo> {
    ASCENDANCIES_1_0
        .iter()
        .find(|a| a.class_name == class_name && a.ascend_class_id == ascend_class_id)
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
#[serde(default)]
pub struct TreeSpec {
    /// Weapon-set-0 node IDs; class start and ascendancy start are implied.
    pub nodes: Vec<u32>,
    pub weapon_set_1: Vec<u32>,
    pub weapon_set_2: Vec<u32>,
    pub weapon_set_3: Vec<u32>,
    pub attributes: AttributeOverrides,
    /// Variant node ID -> selected `effectId`.
    #[serde(with = "u32_map_serde")]
    pub variants: BTreeMap<u32, u32>,
    /// Jewel socket node ID -> item `key` in `BuildSpec.items`.
    #[serde(with = "u32_map_serde")]
    pub jewels: BTreeMap<u32, String>,
    /// Optimizer backbone nodes (`docs/SPEC.md` §6.10).
    pub required: Vec<u32>,
    /// Solver allocation order for milestone prefix staging (`docs/SPEC.md` §6.3, §6.10, M15).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub allocation_order: Vec<u32>,
    /// Optional legacy mastery selections (`masteryNodeId -> effectId`).
    #[serde(skip_serializing_if = "BTreeMap::is_empty", with = "u32_map_serde")]
    pub mastery_effects: BTreeMap<u32, u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AttributeOverrides {
    pub str: Vec<u32>,
    pub dex: Vec<u32>,
    pub int: Vec<u32>,
    /// Alternate attribute node choices (e.g. Pathfinder `Traveller's Wisdom` `<other id="..." dn="..."/>`).
    #[serde(skip_serializing_if = "BTreeMap::is_empty", with = "u32_map_serde")]
    pub other: BTreeMap<u32, String>,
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

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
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
    /// Optional PoB2 `<ModRange id="..." range="..."/>` roll overrides preserved across XML round-trips.
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        with = "u32_map_serde"
    )]
    pub mod_ranges: BTreeMap<u32, String>,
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
#[derive(Debug, Clone, Serialize, PartialEq)]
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
#[serde(default)]
pub struct BuildSpecOverride {
    pub meta: Option<MetaOverride>,
    pub character: Option<CharacterOverride>,
    pub tree: Option<TreeOverride>,
    pub skills: Option<Vec<SkillGroup>>,
    pub items: Option<Vec<ItemSpec>>,
    pub runes: Option<BTreeMap<String, String>>,
    pub starter_gear: Option<StarterGearSpec>,
    pub objective: Option<ObjectiveSpec>,
    pub answers: Option<Vec<AilmentAnswer>>,
    pub config: Option<BTreeMap<String, ConfigValue>>,
    pub custom_modifier_blocks: Option<Vec<CustomModifierBlock>>,
    pub spectres: Option<Vec<String>>,
    pub beast_companions: Option<Vec<String>>,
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
        load_toml_or_json(path)
    }

    /// Load a base `BuildSpec` and, if `milestone` is `Some(m)`, merge a sibling
    /// `<stem>.<m>.toml` / `<stem>.<m>.json` (falling back to `spec.<m>.toml` / `spec.<m>.json`)
    /// override file if present.
    pub fn load_with_milestone(
        base_path: &Path,
        milestone: Option<&str>,
    ) -> Result<Self, BuildSpecError> {
        let mut spec = Self::from_file(base_path)?;
        spec.apply_milestone_override_from_dir(base_path, milestone)?;
        Ok(spec)
    }

    pub(crate) fn apply_milestone_override_from_dir(
        &mut self,
        base_path: &Path,
        milestone: Option<&str>,
    ) -> Result<(), BuildSpecError> {
        if let Some(m) = milestone {
            if let Some(parent) = base_path.parent() {
                let stem = base_path.file_stem().and_then(|s| s.to_str());
                let mut candidates = Vec::with_capacity(4);
                if let Some(s) = stem.filter(|s| !s.is_empty()) {
                    candidates.push(parent.join(format!("{s}.{m}.toml")));
                    candidates.push(parent.join(format!("{s}.{m}.json")));
                }
                if stem != Some("spec") && stem != Some("live") {
                    candidates.push(parent.join(format!("spec.{m}.toml")));
                    candidates.push(parent.join(format!("spec.{m}.json")));
                }
                if let Some(override_path) = candidates.into_iter().find(|p| p.is_file()) {
                    let ov = BuildSpecOverride::from_file(&override_path)?;
                    self.apply_override(ov);
                }
            }
            self.meta.milestone = m.to_string();
        }
        Ok(())
    }

    /// Apply a partial milestone override onto this spec in place.
    ///
    /// Map fields (`tree.variants`, `tree.jewels`, `tree.mastery_effects`, `runes`, `config`)
    /// merge incoming keys when non-empty and clear the base map when explicitly empty (`{}`).
    pub fn apply_override(&mut self, ov: BuildSpecOverride) {
        if let Some(meta) = ov.meta {
            assign_opt(&mut self.meta.slug, meta.slug);
            assign_opt(&mut self.meta.milestone, meta.milestone);
            assign_opt(&mut self.meta.profile, meta.profile);
            assign_opt(&mut self.meta.core_mechanics, meta.core_mechanics);
            assign_some(&mut self.meta.author, meta.author);
            assign_some(&mut self.meta.description, meta.description);
        }
        if let Some(ch) = ov.character {
            assign_opt(&mut self.character.class, ch.class);
            assign_opt(&mut self.character.ascendancy, ch.ascendancy);
            assign_opt(&mut self.character.level, ch.level);
            assign_opt(&mut self.character.main_socket_group, ch.main_socket_group);
            assign_opt(&mut self.character.weapon_set, ch.weapon_set);
        }
        if let Some(tree) = ov.tree {
            assign_opt(&mut self.tree.nodes, tree.nodes);
            assign_opt(&mut self.tree.weapon_set_1, tree.weapon_set_1);
            assign_opt(&mut self.tree.weapon_set_2, tree.weapon_set_2);
            assign_opt(&mut self.tree.weapon_set_3, tree.weapon_set_3);
            assign_opt(&mut self.tree.attributes, tree.attributes);
            merge_opt_map(&mut self.tree.variants, tree.variants);
            merge_opt_map(&mut self.tree.jewels, tree.jewels);
            assign_opt(&mut self.tree.required, tree.required);
            assign_opt(&mut self.tree.allocation_order, tree.allocation_order);
            merge_opt_map(&mut self.tree.mastery_effects, tree.mastery_effects);
        }
        assign_opt(&mut self.skills, ov.skills);
        assign_opt(&mut self.items, ov.items);
        merge_opt_map(&mut self.runes, ov.runes);
        assign_opt(&mut self.starter_gear, ov.starter_gear);
        assign_opt(&mut self.objective, ov.objective);
        assign_opt(&mut self.answers, ov.answers);
        merge_opt_map(&mut self.config, ov.config);
        assign_opt(&mut self.custom_modifier_blocks, ov.custom_modifier_blocks);
        assign_opt(&mut self.spectres, ov.spectres);
        assign_opt(&mut self.beast_companions, ov.beast_companions);
        assign_opt(&mut self.uptime_claims, ov.uptime_claims);
    }
}

fn assign_opt<T>(dst: &mut T, src: Option<T>) {
    if let Some(val) = src {
        *dst = val;
    }
}

fn assign_some<T>(dst: &mut Option<T>, src: Option<T>) {
    if src.is_some() {
        *dst = src;
    }
}

fn merge_opt_map<K: Ord, V>(target: &mut BTreeMap<K, V>, incoming: Option<BTreeMap<K, V>>) {
    if let Some(map) = incoming {
        if map.is_empty() {
            target.clear();
        } else {
            target.extend(map);
        }
    }
}

impl BuildSpecOverride {
    pub fn from_file(path: &Path) -> Result<Self, BuildSpecError> {
        load_toml_or_json(path)
    }
}

fn load_toml_or_json<T: DeserializeOwned>(path: &Path) -> Result<T, BuildSpecError> {
    let text = fs::read_to_string(path).map_err(|source| BuildSpecError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let parse_toml = || toml::from_str(&text).map_err(|e| BuildSpecError::TomlParse(e.to_string()));
    let parse_json =
        || serde_json::from_str(&text).map_err(|e| BuildSpecError::JsonParse(e.to_string()));
    match path.extension().and_then(|s| s.to_str()) {
        Some("toml") => parse_toml(),
        Some("json") => parse_json(),
        _ => parse_toml().or_else(|_| parse_json()),
    }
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
