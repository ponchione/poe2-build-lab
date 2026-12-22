use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::buildspec::milestone_display_label;
use crate::guardrails::MilestoneProfile;

use super::skill_roadmap_meta::{
    LiveSkillIndex, ResolvedGroup, ResolvedSupport, SkillRoadmapAct, SkillRoadmapRankEntry,
    SkillRoadmapStep, live_has_support,
};

#[derive(Default)]
struct SwapGraph {
    active_replaced_by: HashMap<String, (usize, String)>,
    support_replaced_by: HashMap<(String, String), Vec<(usize, ResolvedSupport)>>,
}

enum LiveCheck {
    Cut {
        active_key: String,
        supports: Vec<ResolvedSupport>,
    },
    Support {
        active_key: String,
        support: ResolvedSupport,
    },
    Rank {
        top_gem_id: Option<String>,
        max_gem_level: u32,
    },
}

fn is_active_satisfied(
    live: &LiveSkillIndex,
    swaps: &SwapGraph,
    active_key: &str,
    stage: usize,
) -> bool {
    live.active_levels.contains_key(active_key)
        || swaps
            .active_replaced_by
            .get(active_key)
            .is_some_and(|(at, next)| *at > stage && is_active_satisfied(live, swaps, next, *at))
}

fn is_support_satisfied(
    live: &LiveSkillIndex,
    swaps: &SwapGraph,
    active_key: &str,
    sup: &ResolvedSupport,
    stage: usize,
) -> bool {
    live_has_support(live, active_key, sup)
        || swaps
            .support_replaced_by
            .get(&(active_key.to_string(), sup.key.clone()))
            .is_some_and(|nexts| {
                nexts.iter().any(|(at, next)| {
                    *at > stage && is_support_satisfied(live, swaps, active_key, next, *at)
                })
            })
}

fn eval_live_check(
    live: &LiveSkillIndex,
    swaps: &SwapGraph,
    check: &LiveCheck,
    stage: usize,
) -> bool {
    match check {
        LiveCheck::Cut {
            active_key,
            supports,
        } => {
            if live.active_levels.contains_key(active_key) {
                supports
                    .iter()
                    .all(|s| is_support_satisfied(live, swaps, active_key, s, stage))
            } else {
                is_active_satisfied(live, swaps, active_key, stage)
            }
        }
        LiveCheck::Support {
            active_key,
            support,
        } => {
            if live.active_levels.contains_key(active_key) {
                is_support_satisfied(live, swaps, active_key, support, stage)
            } else {
                is_active_satisfied(live, swaps, active_key, stage)
            }
        }
        LiveCheck::Rank {
            top_gem_id,
            max_gem_level,
        } => top_gem_id
            .as_deref()
            .and_then(|id| live.active_levels.get(id))
            .is_some_and(|&lv| lv >= *max_gem_level),
    }
}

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

fn build_cut_step(ms_name: &str, g: &ResolvedGroup) -> (SkillRoadmapStep, LiveCheck) {
    let kind = if g.is_spirit { "Spirit" } else { "Skill" };
    let detail = if !g.supports.is_empty() {
        format!("Link: {}", format_support_chain(&g.supports))
    } else if g.is_spirit {
        format!("Target L{} · Persistent reservation", g.active_level)
    } else {
        format!("Target L{}", g.active_level)
    };
    let step = SkillRoadmapStep {
        id: format!("{ms_name}:cut:{}", g.active_key),
        kind: kind.to_string(),
        attr: g.active_attr.clone(),
        main: g.active_name.clone(),
        meta: format_skill_meta(g),
        detail,
        live_done: false,
        group_index: g.group_index,
        gem_id: Some(g.active_key.clone()),
        supports: g.supports.iter().map(|s| s.name.clone()).collect(),
    };
    let check = LiveCheck::Cut {
        active_key: g.active_key.clone(),
        supports: g.supports.clone(),
    };
    (step, check)
}

