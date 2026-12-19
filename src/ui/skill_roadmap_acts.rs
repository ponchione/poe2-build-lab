use std::collections::{BTreeMap, BTreeSet};

use crate::buildspec::milestone_display_label;
use crate::guardrails::MilestoneProfile;

use super::skill_roadmap_meta::{
    LiveSkillIndex, ResolvedGroup, ResolvedSupport, SkillRoadmapAct, SkillRoadmapRankEntry,
    SkillRoadmapStep, live_has_support,
};

fn format_skill_meta(g: &ResolvedGroup) -> String {
    let mut parts = Vec::new();
    if g.is_spirit {
        if g.active_tier > 0 {
            parts.push(format!("Spirit T{}", g.active_tier));
        }
        if g.spirit_cost > 0 {
            parts.push(format!("{} Spirit", g.spirit_cost));
        }
    } else if g.active_tier > 0 {
        parts.push(format!("Skill T{}", g.active_tier));
    }
    if !g.sets.is_empty() && g.sets != [1, 2, 3] {
        let joined = g
            .sets
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join("+");
        parts.push(format!("WS {joined}"));
    }
    parts.join(" · ")
}

fn format_support_chain(supports: &[ResolvedSupport]) -> String {
    supports
        .iter()
        .enumerate()
        .map(|(i, s)| {
            if s.tier > 1 {
                format!("{}. {} (T{})", i + 1, s.name, s.tier)
            } else {
                format!("{}. {}", i + 1, s.name)
            }
        })
        .collect::<Vec<_>>()
        .join(" → ")
}

fn build_cut_step(
    ms_name: &str,
    g: &ResolvedGroup,
    live_index: Option<&LiveSkillIndex>,
) -> SkillRoadmapStep {
    let kind = if g.is_spirit { "Spirit" } else { "Skill" };
    let detail = if !g.supports.is_empty() {
        format!("Link: {}", format_support_chain(&g.supports))
    } else if g.is_spirit {
        format!("Target L{} · Persistent reservation", g.active_level)
    } else {
        format!("Target L{}", g.active_level)
    };
    let live_done = live_index.is_some_and(|li| {
        li.active_levels.contains_key(&g.active_key)
            && g.supports
                .iter()
                .all(|s| live_has_support(li, &g.active_key, s))
    });
    SkillRoadmapStep {
        id: format!("{ms_name}:cut:{}", g.active_key),
        kind: kind.to_string(),
        attr: g.active_attr.clone(),
        main: g.active_name.clone(),
        meta: format_skill_meta(g),
        detail,
        live_done,
        group_index: g.group_index,
    }
}

pub(crate) fn build_roadmap_acts(
    stage_groups: &[(String, &MilestoneProfile, Vec<ResolvedGroup>)],
    current_ms: &str,
    rank_order: &[SkillRoadmapRankEntry],
    live_index: Option<&LiveSkillIndex>,
) -> Vec<SkillRoadmapAct> {
    let mut acts = Vec::new();
    let mut prev_by_key: BTreeMap<String, ResolvedGroup> = BTreeMap::new();
    let mut prev_level: u8 = 0;

    for (idx, (ms_name, ms_prof, groups)) in stage_groups.iter().enumerate() {
        let is_current = ms_name == current_ms;
        let lo_level = prev_level.saturating_add(1).min(ms_prof.level);
        prev_level = ms_prof.level;
        let mut steps = Vec::new();
        let cur_keys: BTreeSet<&str> = groups.iter().map(|g| g.active_key.as_str()).collect();

        if idx == 0 {
            for g in groups {
                steps.push(build_cut_step(ms_name, g, live_index));
            }
        } else {
            let removed: Vec<&ResolvedGroup> = prev_by_key
                .values()
                .filter(|pg| !cur_keys.contains(pg.active_key.as_str()))
                .collect();
            let mut matched_removed = BTreeSet::new();
            for g in groups {
                if let Some(prev) = prev_by_key.get(&g.active_key) {
                    emit_group_diff_steps(ms_name, prev, g, live_index, &mut steps);
                } else if let Some(old) = removed.iter().find(|r| {
                    !matched_removed.contains(&r.active_key)
                        && r.is_spirit == g.is_spirit
                        && ((!r.role.is_empty() && r.role.eq_ignore_ascii_case(&g.role))
                            || r.sets == g.sets)
                }) {
                    matched_removed.insert(old.active_key.clone());
                    let detail = if g.supports.is_empty() {
                        format!("Replaces {} · Target L{}", old.active_name, g.active_level)
                    } else {
                        format!("Link: {}", format_support_chain(&g.supports))
                    };
                    let live_done =
                        live_index.is_some_and(|li| li.active_levels.contains_key(&g.active_key));
                    steps.push(SkillRoadmapStep {
                        id: format!("{ms_name}:swap:{}:{}", old.active_key, g.active_key),
                        kind: "Swap".to_string(),
                        attr: g.active_attr.clone(),
                        main: format!("{} → {}", old.active_name, g.active_name),
                        meta: format_skill_meta(g),
                        detail,
                        live_done,
                        group_index: g.group_index,
                    });
                } else {
                    steps.push(build_cut_step(ms_name, g, live_index));
                }
            }
        }

        if steps.is_empty() && is_current && !groups.is_empty() {
            let top: Vec<&str> = rank_order
                .iter()
                .filter(|r| !r.park)
                .take(2)
                .map(|r| r.name.as_str())
                .collect();
            let focus = if top.is_empty() {
                "active gems".to_string()
            } else {
                top.join(" & ")
            };
            let live_done = live_index.is_some_and(|li| {
                rank_order
                    .first()
                    .and_then(|r| li.active_levels.get(&r.gem_id))
                    .is_some_and(|&lv| lv >= ms_prof.max_gem_level)
            });
            steps.push(SkillRoadmapStep {
                id: format!("{ms_name}:rank"),
                kind: "Rank".to_string(),
                attr: rank_order
                    .first()
                    .map(|r| r.attr.clone())
                    .unwrap_or_else(|| "neutral".to_string()),
                main: format!("Level {focus} up to L{}", ms_prof.max_gem_level),
                meta: format!("Gem cap L{}", ms_prof.max_gem_level),
                detail: format!(
                    "Hold current {}-link setup while ranking gems",
                    ms_prof.max_support_gems
                ),
                live_done,
                group_index: rank_order.first().and_then(|r| r.group_index),
            });
        }

        if !steps.is_empty() {
            acts.push(SkillRoadmapAct {
                milestone: ms_name.clone(),
                label: milestone_display_label(ms_name).to_string(),
                sub: format!(
                    "Lv {lo_level}–{} · Gems ≤ L{} · {}-Link",
                    ms_prof.level, ms_prof.max_gem_level, ms_prof.max_support_gems
                ),
                level: ms_prof.level,
                max_gem_level: ms_prof.max_gem_level,
                max_support_gems: ms_prof.max_support_gems,
                is_current,
                steps,
            });
        }

        prev_by_key.clear();
        for g in groups {
            prev_by_key.insert(g.active_key.clone(), g.clone());
        }
    }
    acts
}

