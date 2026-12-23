use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::buildspec::milestone_display_label;
use crate::guardrails::MilestoneProfile;

use super::skill_roadmap_meta::{
    LiveSkillIndex, ResolvedGroup, ResolvedSupport, SkillRoadmapAct, SkillRoadmapRankEntry,
    SkillRoadmapStep, live_support,
};

/// Which act replaces a skill or a support, and with what.
#[derive(Default)]
pub(crate) struct SwapGraph {
    pub(crate) active_replaced_by: HashMap<String, (usize, String)>,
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

pub(crate) fn is_active_satisfied(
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

/// The live gem that fills `sup`'s socket, counting the gems later acts swap into it.
pub(crate) fn satisfying_support<'a>(
    live: &'a LiveSkillIndex,
    swaps: &SwapGraph,
    active_key: &str,
    sup: &ResolvedSupport,
    stage: usize,
) -> Option<&'a ResolvedSupport> {
    live_support(live, active_key, sup).or_else(|| {
        swaps
            .support_replaced_by
            .get(&(active_key.to_string(), sup.key.clone()))?
            .iter()
            .filter(|(at, _)| *at > stage)
            .find_map(|(at, next)| satisfying_support(live, swaps, active_key, next, *at))
    })
}

/// Supports in `cur` that `prev` lacks, each with the slot and gem it takes over: its own family
/// first, then the same slot, then any gem left over.
pub(crate) fn diff_supports<'a>(
    prev: &[&'a ResolvedSupport],
    cur: &[&'a ResolvedSupport],
) -> Vec<(&'a ResolvedSupport, Option<(usize, &'a ResolvedSupport)>)> {
    let mut removed: Vec<(usize, &ResolvedSupport)> = prev
        .iter()
        .enumerate()
        .filter(|(_, p)| !cur.iter().any(|c| c.key == p.key))
        .map(|(slot, p)| (slot, *p))
        .collect();
    let added: Vec<(usize, &ResolvedSupport)> = cur
        .iter()
        .enumerate()
        .filter(|(_, c)| !prev.iter().any(|p| p.key == c.key))
        .map(|(slot, c)| (slot, *c))
        .collect();
    let mut takes_over: Vec<Option<(usize, &ResolvedSupport)>> = added
        .iter()
        .map(|(_, sup)| {
            let family = sup.gem_family.as_deref()?;
            let hit = removed.iter().position(|(_, old)| {
                old.gem_family
                    .as_deref()
                    .is_some_and(|f| f.eq_ignore_ascii_case(family))
            })?;
            Some(removed.remove(hit))
        })
        .collect();
    for ((slot, _), old) in added.iter().zip(takes_over.iter_mut()) {
        if old.is_none() && !removed.is_empty() {
            let hit = removed.iter().position(|(s, _)| s == slot).unwrap_or(0);
            *old = Some(removed.remove(hit));
        }
    }
    added
        .into_iter()
        .map(|(_, sup)| sup)
        .zip(takes_over)
        .collect()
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
                    .all(|s| satisfying_support(live, swaps, active_key, s, stage).is_some())
            } else {
                is_active_satisfied(live, swaps, active_key, stage)
            }
        }
        LiveCheck::Support {
            active_key,
            support,
        } => {
            if live.active_levels.contains_key(active_key) {
                satisfying_support(live, swaps, active_key, support, stage).is_some()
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
) -> (Vec<SkillRoadmapAct>, SwapGraph) {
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

    (acts, swaps)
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
    let prev_sups: Vec<&ResolvedSupport> = prev.supports.iter().collect();
    let cur_sups: Vec<&ResolvedSupport> = cur.supports.iter().collect();
    let kept_count = prev_sups
        .iter()
        .filter(|p| cur_sups.iter().any(|c| c.key == p.key))
        .count();
    let changes = diff_supports(&prev_sups, &cur_sups);
    let swap_count = changes.iter().filter(|(_, old)| old.is_some()).count();
    let mut next_link = kept_count + swap_count;

    for (sup, old) in changes {
        if let Some((ri, old_sup)) = old {
            let slot_num = ri + 1;
            swaps
                .support_replaced_by
                .entry((cur.active_key.clone(), old_sup.key.clone()))
                .or_default()
                .push((stage, sup.clone()));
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
                support: sup.clone(),
            });
            continue;
        }

        next_link += 1;
        let source = cur.socket_source(next_link);
        let kind = match source {
            Some(_) => format!("{next_link}-Link"),
            None => "Support".to_string(),
        };
        let mut meta_parts: Vec<String> = source.map(str::to_string).into_iter().collect();
        if sup.tier > 0 {
            meta_parts.push(format!("T{}", sup.tier));
        }
        steps.push(SkillRoadmapStep {
            id: format!("{ms_name}:sup-add:{}:{}", cur.active_key, sup.key),
            kind,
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
