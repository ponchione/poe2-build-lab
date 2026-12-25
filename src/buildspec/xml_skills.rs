use super::schema::{GemSpec, SkillGroup};
use super::xml_attrs::Attrs;

pub(crate) fn parse_skill(attrs: &Attrs<'_>) -> SkillGroup {
    let set1 = attrs.flag_or("set1", true);
    let set2 = attrs.flag_or("set2", true);
    let set3 = attrs.flag_or("set3", set1 && set2);
    let mut sets: Vec<u8> = [(1, set1), (2, set2), (3, set3)]
        .into_iter()
        .filter_map(|(set, on)| on.then_some(set))
        .collect();
    if sets.is_empty() {
        sets = vec![1, 2, 3];
    }
    SkillGroup {
        enabled: attrs.flag("active") || attrs.flag("enabled"),
        sets,
        full_dps: attrs.flag("includeInFullDPS"),
        label: attrs.non_empty("label"),
        slot: attrs.non_empty("slot"),
        source: attrs.non_empty("source"),
        group_count: attrs.parse("groupCount"),
        main_active_skill: attrs.parse("mainActiveSkill").unwrap_or(1),
        ..SkillGroup::default()
    }
}

pub(crate) fn parse_gem(attrs: &Attrs<'_>) -> GemSpec {
    let known = |key| attrs.non_empty(key).filter(|v| v != "nil");
    let gem_id = known("gemId");
    GemSpec {
        skill_id: known("skillId").filter(|_| gem_id.is_none()),
        id: gem_id.unwrap_or_default(),
        name_spec: attrs
            .string("nameSpec")
            .filter(|v| v.starts_with("Spectre:") || v.starts_with("Companion:")),
        level: attrs.parse("level").unwrap_or(1),
        quality: attrs.parse("quality").unwrap_or(0),
        enabled: attrs.flag_or("enabled", true),
        enable_global1: attrs.flag_or("enableGlobal1", true),
        enable_global2: attrs.flag("enableGlobal2"),
        variant_id: known("variantId"),
        count: attrs.parse("count").filter(|&c| c != 1),
        skill_part: attrs.parse("skillPart"),
        skill_part_calcs: attrs.parse("skillPartCalcs"),
        skill_stage_count: attrs.parse("skillStageCount"),
        skill_stage_count_calcs: attrs.parse("skillStageCountCalcs"),
        skill_mine_count: attrs.parse("skillMineCount"),
        skill_mine_count_calcs: attrs.parse("skillMineCountCalcs"),
        skill_minion: known("skillMinion"),
        skill_minion_calcs: known("skillMinionCalcs"),
        skill_minion_item_set: attrs.parse("skillMinionItemSet"),
        skill_minion_item_set_calcs: attrs.parse("skillMinionItemSetCalcs"),
        skill_minion_skill: attrs.parse("skillMinionSkill"),
        skill_minion_skill_calcs: attrs.parse("skillMinionSkillCalcs"),
        corrupted: attrs.flag("corrupted"),
        corrupt_level: attrs.parse("corruptLevel").unwrap_or(0),
        note: attrs.non_empty("note"),
        ..GemSpec::default()
    }
}

/// Whether a gem differs from a freshly generated one in anything but its identity and level.
fn gem_has_user_overrides(gem: &GemSpec) -> bool {
    let generated = GemSpec {
        id: gem.id.clone(),
        skill_id: gem.skill_id.clone(),
        name_spec: gem.name_spec.clone(),
        level: gem.level,
        enable_global2: gem.enable_global2,
        variant_id: gem.variant_id.clone(),
        ..GemSpec::default()
    };
    *gem != generated
}

fn is_unmodified_generated_skill_group(group: &SkillGroup) -> bool {
    if group.source.as_deref().is_none_or(str::is_empty) {
        return false;
    }
    let expected_sets: &[u8] = match group.slot.as_deref() {
        Some("Weapon 1" | "Weapon 2") => &[1],
        Some("Weapon 1 Swap" | "Weapon 2 Swap") => &[2],
        Some("Weapon 1 Set 3" | "Weapon 2 Set 3") => &[3],
        _ => &[1, 2, 3],
    };
    group.gems.len() <= 1
        && !group.gems.iter().any(gem_has_user_overrides)
        && group.label.is_none()
        && group.enabled
        && !group.full_dps
        && group.group_count.is_none_or(|c| c == 1)
        && group.main_active_skill == 1
        && group.sets == expected_sets
}

pub(crate) fn filter_generated_skills_remapping_main(
    raw_skills: Vec<SkillGroup>,
    main_socket_group: u32,
) -> (Vec<SkillGroup>, u32) {
    let target_idx = main_socket_group.saturating_sub(1) as usize;
    let mut kept = Vec::with_capacity(raw_skills.len());
    let mut remapped_main = None;
    for (idx, group) in raw_skills.into_iter().enumerate() {
        let is_main = idx == target_idx;
        if !is_main && is_unmodified_generated_skill_group(&group) {
            continue;
        }
        kept.push(group);
        if is_main {
            remapped_main = Some(kept.len() as u32);
        }
    }
    let main =
        remapped_main.unwrap_or_else(|| main_socket_group.clamp(1, kept.len().max(1) as u32));
    (kept, main)
}