pub(crate) fn build_roadmap_acts(
    stage_groups: &[(String, &MilestoneProfile, Vec<ResolvedGroup>)],
    current_ms: &str,
    rank_order: &[SkillRoadmapRankEntry],
    live_index: Option<&LiveSkillIndex>,
) -> Vec<SkillRoadmapAct> {
    let mut acts = Vec::new();
    let mut checks_by_act: Vec<(usize, Vec<LiveCheck>)> = Vec::new();
    let mut swaps = SwapGraph::default();
    let mut prev_by_key: BTreeMap<String, ResolvedGroup> = BTreeMap::new();
    let mut prev_level: u8 = 0;

    for (idx, (ms_name, ms_prof, groups)) in stage_groups.iter().enumerate() {
        let is_current = ms_name == current_ms;
        let lo_level = prev_level.saturating_add(1).min(ms_prof.level);
        prev_level = ms_prof.level;
        let mut steps = Vec::new();
        let mut checks = Vec::new();
        let cur_keys: BTreeSet<&str> = groups.iter().map(|g| g.active_key.as_str()).collect();

        if idx == 0 {
            for g in groups {
                let (step, check) = build_cut_step(ms_name, g);
                steps.push(step);
                checks.push(check);
            }
        } else {
            let removed: Vec<&ResolvedGroup> = prev_by_key
                .values()
                .filter(|pg| !cur_keys.contains(pg.active_key.as_str()))
                .collect();
            let mut matched_removed = BTreeSet::new();
            for g in groups {
                if let Some(prev) = prev_by_key.get(&g.active_key) {
                    emit_group_diff_steps(
                        ms_name,
                        idx,
                        prev,
                        g,
                        &mut swaps,
                        &mut steps,
                        &mut checks,
                    );
                } else if let Some(old) = removed.iter().find(|r| {
                    !matched_removed.contains(&r.active_key)
                        && r.is_spirit == g.is_spirit
                        && ((!r.role.is_empty() && r.role.eq_ignore_ascii_case(&g.role))
                            || r.sets == g.sets)
                }) {
                    matched_removed.insert(old.active_key.clone());
                    swaps
                        .active_replaced_by
                        .insert(old.active_key.clone(), (idx, g.active_key.clone()));
                    let detail = if g.supports.is_empty() {
                        format!("Replaces {} · Target L{}", old.active_name, g.active_level)
                    } else {
                        format!("Link: {}", format_support_chain(&g.supports))
                    };
                    steps.push(SkillRoadmapStep {
                        id: format!("{ms_name}:swap:{}:{}", old.active_key, g.active_key),
                        kind: "Swap".to_string(),
                        attr: g.active_attr.clone(),
                        main: format!("{} → {}", old.active_name, g.active_name),
                        meta: format_skill_meta(g),
                        detail,
                        live_done: false,
                        group_index: g.group_index,
                        gem_id: Some(g.active_key.clone()),
                        supports: g.supports.iter().map(|s| s.name.clone()).collect(),
                    });
                    checks.push(LiveCheck::Cut {
                        active_key: g.active_key.clone(),
                        supports: g.supports.clone(),
                    });
                } else {
                    let (step, check) = build_cut_step(ms_name, g);
                    steps.push(step);
                    checks.push(check);
                }
            }
        }

        if steps.is_empty() && is_current && (!groups.is_empty() || !rank_order.is_empty()) {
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
                live_done: false,
                group_index: rank_order.first().and_then(|r| r.group_index),
                gem_id: rank_order.first().map(|r| r.gem_id.clone()),
                supports: Vec::new(),
            });
            checks.push(LiveCheck::Rank {
                top_gem_id: rank_order.first().map(|r| r.gem_id.clone()),
                max_gem_level: ms_prof.max_gem_level,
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
            checks_by_act.push((idx, checks));
        }

        prev_by_key.clear();
        for g in groups {
            prev_by_key.insert(g.active_key.clone(), g.clone());
        }
    }

    if let Some(live) = live_index {
        for (act, (stage, act_checks)) in acts.iter_mut().zip(checks_by_act.iter()) {
            for (step, check) in act.steps.iter_mut().zip(act_checks.iter()) {
                step.live_done = eval_live_check(live, &swaps, check, *stage);
            }
        }
    }

    acts
}

