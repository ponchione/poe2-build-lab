use std::borrow::Cow;
use std::collections::BTreeMap;

use quick_xml::Reader;
use quick_xml::events::BytesStart;

use super::BuildSpecError;
use super::schema::{ConfigValue, CustomModifierBlock, SkillGroup};
use super::xml_fmt::{parse_mastery_effects, parse_u32_csv};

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

#[derive(Debug)]
pub(crate) struct ParsedItemXml {
    pub id: u32,
    pub raw: String,
    pub variant: Option<u32>,
    pub variant_alts: Vec<u32>,
    pub mod_ranges: BTreeMap<u32, String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedSlotXml {
    pub name: String,
    pub item_id: u32,
    pub active: bool,
    pub note: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct ParsedItemSetXml {
    pub id: u32,
    pub weapon_set: Option<u8>,
    pub slots: Vec<ParsedSlotXml>,
    pub runes: BTreeMap<String, String>,
}

#[derive(Debug, Default)]
pub(crate) struct ParsedSkillSetXml {
    pub id: u32,
    pub skills: Vec<SkillGroup>,
}

#[derive(Debug, Default)]
pub(crate) struct ParsedConfigSetXml {
    pub id: u32,
    pub inputs: BTreeMap<String, ConfigValue>,
    pub custom_modifier_blocks: Vec<CustomModifierBlock>,
}

pub(crate) fn for_each_attr<'a, F>(
    e: &'a BytesStart<'a>,
    reader: &Reader<&[u8]>,
    mut visit: F,
) -> Result<(), BuildSpecError>
where
    F: FnMut(&str, Cow<'a, str>),
{
    let decoder = reader.decoder();
    for attr in e.attributes() {
        let attr = attr.map_err(|err| BuildSpecError::XmlParse(err.to_string()))?;
        let key = std::str::from_utf8(attr.key.as_ref())
            .map_err(|err| BuildSpecError::XmlParse(format!("invalid UTF-8 attr key: {err}")))?;
        let val = attr.decode_and_unescape_value(decoder).map_err(|err| {
            BuildSpecError::XmlParse(format!("invalid attr `{key}` value: {err}"))
        })?;
        visit(key, val);
    }
    Ok(())
}

pub(crate) fn attr_non_empty_string(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    target: &str,
) -> Result<Option<String>, BuildSpecError> {
    let mut found = None;
    for_each_attr(e, reader, |k, v| {
        if k == target && !v.is_empty() {
            found = Some(v.into_owned());
        }
    })?;
    Ok(found)
}

pub(crate) fn attr_parse<T: std::str::FromStr>(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    target: &str,
) -> Result<Option<T>, BuildSpecError> {
    let mut found = None;
    for_each_attr(e, reader, |k, v| {
        if k == target {
            found = v.parse::<T>().ok();
        }
    })?;
    Ok(found)
}

pub(crate) fn parse_attr_pair<A, B>(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    key_a: &str,
    mut parse_a: impl FnMut(Cow<'_, str>) -> Option<A>,
    key_b: &str,
    mut parse_b: impl FnMut(Cow<'_, str>) -> Option<B>,
) -> Result<Option<(A, B)>, BuildSpecError> {
    let (mut a, mut b) = (None, None);
    for_each_attr(e, reader, |k, v| {
        if k == key_a {
            a = parse_a(v);
        } else if k == key_b {
            b = parse_b(v);
        }
    })?;
    Ok(a.zip(b))
}

pub(crate) fn apply_build_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    level: &mut u8,
    class_name: &mut Option<String>,
    ascend_name: &mut Option<String>,
    main_socket_group: &mut u32,
) -> Result<(), BuildSpecError> {
    let mut main_skill_idx = None;
    let mut main_socket_grp = None;
    for_each_attr(e, reader, |k, v| match k {
        "level" => {
            if let Ok(parsed) = v.parse::<u8>() {
                *level = parsed;
            }
        }
        "className" if !v.is_empty() => *class_name = Some(v.into_owned()),
        "ascendClassName" => *ascend_name = Some(v.into_owned()),
        "mainSkillIndex" => main_skill_idx = v.parse::<u32>().ok(),
        "mainSocketGroup" => main_socket_grp = v.parse::<u32>().ok(),
        _ => {}
    })?;
    if let Some(v) = main_skill_idx.or(main_socket_grp) {
        *main_socket_group = v;
    }
    Ok(())
}

pub(crate) fn parse_spec_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
) -> Result<ParsedSpecXml, BuildSpecError> {
    let mut out = ParsedSpecXml::default();
    for_each_attr(e, reader, |k, v| match k {
        "classId" => out.class_id = v.parse().ok(),
        "classInternalId" => out.class_internal_id = v.parse().ok(),
        "ascendClassId" => out.ascend_class_id = v.parse().ok(),
        "ascendancyInternalId" => out.ascendancy_internal_id = Some(v.into_owned()),
        "nodes" => out.all_nodes = parse_u32_csv(&v),
        "masteryEffects" => out.mastery_effects = parse_mastery_effects(&v),
        _ => {}
    })?;
    Ok(out)
}

pub(crate) fn apply_weapon_set_tag(
    tag: &str,
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    spec: &mut ParsedSpecXml,
) -> Result<(), BuildSpecError> {
    let target = match tag {
        "WeaponSet1" => &mut spec.weapon_set_1,
        "WeaponSet2" => &mut spec.weapon_set_2,
        "WeaponSet3" => &mut spec.weapon_set_3,
        _ => return Ok(()),
    };
    for_each_attr(e, reader, |k, v| {
        if k == "nodes" {
            target.extend(parse_u32_csv(&v));
        }
    })
}

pub(crate) fn parse_u32_pair(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    key_a: &str,
    key_b: &str,
) -> Result<Option<(u32, u32)>, BuildSpecError> {
    parse_attr_pair(
        e,
        reader,
        key_a,
        |v| v.parse().ok(),
        key_b,
        |v| v.parse().ok(),
    )
}

pub(crate) fn parse_u32_str_pair(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    key_a: &str,
    key_b: &str,
) -> Result<Option<(u32, String)>, BuildSpecError> {
    parse_attr_pair(
        e,
        reader,
        key_a,
        |v| v.parse().ok(),
        key_b,
        |v| (!v.is_empty()).then(|| v.into_owned()),
    )
}

pub(crate) fn apply_socket_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    spec: &mut ParsedSpecXml,
) -> Result<(), BuildSpecError> {
    if let Some(pair) = parse_u32_pair(e, reader, "nodeId", "itemId")? {
        spec.sockets.push(pair);
    }
    Ok(())
}

pub(crate) fn apply_attribute_override_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    spec: &mut ParsedSpecXml,
) -> Result<(), BuildSpecError> {
    for_each_attr(e, reader, |k, v| match k {
        "strNodes" => spec.str_nodes.extend(parse_u32_csv(&v)),
        "dexNodes" => spec.dex_nodes.extend(parse_u32_csv(&v)),
        "intNodes" => spec.int_nodes.extend(parse_u32_csv(&v)),
        _ => {}
    })
}

