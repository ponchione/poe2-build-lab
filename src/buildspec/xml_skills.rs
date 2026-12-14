use std::collections::BTreeMap;

use quick_xml::Reader;
use quick_xml::events::BytesStart;

use super::BuildSpecError;
use super::schema::{GemSpec, SkillGroup};
use super::xml_attrs::{ParsedItemXml, ParsedSpecXml, for_each_attr};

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

pub(crate) fn apply_attribute_other_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    spec: &mut ParsedSpecXml,
) -> Result<(), BuildSpecError> {
    let mut node_id = None;
    let mut dn = None;
    for_each_attr(e, reader, |k, v| match k {
        "id" => node_id = v.parse::<u32>().ok(),
        "dn" if !v.is_empty() => dn = Some(v.into_owned()),
        _ => {}
    })?;
    if let (Some(n), Some(name)) = (node_id, dn) {
        spec.other_attrs.insert(n, name);
    }
    Ok(())
}

pub(crate) fn apply_item_mod_range_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    item: &mut ParsedItemXml,
) -> Result<(), BuildSpecError> {
    let mut mod_id = None;
    let mut range = None;
    for_each_attr(e, reader, |k, v| match k {
        "id" => mod_id = v.parse::<u32>().ok(),
        "range" if !v.is_empty() => range = Some(v.into_owned()),
        _ => {}
    })?;
    if let (Some(id), Some(r)) = (mod_id, range) {
        item.mod_ranges.insert(id, r);
    }
    Ok(())
}

pub(crate) fn gem_has_user_overrides(gem: &GemSpec) -> bool {
    !gem.enabled
        || !gem.enable_global1
        || gem.quality != 0
        || gem.count.is_some()
        || gem.skill_part.is_some()
        || gem.skill_part_calcs.is_some()
        || gem.skill_stage_count.is_some()
        || gem.skill_stage_count_calcs.is_some()
        || gem.skill_mine_count.is_some()
        || gem.skill_mine_count_calcs.is_some()
        || gem.skill_minion.is_some()
        || gem.skill_minion_calcs.is_some()
        || gem.skill_minion_item_set.is_some()
        || gem.skill_minion_item_set_calcs.is_some()
        || gem.skill_minion_skill.is_some()
        || gem.skill_minion_skill_calcs.is_some()
        || gem.corrupted
        || gem.corrupt_level != 0
        || !gem.stat_set.is_empty()
        || !gem.stat_set_calcs.is_empty()
        || !gem.minion_skill_stat_set_lookup.is_empty()
        || !gem.minion_skill_stat_set_lookup_calcs.is_empty()
        || gem.note.is_some()
}

pub(crate) fn is_unmodified_generated_skill_group(group: &SkillGroup) -> bool {
    let Some(ref source) = group.source else {
        return false;
    };
    if source.is_empty() {
        return false;
    }
    let expected_sets: &[u8] = match group.slot.as_deref() {
        Some("Weapon 1" | "Weapon 2") => &[1],
        Some("Weapon 1 Swap" | "Weapon 2 Swap") => &[2],
        Some("Weapon 1 Set 3" | "Weapon 2 Set 3") => &[3],
        _ => &[1, 2, 3],
    };
    group.gems.len() <= 1
        && group
            .gems
            .first()
            .is_none_or(|g| !gem_has_user_overrides(g))
        && group.label.is_none()
        && group.enabled
        && !group.full_dps
        && group.group_count.is_none_or(|c| c == 1)
        && group.main_active_skill == 1
        && group.sets.as_slice() == expected_sets
}

pub(crate) fn filter_generated_skills_remapping_main(
    raw_skills: Vec<SkillGroup>,
    main_socket_group: u32,
) -> (Vec<SkillGroup>, u32) {
    let target_idx = main_socket_group.saturating_sub(1) as usize;
    let mut kept = Vec::with_capacity(raw_skills.len());
    let mut remapped_main = 1u32;
    let mut found_main = false;
    for (idx, group) in raw_skills.into_iter().enumerate() {
        let is_main = idx == target_idx;
        if !is_main && is_unmodified_generated_skill_group(&group) {
            continue;
        }
        kept.push(group);
        if is_main {
            remapped_main = kept.len() as u32;
            found_main = true;
        }
    }
    if !found_main {
        remapped_main = main_socket_group.min((kept.len().max(1)) as u32).max(1);
    }
    (kept, remapped_main)
}
