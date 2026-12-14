use serde::{Deserialize, Deserializer};

fn de_opt_bool<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(false))
}

fn de_opt_str<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.filter(|s| !s.is_empty()))
}

fn de_str_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let Some(items) = Option::<Vec<Option<String>>>::deserialize(deserializer)? else {
        return Ok(Vec::new());
    };
    Ok(items
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect())
}

fn de_vec_or_null<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

fn de_present<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    let _ = serde::de::IgnoredAny::deserialize(deserializer)?;
    Ok(true)
}

#[derive(Deserialize)]
pub(super) struct LeanStatSet {
    #[serde(default, deserialize_with = "de_str_vec")]
    pub(super) described_lines: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct LeanVariantEffect {
    #[serde(default, deserialize_with = "de_str_vec")]
    pub(super) stats: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct LeanGrantedEffect {
    #[serde(default, deserialize_with = "de_opt_bool")]
    pub(super) is_support: bool,
    #[serde(default, deserialize_with = "de_str_vec")]
    pub(super) skill_types: Vec<String>,
    #[serde(default, deserialize_with = "de_str_vec")]
    pub(super) minion_skill_types: Vec<String>,
    #[serde(default, deserialize_with = "de_opt_bool")]
    pub(super) cannot_be_supported: bool,
}

#[derive(Deserialize)]
pub(super) struct LeanEntityJson {
    #[serde(default, rename = "isKeystone", deserialize_with = "de_opt_bool")]
    pub(super) is_keystone: bool,
    #[serde(default, rename = "isNotable", deserialize_with = "de_opt_bool")]
    pub(super) is_notable: bool,
    #[serde(
        default,
        rename = "isAscendancyStart",
        deserialize_with = "de_opt_bool"
    )]
    pub(super) is_ascendancy_start: bool,
    #[serde(
        default,
        rename = "isMultipleChoiceOption",
        deserialize_with = "de_opt_bool"
    )]
    pub(super) is_multiple_choice_option: bool,
    #[serde(default, rename = "ascendancyId", deserialize_with = "de_opt_str")]
    pub(super) ascendancy_id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_str")]
    pub(super) ascendancy_name: Option<String>,
    #[serde(default, deserialize_with = "de_opt_str")]
    pub(super) ascendancy_class: Option<String>,
    #[serde(default, deserialize_with = "de_opt_str")]
    pub(super) scope_class: Option<String>,
    #[serde(default, deserialize_with = "de_opt_str")]
    pub(super) gem_family: Option<String>,
    #[serde(default, deserialize_with = "de_opt_str")]
    pub(super) description: Option<String>,
    #[serde(default, deserialize_with = "de_str_vec")]
    pub(super) additional_descriptions: Vec<String>,
    #[serde(default, deserialize_with = "de_vec_or_null")]
    pub(super) stat_sets: Vec<LeanStatSet>,
    #[serde(default, rename = "_overlay", deserialize_with = "de_present")]
    pub(super) has_overlay: bool,
    #[serde(default, deserialize_with = "de_opt_str")]
    pub(super) body: Option<String>,
    #[serde(default, deserialize_with = "de_str_vec")]
    pub(super) lines: Vec<String>,
    #[serde(default, deserialize_with = "de_str_vec")]
    pub(super) buff_lines: Vec<String>,
    #[serde(default, deserialize_with = "de_str_vec")]
    pub(super) enchant_lines: Vec<String>,
    #[serde(default, deserialize_with = "de_str_vec")]
    pub(super) rune_lines: Vec<String>,
    #[serde(default, deserialize_with = "de_str_vec")]
    pub(super) implicit_lines: Vec<String>,
    #[serde(default, deserialize_with = "de_str_vec")]
    pub(super) explicit_lines: Vec<String>,
    #[serde(default, deserialize_with = "de_opt_str")]
    pub(super) raw: Option<String>,
    #[serde(default, deserialize_with = "de_opt_str")]
    pub(super) name: Option<String>,
    #[serde(default, deserialize_with = "de_opt_str")]
    pub(super) base_name: Option<String>,
    #[serde(default, deserialize_with = "de_opt_str")]
    pub(super) implicit: Option<String>,
    #[serde(default, deserialize_with = "de_opt_str")]
    pub(super) stat: Option<String>,
    #[serde(default, deserialize_with = "de_str_vec")]
    pub(super) clean_stats: Vec<String>,
    #[serde(default, deserialize_with = "de_str_vec")]
    pub(super) stats: Vec<String>,
    #[serde(
        default,
        rename = "variantEffects",
        deserialize_with = "de_vec_or_null"
    )]
    pub(super) variant_effects: Vec<LeanVariantEffect>,
    #[serde(default, deserialize_with = "de_str_vec")]
    pub(super) tags: Vec<String>,
    #[serde(default, deserialize_with = "de_opt_str")]
    pub(super) category: Option<String>,
    #[serde(default, deserialize_with = "de_opt_str")]
    pub(super) item_type: Option<String>,
    #[serde(default, deserialize_with = "de_opt_str")]
    pub(super) league: Option<String>,
    #[serde(default, deserialize_with = "de_str_vec")]
    pub(super) skill_types: Vec<String>,
    #[serde(default, deserialize_with = "de_str_vec")]
    pub(super) minion_skill_types: Vec<String>,
    #[serde(default, deserialize_with = "de_opt_bool")]
    pub(super) cannot_be_supported: bool,
    #[serde(default, deserialize_with = "de_opt_bool")]
    pub(super) ignore_minion_types: bool,
    #[serde(default, deserialize_with = "de_vec_or_null")]
    pub(super) granted_effects: Vec<LeanGrantedEffect>,
    #[serde(default, deserialize_with = "de_str_vec")]
    pub(super) require_skill_types: Vec<String>,
    #[serde(default, deserialize_with = "de_str_vec")]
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