pub(crate) fn apply_variant_override_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    spec: &mut ParsedSpecXml,
) -> Result<(), BuildSpecError> {
    if let Some((n, eff)) = parse_u32_pair(e, reader, "nodeId", "effectId")? {
        spec.variants.insert(n, eff);
    }
    Ok(())
}

pub(crate) fn parse_items_header_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
) -> Result<(Option<u32>, Option<u8>), BuildSpecError> {
    let mut active_id = None;
    let mut ws = None;
    let mut use_second = false;
    for_each_attr(e, reader, |k, v| match k {
        "activeItemSet" => active_id = v.parse::<u32>().ok(),
        "weaponSet" => ws = v.parse::<u8>().ok(),
        "useSecondWeaponSet" => use_second = v == "true",
        _ => {}
    })?;
    Ok((active_id, ws.or(use_second.then_some(2))))
}

pub(crate) fn parse_item_set_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
) -> Result<ParsedItemSetXml, BuildSpecError> {
    let mut id = 1u32;
    let mut ws = None;
    let mut use_second = false;
    for_each_attr(e, reader, |k, v| match k {
        "id" => {
            if let Ok(parsed) = v.parse::<u32>() {
                id = parsed;
            }
        }
        "weaponSet" => ws = v.parse::<u8>().ok(),
        "useSecondWeaponSet" => use_second = v == "true",
        _ => {}
    })?;
    Ok(ParsedItemSetXml {
        id,
        weapon_set: ws.or(use_second.then_some(2)),
        slots: Vec::new(),
        runes: BTreeMap::new(),
    })
}

