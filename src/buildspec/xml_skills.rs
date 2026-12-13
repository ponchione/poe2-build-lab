use std::collections::BTreeMap;

use quick_xml::Reader;
use quick_xml::events::BytesStart;

use super::BuildSpecError;
use super::schema::{GemSpec, SkillGroup};
use super::xml_attrs::for_each_attr;

pub(crate) fn parse_skill_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
) -> Result<(SkillGroup, bool), BuildSpecError> {
    let mut active = false;
    let mut enabled_attr = false;
    let mut full_dps = false;
    let mut removed = false;
    let mut set1 = true;
    let mut set2 = true;
    let mut set3_opt = None;
    let mut label = None;
    let mut slot = None;
    let mut source = None;
    let mut group_count = None;
    let mut main_active_skill = 1u32;

    for_each_attr(e, reader, |k, v| match k {
        "active" => active = v == "true",
        "enabled" => enabled_attr = v == "true",
        "includeInFullDPS" => full_dps = v == "true",
        "removed" => removed = v == "true",
        "set1" => set1 = v == "true",
        "set2" => set2 = v == "true",
        "set3" => set3_opt = Some(v == "true"),
        "label" if !v.is_empty() => label = Some(v.into_owned()),
        "slot" if !v.is_empty() => slot = Some(v.into_owned()),
        "source" if !v.is_empty() => source = Some(v.into_owned()),
        "groupCount" => group_count = v.parse().ok(),
        "mainActiveSkill" => {
            if let Ok(parsed) = v.parse() {
                main_active_skill = parsed;
            }
        }
        _ => {}
    })?;

    let set3 = set3_opt.unwrap_or(set1 && set2);
    let mut sets = Vec::with_capacity(3);
    if set1 {
        sets.push(1);
    }
    if set2 {
        sets.push(2);
    }
    if set3 {
        sets.push(3);
    }
    if sets.is_empty() {
        sets.extend_from_slice(&[1, 2, 3]);
    }

    Ok((
        SkillGroup {
            role: String::new(),
            enabled: active || enabled_attr,
            sets,
            full_dps,
            label,
            slot,
            source,
            group_count,
            main_active_skill,
            gems: Vec::new(),
        },
        removed,
    ))
}

pub(crate) fn parse_gem_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
) -> Result<GemSpec, BuildSpecError> {
    let mut gem = GemSpec::default();
    let mut gem_id: Option<String> = None;
    let mut raw_skill_id: Option<String> = None;

    for_each_attr(e, reader, |k, v| match k {
        "gemId" if !v.is_empty() && v != "nil" => gem_id = Some(v.into_owned()),
        "skillId" if !v.is_empty() && v != "nil" => raw_skill_id = Some(v.into_owned()),
        "nameSpec" if v.starts_with("Spectre:") || v.starts_with("Companion:") => {
            gem.name_spec = Some(v.into_owned());
        }
        "level" => {
            if let Ok(parsed) = v.parse() {
                gem.level = parsed;
            }
        }
        "quality" => {
            if let Ok(parsed) = v.parse() {
                gem.quality = parsed;
            }
        }
        "enabled" => gem.enabled = v == "true",
        "enableGlobal1" => gem.enable_global1 = v == "true",
        "enableGlobal2" => gem.enable_global2 = v == "true",
        "count" => gem.count = v.parse::<u32>().ok().filter(|&c| c != 1),
        "corrupted" => gem.corrupted = v == "true",
        "corruptLevel" => {
            if let Ok(parsed) = v.parse() {
                gem.corrupt_level = parsed;
            }
        }
        "variantId" if !v.is_empty() && v != "nil" => gem.variant_id = Some(v.into_owned()),
        "skillPart" => gem.skill_part = v.parse().ok(),
        "skillPartCalcs" => gem.skill_part_calcs = v.parse().ok(),
        "skillStageCount" => gem.skill_stage_count = v.parse().ok(),
        "skillStageCountCalcs" => gem.skill_stage_count_calcs = v.parse().ok(),
        "skillMineCount" => gem.skill_mine_count = v.parse().ok(),
        "skillMineCountCalcs" => gem.skill_mine_count_calcs = v.parse().ok(),
        "skillMinion" if !v.is_empty() && v != "nil" => gem.skill_minion = Some(v.into_owned()),
        "skillMinionCalcs" if !v.is_empty() && v != "nil" => {
            gem.skill_minion_calcs = Some(v.into_owned());
        }
        "skillMinionItemSet" => gem.skill_minion_item_set = v.parse().ok(),
        "skillMinionItemSetCalcs" => gem.skill_minion_item_set_calcs = v.parse().ok(),
        "skillMinionSkill" => gem.skill_minion_skill = v.parse().ok(),
        "skillMinionSkillCalcs" => gem.skill_minion_skill_calcs = v.parse().ok(),
        "note" if !v.is_empty() => gem.note = Some(v.into_owned()),
        _ => {}
    })?;

    match gem_id {
        Some(gid) => {
            gem.id = gid;
            gem.skill_id = None;
        }
        None => {
            gem.skill_id = raw_skill_id;
        }
    }
    Ok(gem)
}

pub(crate) fn apply_stat_set_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    out: &mut BTreeMap<String, u32>,
) -> Result<(), BuildSpecError> {
    let mut ge = None;
    let mut idx = None;
    for_each_attr(e, reader, |k, v| match k {
        "grantedEffect" if !v.is_empty() => ge = Some(v.into_owned()),
        "index" => idx = v.parse::<u32>().ok(),
        _ => {}
    })?;
    if let (Some(g), Some(i)) = (ge, idx) {
        out.insert(g, i);
    }
    Ok(())
}

pub(crate) fn apply_minion_skill_map_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    granted_effect: &str,
    out: &mut BTreeMap<String, BTreeMap<u32, u32>>,
) -> Result<(), BuildSpecError> {
    let mut skill_idx = None;
    let mut stat_idx = None;
    for_each_attr(e, reader, |k, v| match k {
        "skillIndex" => skill_idx = v.parse::<u32>().ok(),
        "statSetIndex" => stat_idx = v.parse::<u32>().ok(),
        _ => {}
    })?;
    if let (Some(sk), Some(st)) = (skill_idx, stat_idx) {
        out.entry(granted_effect.to_string())
            .or_default()
            .insert(sk, st);
    }
    Ok(())
}