fn emit_group_diff_steps(
    ms_name: &str,
    stage: usize,
    prev: &ResolvedGroup,
    cur: &ResolvedGroup,
    swaps: &mut SwapGraph,
    steps: &mut Vec<SkillRoadmapStep>,
    checks: &mut Vec<LiveCheck>,
) {
    let prev_keys: BTreeSet<&str> = prev.supports.iter().map(|s| s.key.as_str()).collect();
    let cur_keys: BTreeSet<&str> = cur.supports.iter().map(|s| s.key.as_str()).collect();
    let removed: Vec<(usize, &ResolvedSupport)> = prev
        .supports
        .iter()
        .enumerate()
        .filter(|(_, s)| !cur_keys.contains(s.key.as_str()))
        .collect();
    let new_sups: Vec<(usize, &ResolvedSupport)> = cur
        .supports
        .iter()
        .enumerate()
        .filter(|(_, s)| !prev_keys.contains(s.key.as_str()))
        .collect();

    let mut used_removed = BTreeSet::new();
    let mut matched_swap: Vec<Option<(usize, &ResolvedSupport)>> = vec![None; new_sups.len()];

    for (ni, (_, sup)) in new_sups.iter().enumerate() {
        let Some(sfam) = sup.gem_family.as_deref() else {
            continue;
        };
        if let Some((ri, old_sup)) = removed.iter().find(|(ri, rs)| {
            !used_removed.contains(ri)
                && rs
                    .gem_family
                    .as_deref()
                    .is_some_and(|rf| rf.eq_ignore_ascii_case(sfam))
        }) {
            used_removed.insert(*ri);
            matched_swap[ni] = Some((*ri, *old_sup));
        }
    }

    for (ni, (slot_idx, _)) in new_sups.iter().enumerate() {
        if matched_swap[ni].is_some() {
            continue;
        }
        let found = removed
            .iter()
            .find(|(ri, _)| !used_removed.contains(ri) && ri == slot_idx)
            .or_else(|| removed.iter().find(|(ri, _)| !used_removed.contains(ri)));
        if let Some((ri, old_sup)) = found {
            used_removed.insert(*ri);
            matched_swap[ni] = Some((*ri, *old_sup));
        }
    }

    let kept_count = prev.supports.len().saturating_sub(removed.len());
    let swap_count = matched_swap.iter().filter(|m| m.is_some()).count();
    let mut next_link = kept_count + swap_count;

    for (ni, (_, sup)) in new_sups.iter().enumerate() {
        if let Some((ri, old_sup)) = matched_swap[ni] {
            let slot_num = ri + 1;
            swaps
                .support_replaced_by
                .entry((cur.active_key.clone(), old_sup.key.clone()))
                .or_default()
                .push((stage, (*sup).clone()));
            let meta = if sup.tier > 0 {
                format!("Support T{}", sup.tier)
            } else {
                "Support Swap".to_string()
            };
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
                live_done: false,
                group_index: cur.group_index,
                gem_id: Some(sup.key.clone()),
                supports: vec![old_sup.name.clone(), sup.name.clone()],
            });
            checks.push(LiveCheck::Support {
                active_key: cur.active_key.clone(),
                support: (*sup).clone(),
            });
            continue;
        }

        next_link += 1;
        let (kind, orb) = match next_link {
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
        steps.push(SkillRoadmapStep {
            id: format!("{ms_name}:sup-add:{}:{}", cur.active_key, sup.key),
            kind: kind.to_string(),
            attr: sup.attr.clone(),
            main: format!("{} + {}", cur.active_name, sup.name),
            meta: meta_parts.join(" · "),
            detail: format!("Socket #{next_link} on {}", cur.active_name),
            live_done: false,
            group_index: cur.group_index,
            gem_id: Some(sup.key.clone()),
            supports: vec![sup.name.clone()],
        });
        checks.push(LiveCheck::Support {
            active_key: cur.active_key.clone(),
            support: (*sup).clone(),
        });
    }
}