pub(crate) fn parse_item_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
) -> Result<ParsedItemXml, BuildSpecError> {
    let mut id = 0u32;
    let mut variant = None;
    let mut alts = [None::<u32>; 5];
    for_each_attr(e, reader, |k, v| match k {
        "id" => {
            if let Ok(parsed) = v.parse() {
                id = parsed;
            }
        }
        "variant" => variant = v.parse().ok(),
        "variantAlt" => alts[0] = v.parse().ok(),
        "variantAlt2" => alts[1] = v.parse().ok(),
        "variantAlt3" => alts[2] = v.parse().ok(),
        "variantAlt4" => alts[3] = v.parse().ok(),
        "variantAlt5" => alts[4] = v.parse().ok(),
        _ => {}
    })?;
    let last_some = alts.iter().rposition(Option::is_some);
    let variant_alts = match last_some {
        Some(end) => alts[..=end].iter().map(|v| v.unwrap_or(0)).collect(),
        None => Vec::new(),
    };
    Ok(ParsedItemXml {
        id,
        raw: String::new(),
        variant,
        variant_alts,
        mod_ranges: BTreeMap::new(),
    })
}

pub(crate) fn parse_slot_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
) -> Result<Option<ParsedSlotXml>, BuildSpecError> {
    let mut name = None;
    let mut item_id = None;
    let mut active = false;
    let mut note = None;
    for_each_attr(e, reader, |k, v| match k {
        "name" => name = Some(v.into_owned()),
        "itemId" => item_id = v.parse::<u32>().ok(),
        "active" => active = v == "true",
        "note" if !v.is_empty() => note = Some(v.into_owned()),
        _ => {}
    })?;
    Ok(match (name, item_id) {
        (Some(name), Some(item_id)) => Some(ParsedSlotXml {
            name,
            item_id,
            active,
            note,
        }),
        _ => None,
    })
}

pub(crate) fn apply_rune_slot_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    runes: &mut BTreeMap<String, String>,
) -> Result<(), BuildSpecError> {
    if let Some((s, r)) = parse_attr_pair(
        e,
        reader,
        "slotName",
        |v| (!v.is_empty()).then(|| v.into_owned()),
        "runeName",
        |v| (!v.is_empty() && v != "None").then(|| v.into_owned()),
    )? {
        runes.insert(s, r);
    }
    Ok(())
}

pub(crate) fn apply_config_input_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    inputs: &mut BTreeMap<String, ConfigValue>,
) -> Result<(), BuildSpecError> {
    let mut name: Option<String> = None;
    let mut number: Option<String> = None;
    let mut boolean: Option<bool> = None;
    let mut string_val: Option<String> = None;

    for_each_attr(e, reader, |k, v| match k {
        "name" => name = Some(v.into_owned()),
        "number" => number = Some(v.into_owned()),
        "boolean" => boolean = Some(v == "true"),
        "string" => string_val = Some(v.into_owned()),
        _ => {}
    })?;

    let name = name.ok_or_else(|| {
        BuildSpecError::InvalidXml("<Input> element missing 'name' attribute".to_string())
    })?;
    if let Some(num_str) = number {
        let trimmed = num_str.trim();
        let val = if let Ok(i) = trimmed.parse::<i64>() {
            ConfigValue::Int(i)
        } else {
            let f = trimmed.parse::<f64>().map_err(|_| {
                BuildSpecError::InvalidXml(format!(
                    "invalid number attribute '{num_str}' on <Input name=\"{name}\">"
                ))
            })?;
            if !f.is_finite() {
                return Err(BuildSpecError::InvalidXml(format!(
                    "non-finite number attribute '{num_str}' on <Input name=\"{name}\">"
                )));
            }
            ConfigValue::Float(f)
        };
        inputs.insert(name, val);
    } else if let Some(b) = boolean {
        inputs.insert(name, ConfigValue::Bool(b));
    } else if let Some(s) = string_val {
        inputs.insert(name, ConfigValue::String(s));
    } else {
        return Err(BuildSpecError::InvalidXml(format!(
            "<Input name=\"{name}\"> missing number, boolean, or string attribute"
        )));
    }
    Ok(())
}

pub(crate) fn parse_custom_mod_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
) -> Result<(String, bool), BuildSpecError> {
    let mut title = None;
    let mut enabled = true;
    for_each_attr(e, reader, |k, v| match k {
        "title" if !v.is_empty() => title = Some(v.into_owned()),
        "enabled" => enabled = v == "true",
        _ => {}
    })?;
    Ok((title.unwrap_or_else(|| "Default".to_string()), enabled))
}
