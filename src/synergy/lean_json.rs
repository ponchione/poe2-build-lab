use std::collections::BTreeSet;

use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer};

fn is_present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    IgnoredAny::deserialize(deserializer).map(|_| true)
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct LeanStatSet {
    pub(super) described_lines: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct LeanVariantEffect {
    pub(super) stats: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct LeanGrantedEffect {
    pub(super) is_support: bool,
    pub(super) skill_types: BTreeSet<String>,
    pub(super) minion_skill_types: BTreeSet<String>,
    pub(super) cannot_be_supported: bool,
}

/// Entity payload fields the synergy engine reads. Ingest writes no nulls or empty strings here.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct LeanEntityJson {
    #[serde(rename = "isKeystone")]
    pub(super) is_keystone: bool,
    #[serde(rename = "isNotable")]
    pub(super) is_notable: bool,
    #[serde(rename = "isAscendancyStart")]
    pub(super) is_ascendancy_start: bool,
    #[serde(rename = "isMultipleChoiceOption")]
    pub(super) is_multiple_choice_option: bool,
    #[serde(rename = "ascendancyId")]
    pub(super) ascendancy_id: Option<String>,
    pub(super) ascendancy_name: Option<String>,
    pub(super) ascendancy_class: Option<String>,
    pub(super) scope_class: Option<String>,
    pub(super) gem_family: Option<String>,
    pub(super) description: Option<String>,
    pub(super) additional_descriptions: Vec<String>,
    pub(super) stat_sets: Vec<LeanStatSet>,
    #[serde(rename = "_overlay", deserialize_with = "is_present")]
    pub(super) has_overlay: bool,
    pub(super) body: Option<String>,
    pub(super) lines: Vec<String>,
    pub(super) buff_lines: Vec<String>,
    pub(super) enchant_lines: Vec<String>,
    pub(super) rune_lines: Vec<String>,
    pub(super) implicit_lines: Vec<String>,
    pub(super) explicit_lines: Vec<String>,
    pub(super) raw: Option<String>,
    pub(super) name: Option<String>,
    pub(super) base_name: Option<String>,
    pub(super) implicit: Option<String>,
    pub(super) stat: Option<String>,
    pub(super) clean_stats: Vec<String>,
    pub(super) stats: Vec<String>,
    #[serde(rename = "variantEffects")]
    pub(super) variant_effects: Vec<LeanVariantEffect>,
    pub(super) tags: Vec<String>,
    pub(super) category: Option<String>,
    pub(super) item_type: Option<String>,
    pub(super) league: Option<String>,
    pub(super) skill_types: BTreeSet<String>,
    pub(super) minion_skill_types: BTreeSet<String>,
    pub(super) cannot_be_supported: bool,
    pub(super) ignore_minion_types: bool,
    pub(super) granted_effects: Vec<LeanGrantedEffect>,
    pub(super) require_skill_types: Vec<String>,
    pub(super) exclude_skill_types: Vec<String>,
}

pub(super) const DOMAIN_TERMS: &[(&str, &[&str])] = &[
    (
        "armour_break",
        &[
            "broken armour",
            "break armour",
            "breaks armour",
            "armour break",
        ],
    ),
    ("attack", &["attack"]),
    ("bleeding", &["bleed", "blood loss", "incision"]),
    ("blind", &["blind"]),
    ("block", &["block", "parr"]),
    ("chaos", &["chaos", "poison", "wither"]),
    ("charm", &["charm"]),
    ("cold", &["cold", "freeze", "frozen", "chill", "shatter"]),
    ("corpse", &["corpse"]),
    ("critical", &["critical"]),
    ("curse", &["curse"]),
    ("electrocute", &["electrocut"]),
    ("endurance_charge", &["endurance charge"]),
    ("energy_shield", &["energy shield"]),
    ("exposure", &["exposure"]),
    ("fire", &["fire", "ignite", "flammability", "burning"]),
    ("flask", &["flask"]),
    ("freeze", &["freeze", "frozen", "shatter"]),
    ("frenzy_charge", &["frenzy charge"]),
    ("ignite", &["ignite", "ignited", "flammability"]),
    ("impale", &["impal"]),
    ("life", &["maximum life", "life flask", "life leech"]),
    ("lightning", &["lightning", "shock", "electrocute"]),
    ("mana", &["maximum mana", "mana flask"]),
    ("melee", &["melee", "strike", "slam"]),
    ("minion", &["minion", "companion"]),
    ("physical", &["physical"]),
    ("pin", &["pinning", "pinned", "pin buildup"]),
    ("poison", &["poison"]),
    ("power_charge", &["power charge"]),
    ("presence", &["presence"]),
    (
        "projectile",
        &["projectile", "bow", "crossbow", "spear", "bolt", "arrow"],
    ),
    ("rage", &["rage"]),
    ("remnant", &["remnant", "infusion"]),
    ("shock", &["shock"]),
    ("spell", &["spell"]),
    ("stealth", &["stealth", "ambush"]),
    ("stun", &["stun"]),
    ("thorns", &["thorns", "retaliat"]),
    ("totem", &["totem"]),
    ("wither", &["wither"]),
];
