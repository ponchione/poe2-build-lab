use std::collections::{BTreeMap, HashMap};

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

/// What the live character needs for a step to count as done.
enum LiveCheck {
    Skill {
        active_key: String,
        supports: Vec<ResolvedSupport>,
    },
    Rank {
        top_gem_id: Option<String>,
        max_gem_level: u32,
    },
}

impl LiveCheck {
    fn skill(group: &ResolvedGroup, supports: &[ResolvedSupport]) -> Self {
        Self::Skill {
            active_key: group.active_key.clone(),
            supports: supports.to_vec(),
        }
    }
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
        LiveCheck::Skill {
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
        LiveCheck::Rank {
            top_gem_id,
            max_gem_level,
        } => top_gem_id
            .as_deref()
            .and_then(|id| live.active_levels.get(id))
            .is_some_and(|&lv| lv >= *max_gem_level),
    }
}

/// The step that cuts `g`'s gem, or swaps it in for `old`.
fn build_skill_step(
    g: &ResolvedGroup,
    old: Option<&ResolvedGroup>,
) -> (SkillRoadmapStep, LiveCheck) {
    let (kind, main) = match old {
        Some(old) => ("Swap", format!("{} → {}", old.active_name, g.active_name)),
        None => (
            if g.is_spirit { "Spirit" } else { "Skill" },
            g.active_name.clone(),
        ),
    };
    let step = SkillRoadmapStep {
        kind: kind.to_string(),
        main,
        live_done: false,
        gem_id: Some(g.active_key.clone()),
        supports: g.supports.iter().map(|s| s.name.clone()).collect(),
    };
    (step, LiveCheck::skill(g, &g.supports))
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
    let mut prev_by_key: BTreeMap<&str, &ResolvedGroup> = BTreeMap::new();

    for (idx, (ms_name, ms_prof, groups)) in stage_groups.iter().enumerate() {
        let is_current = ms_name == current_ms;
        let mut steps = Vec::new();
        let by_key: BTreeMap<&str, &ResolvedGroup> =
            groups.iter().map(|g| (g.active_key.as_str(), g)).collect();
        let mut removed: Vec<&ResolvedGroup> = prev_by_key
            .values()
            .filter(|old| !by_key.contains_key(old.active_key.as_str()))
            .copied()
            .collect();
        for g in groups {
            if let Some(prev) = prev_by_key.get(g.active_key.as_str()) {
                emit_group_diff_steps(idx, prev, g, &mut swaps, &mut steps);
                continue;
            }
            let old = removed
                .iter()
                .position(|r| {
                    r.is_spirit == g.is_spirit
                        && ((!r.role.is_empty() && r.role.eq_ignore_ascii_case(&g.role))
                            || r.sets == g.sets)
                })
                .map(|pos| removed.remove(pos));
            if let Some(old) = old {
                swaps
                    .active_replaced_by
                    .insert(old.active_key.clone(), (idx, g.active_key.clone()));
            }
            steps.push(build_skill_step(g, old));
        }
        prev_by_key = by_key;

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
            let step = SkillRoadmapStep {
                kind: "Rank".to_string(),
                main: format!("Level {focus} up to L{}", ms_prof.max_gem_level),
                live_done: false,
                gem_id: rank_order.first().map(|r| r.gem_id.clone()),
                supports: Vec::new(),
            };
            let check = LiveCheck::Rank {
                top_gem_id: step.gem_id.clone(),
                max_gem_level: ms_prof.max_gem_level,
            };
            steps.push((step, check));
        }

        if !steps.is_empty() {
            let (steps, checks) = steps.into_iter().unzip();
            acts.push(SkillRoadmapAct {
                milestone: ms_name.clone(),
                is_current,
                steps,
            });
            checks_by_act.push((idx, checks));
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
    stage: usize,
    prev: &ResolvedGroup,
    cur: &ResolvedGroup,
    swaps: &mut SwapGraph,
    steps: &mut Vec<(SkillRoadmapStep, LiveCheck)>,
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
        let (kind, main) = if let Some((_, old)) = old {
            swaps
                .support_replaced_by
                .entry((cur.active_key.clone(), old.key.clone()))
                .or_default()
                .push((stage, sup.clone()));
            ("Swap".to_string(), format!("{} → {}", old.name, sup.name))
        } else {
            next_link += 1;
            let kind = match next_link {
                3..=5 => format!("{next_link}-Link"),
                _ => "Support".to_string(),
            };
            (kind, format!("{} + {}", cur.active_name, sup.name))
        };
        let step = SkillRoadmapStep {
            kind,
            main,
            live_done: false,
            gem_id: Some(sup.key.clone()),
            supports: old
                .map(|(_, gem)| gem)
                .into_iter()
                .chain([sup])
                .map(|s| s.name.clone())
                .collect(),
        };
        steps.push((step, LiveCheck::skill(cur, std::slice::from_ref(sup))));
    }
}