fn emit_group_diff_steps(
    ms_name: &str,
    prev: &ResolvedGroup,
    cur: &ResolvedGroup,
    live_index: Option<&LiveSkillIndex>,
    steps: &mut Vec<SkillRoadmapStep>,
) {
    let prev_keys: BTreeSet<&str> = prev.supports.iter().map(|s| s.key.as_str()).collect();
    let cur_keys: BTreeSet<&str> = cur.supports.iter().map(|s| s.key.as_str()).collect();
    let removed: Vec<(usize, &ResolvedSupport)> = prev
        .supports
        .iter()
        .enumerate()
        .filter(|(_, s)| !cur_keys.contains(s.key.as_str()))
        .collect();
    let mut used_removed = BTreeSet::new();

    for (slot_idx, sup) in cur.supports.iter().enumerate() {
        if prev_keys.contains(sup.key.as_str()) {
            continue;
        }
        let slot_num = slot_idx + 1;
        let swap_match = removed
            .iter()
            .find(|(ri, rs)| {
                !used_removed.contains(ri)
                    && sup.gem_family.is_some()
                    && rs.gem_family.as_deref().map(str::to_ascii_lowercase)
                        == sup.gem_family.as_deref().map(str::to_ascii_lowercase)
            })
            .or_else(|| {
                removed
                    .iter()
                    .find(|(ri, _)| !used_removed.contains(ri) && *ri == slot_idx)
            })
            .or_else(|| removed.iter().find(|(ri, _)| !used_removed.contains(ri)));

        if let Some((ri, old_sup)) = swap_match {
            used_removed.insert(*ri);
            let meta = if sup.tier > 0 {
                format!("Support T{}", sup.tier)
            } else {
                "Support Swap".to_string()
            };
            let live_done = live_index.is_some_and(|li| live_has_support(li, &cur.active_key, sup));
            steps.push(SkillRoadmapStep {
                id: format!(
                    "{ms_name}:sup-swap:{}:{}:{}",
                    cur.active_key, old_sup.key, sup.key
                ),
                kind: "Swap".to_string(),
                attr: sup.attr.clone(),
                main: format!("{} → {}", old_sup.name, sup.name),
                meta,
                detail: format!("On {} (socket #{slot_num})", cur.active_name),
                live_done,
                group_index: cur.group_index,
            });
            continue;
        }

        let (kind, orb) = match slot_num {
            3 => ("3-Link", Some("Lesser Jeweller")),
            4 => ("4-Link", Some("Greater Jeweller")),
            5 => ("5-Link", Some("Perfect Jeweller")),
            _ => ("Support", None),
        };
        let mut meta_parts = Vec::new();
        if let Some(o) = orb {
            meta_parts.push(o.to_string());
        }
        if sup.tier > 0 {
            meta_parts.push(format!("T{}", sup.tier));
        }
        let live_done = live_index.is_some_and(|li| live_has_support(li, &cur.active_key, sup));
        steps.push(SkillRoadmapStep {
            id: format!("{ms_name}:sup-add:{}:{}", cur.active_key, sup.key),
            kind: kind.to_string(),
            attr: sup.attr.clone(),
            main: format!("{} + {}", cur.active_name, sup.name),
            meta: meta_parts.join(" · "),
            detail: format!("Socket #{slot_num} on {}", cur.active_name),
            live_done,
            group_index: cur.group_index,
        });
    }
}
