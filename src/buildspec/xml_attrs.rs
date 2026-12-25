use std::borrow::Cow;
use std::collections::BTreeMap;
use std::str::FromStr;

use quick_xml::encoding::Decoder;
use quick_xml::events::BytesStart;

use super::BuildSpecError;
use super::schema::{ConfigValue, CustomModifierBlock, ItemSpec};
use super::xml_fmt::{parse_mastery_effects, parse_u32_csv};

pub(crate) const VARIANT_ALT_ATTRS: [&str; 5] = [
    "variantAlt",
    "variantAlt2",
    "variantAlt3",
    "variantAlt4",
    "variantAlt5",
];

/// Decoded attributes of one element.
pub(crate) struct Attrs<'a>(Vec<(&'a str, Cow<'a, str>)>);

impl<'a> Attrs<'a> {
    pub(crate) fn read(e: &'a BytesStart<'_>, decoder: Decoder) -> Result<Self, BuildSpecError> {
        let mut out = Vec::new();
        for attr in e.attributes() {
            let attr = attr.map_err(|err| BuildSpecError::XmlParse(err.to_string()))?;
            let key = std::str::from_utf8(attr.key.into_inner()).map_err(|err| {
                BuildSpecError::XmlParse(format!("invalid UTF-8 attr key: {err}"))
            })?;
            let value = attr.decode_and_unescape_value(decoder).map_err(|err| {
                BuildSpecError::XmlParse(format!("invalid attr `{key}` value: {err}"))
            })?;
            out.push((key, value));
        }
        Ok(Self(out))
    }

    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        let (_, value) = self.0.iter().find(|(k, _)| *k == key)?;
        Some(value)
    }

    pub(crate) fn string(&self, key: &str) -> Option<String> {
        self.get(key).map(str::to_string)
    }

    pub(crate) fn non_empty(&self, key: &str) -> Option<String> {
        self.string(key).filter(|v| !v.is_empty())
    }

    pub(crate) fn parse<T: FromStr>(&self, key: &str) -> Option<T> {
        self.get(key)?.parse().ok()
    }

    pub(crate) fn flag_or(&self, key: &str, default: bool) -> bool {
        self.get(key).map_or(default, |v| v == "true")
    }

    pub(crate) fn flag(&self, key: &str) -> bool {
        self.flag_or(key, false)
    }

    pub(crate) fn node_list(&self, key: &str) -> Vec<u32> {
        self.get(key).map(parse_u32_csv).unwrap_or_default()
    }
}

#[derive(Debug, Default)]
pub(crate) struct ParsedSpecXml {
    pub class_id: Option<u32>,
    pub class_internal_id: Option<u32>,
    pub ascend_class_id: Option<u32>,
    pub ascendancy_internal_id: Option<String>,
    pub all_nodes: Vec<u32>,
    pub weapon_set_1: Vec<u32>,
    pub weapon_set_2: Vec<u32>,
    pub weapon_set_3: Vec<u32>,
    pub str_nodes: Vec<u32>,
    pub dex_nodes: Vec<u32>,
    pub int_nodes: Vec<u32>,
    pub other_attrs: BTreeMap<u32, String>,
    pub variants: BTreeMap<u32, u32>,
    pub mastery_effects: BTreeMap<u32, u32>,
    pub sockets: Vec<(u32, u32)>,
}

impl ParsedSpecXml {
    pub(crate) fn from_attrs(attrs: &Attrs<'_>) -> Self {
        Self {
            class_id: attrs.parse("classId"),
            class_internal_id: attrs.parse("classInternalId"),
            ascend_class_id: attrs.parse("ascendClassId"),
            ascendancy_internal_id: attrs.string("ascendancyInternalId"),
            all_nodes: attrs.node_list("nodes"),
            mastery_effects: attrs
                .get("masteryEffects")
                .map(parse_mastery_effects)
                .unwrap_or_default(),
            ..Self::default()
        }
    }
}

#[derive(Debug)]
pub(crate) struct ParsedSlotXml {
    pub name: String,
    pub item_id: u32,
    pub active: bool,
    pub note: Option<String>,
}

impl ParsedSlotXml {
    pub(crate) fn from_attrs(attrs: &Attrs<'_>) -> Option<Self> {
        Some(Self {
            name: attrs.string("name")?,
            item_id: attrs.parse("itemId")?,
            active: attrs.flag("active"),
            note: attrs.non_empty("note"),
        })
    }
}

#[derive(Debug, Default)]
pub(crate) struct ParsedItemSetXml {
    pub weapon_set: Option<u8>,
    pub slots: Vec<ParsedSlotXml>,
    pub runes: BTreeMap<String, String>,
}

#[derive(Debug, Default)]
pub(crate) struct ParsedConfigSetXml {
    pub inputs: BTreeMap<String, ConfigValue>,
    pub custom_modifier_blocks: Vec<CustomModifierBlock>,
}

pub(crate) fn parse_weapon_set(attrs: &Attrs<'_>) -> Option<u8> {
    attrs
        .parse("weaponSet")
        .or(attrs.flag("useSecondWeaponSet").then_some(2))
}

/// The PoB2 item id and the item, whose text is filled in from the element's content.
pub(crate) fn parse_item(attrs: &Attrs<'_>) -> (u32, ItemSpec) {
    let id = attrs.parse("id").unwrap_or(0);
    let alts: [Option<u32>; 5] = VARIANT_ALT_ATTRS.map(|key| attrs.parse(key));
    let used = alts.iter().rposition(Option::is_some).map_or(0, |i| i + 1);
    let item = ItemSpec {
        key: format!("item-{id}"),
        variant: attrs.parse("variant"),
        variant_alts: alts[..used].iter().map(|v| v.unwrap_or(0)).collect(),
        ..ItemSpec::default()
    };
    (id, item)
}

pub(crate) fn parse_config_input(
    attrs: &Attrs<'_>,
) -> Result<(String, ConfigValue), BuildSpecError> {
    let name = attrs.string("name").ok_or_else(|| {
        BuildSpecError::InvalidXml("<Input> element missing 'name' attribute".to_string())
    })?;
    let value = if let Some(number) = attrs.get("number") {
        let trimmed = number.trim();
        if let Ok(i) = trimmed.parse::<i64>() {
            ConfigValue::Int(i)
        } else {
            let f = trimmed.parse::<f64>().map_err(|_| {
                BuildSpecError::InvalidXml(format!(
                    "invalid number attribute '{number}' on <Input name=\"{name}\">"
                ))
            })?;
            if !f.is_finite() {
                return Err(BuildSpecError::InvalidXml(format!(
                    "non-finite number attribute '{number}' on <Input name=\"{name}\">"
                )));
            }
            ConfigValue::Float(f)
        }
    } else if attrs.get("boolean").is_some() {
        ConfigValue::Bool(attrs.flag("boolean"))
    } else if let Some(s) = attrs.string("string") {
        ConfigValue::String(s)
    } else {
        return Err(BuildSpecError::InvalidXml(format!(
            "<Input name=\"{name}\"> missing number, boolean, or string attribute"
        )));
    };
    Ok((name, value))
}
