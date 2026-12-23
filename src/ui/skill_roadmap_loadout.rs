use serde::Serialize;

use crate::buildspec::milestone_display_label;
use crate::guardrails::MilestoneProfile;

use super::skill_roadmap_acts::{
    SwapGraph, diff_supports, is_active_satisfied, satisfying_support,
};
use super::skill_roadmap_meta::{
    LiveSkillIndex, ResolvedGroup, ResolvedSupport, SkillRoadmapRankEntry,
};

#[derive(Debug, Clone, Serialize)]
pub struct SkillRoadmapGemRef {
    pub gem_id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillRoadmapLoadoutSupport {
    pub step_id: String,
    pub gem_id: String,
    pub name: String,
    pub attr: String,
    pub live_done: bool,
    /// The live gem in this socket, which can be a higher tier or a later act's swap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filled_by: Option<SkillRoadmapGemRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaces: Option<SkillRoadmapGemRef>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillRoadmapNextChange {
    pub label: String,
    pub text: String,
    pub ends: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillRoadmapLoadoutSkill {
    pub step_id: String,
    pub gem_id: String,
    pub name: String,
    pub attr: String,
    pub role: String,
    pub is_spirit: bool,
    pub spirit_cost: u32,
    pub target_level: u32,
    pub levels_with_you: bool,
    pub sets: Vec<u8>,
    pub live_done: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaces: Option<SkillRoadmapGemRef>,
    pub supports: Vec<SkillRoadmapLoadoutSupport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_change: Option<SkillRoadmapNextChange>,
}

/// Every skill an act runs with its supports, in the order to level them.
#[derive(Debug, Clone, Serialize)]
pub struct SkillRoadmapLoadout {
    pub milestone: String,
    pub label: String,
    pub min_level: u8,
    pub level: u8,
    pub max_gem_level: u32,
    pub max_support_gems: u32,
    pub skills: Vec<SkillRoadmapLoadoutSkill>,
}

type StageGroups<'a> = (String, &'a MilestoneProfile, Vec<ResolvedGroup>);

fn support_ref(sup: &ResolvedSupport) -> SkillRoadmapGemRef {
    SkillRoadmapGemRef {
        gem_id: sup.key.clone(),
        name: sup.name.clone(),
    }
}

pub(crate) fn build_loadouts(
    stage_groups: &[StageGroups<'_>],
    rank_order: &[SkillRoadmapRankEntry],
    swaps: &SwapGraph,
    live: Option<&LiveSkillIndex>,
) -> Vec<SkillRoadmapLoadout> {
    let mut prev_level = 0u8;
    stage_groups
        .iter()
        .enumerate()
        .map(|(stage, (milestone, profile, groups))| {
            let min_level = prev_level.saturating_add(1).min(profile.level);
            prev_level = profile.level;
            let mut ranked: Vec<&ResolvedGroup> = groups.iter().collect();
            ranked.sort_by_key(|g| rank_order.iter().position(|r| r.gem_id == g.active_key));
            SkillRoadmapLoadout {
                milestone: milestone.clone(),
                label: milestone_display_label(milestone).to_string(),
                min_level,
                level: profile.level,
                max_gem_level: profile.max_gem_level,
                max_support_gems: profile.max_support_gems,
                skills: ranked
                    .into_iter()
                    .map(|group| build_loadout_skill(stage_groups, stage, group, swaps, live))
                    .collect(),
            }
        })
        .collect()
}

fn build_loadout_skill(
    stage_groups: &[StageGroups<'_>],
    stage: usize,
    group: &ResolvedGroup,
    swaps: &SwapGraph,
    live: Option<&LiveSkillIndex>,
) -> SkillRoadmapLoadoutSkill {
    let (milestone, profile, _) = &stage_groups[stage];
    let key = &group.active_key;
    let target_level = group.active_level.min(profile.max_gem_level);
    let live_level = live.and_then(|l| l.active_levels.get(key)).copied();
    let superseded =
        live_level.is_none() && live.is_some_and(|l| is_active_satisfied(l, swaps, key, stage));
    let replaces = live
        .filter(|_| live_level.is_none())
        .and_then(|l| replaced_live_skill(stage_groups, stage, key, swaps, l));
    let step_id = match &replaces {
        Some(old) => format!("{milestone}:swap:{}:{key}", old.gem_id),
        None => format!("{milestone}:cut:{key}"),
    };
    SkillRoadmapLoadoutSkill {
        step_id,
        gem_id: key.clone(),
        name: group.active_name.clone(),
        attr: group.active_attr.clone(),
        role: group.role.clone(),
        is_spirit: group.is_spirit,
        spirit_cost: group.spirit_cost,
        target_level,
        levels_with_you: group.is_default_attack(),
        sets: group.sets.clone(),
        live_done: superseded
            || live_level.is_some_and(|lv| group.is_default_attack() || lv >= target_level),
        replaces,
        supports: build_loadout_supports(milestone, stage, group, superseded, swaps, live),
        next_change: next_change(stage_groups, stage, group, swaps),
    }
}

/// The live skill `key` took over from in this act or an earlier one.
fn replaced_live_skill(
    stage_groups: &[StageGroups<'_>],
    stage: usize,
    key: &str,
    swaps: &SwapGraph,
    live: &LiveSkillIndex,
) -> Option<SkillRoadmapGemRef> {
    let planned = &stage_groups[stage].2;
    stage_groups[..stage]
        .iter()
        .rev()
        .flat_map(|(_, _, groups)| groups)
        .find(|old| {
            live.active_levels.contains_key(&old.active_key)
                && !planned.iter().any(|g| g.active_key == old.active_key)
                && swaps
                    .active_replaced_by
                    .get(&old.active_key)
                    .is_some_and(|(at, new)| *at <= stage && new == key)
        })
        .map(|old| SkillRoadmapGemRef {
            gem_id: old.active_key.clone(),
            name: old.active_name.clone(),
        })
}

fn build_loadout_supports(
    milestone: &str,
    stage: usize,
    group: &ResolvedGroup,
    superseded: bool,
    swaps: &SwapGraph,
    live: Option<&LiveSkillIndex>,
) -> Vec<SkillRoadmapLoadoutSupport> {
    let key = &group.active_key;
    let filled: Vec<Option<&ResolvedSupport>> = group
        .supports
        .iter()
        .map(|sup| live.and_then(|l| satisfying_support(l, swaps, key, sup, stage)))
        .collect();
    let spare: Vec<&ResolvedSupport> = live
        .and_then(|l| l.active_supports.get(key))
        .into_iter()
        .flatten()
        .filter(|s| !filled.iter().flatten().any(|f| f.key == s.key))
        .collect();
    let missing: Vec<&ResolvedSupport> = group
        .supports
        .iter()
        .zip(&filled)
        .filter_map(|(sup, hit)| hit.is_none().then_some(sup))
        .collect();
    let changes = diff_supports(&spare, &missing);
    group
        .supports
        .iter()
        .zip(&filled)
        .map(|(sup, hit)| {
            let replaces = changes
                .iter()
                .find(|(new, _)| new.key == sup.key)
                .and_then(|(_, old)| old.map(|(_, gem)| support_ref(gem)));
            let step_id = match &replaces {
                Some(old) => format!("{milestone}:sup-swap:{key}:{}:{}", old.gem_id, sup.key),
                None => format!("{milestone}:sup-add:{key}:{}", sup.key),
            };
            SkillRoadmapLoadoutSupport {
                step_id,
                gem_id: sup.key.clone(),
                name: sup.name.clone(),
                attr: sup.attr.clone(),
                live_done: superseded || hit.is_some(),
                filled_by: hit.map(support_ref),
                replaces,
            }
        })
        .collect()
}

/// The next act that changes this skill's supports, swaps the skill out, or drops it.
fn next_change(
    stage_groups: &[StageGroups<'_>],
    stage: usize,
    group: &ResolvedGroup,
    swaps: &SwapGraph,
) -> Option<SkillRoadmapNextChange> {
    let cur: Vec<&ResolvedSupport> = group.supports.iter().collect();
    stage_groups
        .iter()
        .enumerate()
        .skip(stage + 1)
        .find_map(|(at, (milestone, _, groups))| {
            let change = |text: String, ends: bool| SkillRoadmapNextChange {
                label: milestone_display_label(milestone).to_string(),
                text,
                ends,
            };
            let Some(later) = groups.iter().find(|g| g.active_key == group.active_key) else {
                let new = swaps
                    .active_replaced_by
                    .get(&group.active_key)
                    .filter(|(swap_at, _)| *swap_at == at)
                    .and_then(|(_, key)| groups.iter().find(|g| &g.active_key == key));
                let text = new.map_or_else(
                    || "take it out".to_string(),
                    |g| format!("swap to {}", g.active_name),
                );
                return Some(change(text, true));
            };
            let next: Vec<&ResolvedSupport> = later.supports.iter().collect();
            let parts: Vec<String> = diff_supports(&cur, &next)
                .into_iter()
                .map(|(new, old)| match old {
                    Some((_, gem)) => format!("{} → {}", gem.name, new.name),
                    None => format!("add {}", new.name),
                })
                .collect();
            (!parts.is_empty()).then(|| change(parts.join(", "), false))
        })
}
