use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::buildspec::{BuildSpec, BuildSpecOverride, GemSpec, SkillGroup};
use crate::db::{ActFilter, IndexDb, SkillStatSetInfo};
use crate::guardrails::MilestoneProfile;

use super::skill_roadmap_meta::{
    GemMeta, SkillRoadmapGroupOption, canonical_gem_key, lookup_gem_meta, pick_primary_active_gem,
};

#[derive(Debug, Clone, Serialize)]
pub struct SkillRoadmapActiveSupport {
    pub gem_index: usize,
    pub id: String,
    pub name: String,
    pub level: u32,
    pub attr: String,
    pub tier: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillRoadmapActiveGroup {
    pub group_index: usize,
    pub label: String,
    pub active_id: String,
    pub active_name: String,
    pub active_level: u32,
    pub attr: String,
    pub sets: Vec<u8>,
    pub full_dps: bool,
    pub active_stat_set: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stat_sets: Vec<SkillStatSetInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supports: Vec<SkillRoadmapActiveSupport>,
}

pub(crate) fn build_active_groups(
    spec: &BuildSpec,
    db: &IndexDb,
    cache: &mut HashMap<String, GemMeta>,
) -> Vec<SkillRoadmapActiveGroup> {
    let mut out = Vec::new();
    for (idx, grp) in spec.skills.iter().enumerate() {
        if !grp.enabled {
            continue;
        }
        let Some(active) = pick_primary_active_gem(grp, db, cache) else {
            continue;
        };
        let active_meta = lookup_gem_meta(active, db, cache);
        let active_stat_set = active_meta
            .primary_ge_id
            .as_deref()
            .and_then(|ge| active.stat_set.get(ge).copied())
            .unwrap_or(1);
        let mut supports = Vec::new();
        for (gi, gem) in grp.gems.iter().enumerate() {
            if !gem.enabled || std::ptr::eq(gem, active) {
                continue;
            }
            let gm = lookup_gem_meta(gem, db, cache);
            if gm.is_support {
                supports.push(SkillRoadmapActiveSupport {
                    gem_index: gi + 1,
                    id: gm.canonical_id,
                    name: gm.name,
                    level: gem.level.max(1),
                    attr: gm.attr,
                    tier: gm.tier,
                });
            }
        }
        let mut sets = if grp.sets.is_empty() {
            vec![1]
        } else {
            grp.sets.clone()
        };
        sets.sort_unstable();
        sets.dedup();
        let label = grp
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| active_meta.name.clone());
        out.push(SkillRoadmapActiveGroup {
            group_index: idx + 1,
            label,
            active_id: active_meta.canonical_id,
            active_name: active_meta.name,
            active_level: active.level.max(1),
            attr: active_meta.attr,
            sets,
            full_dps: grp.full_dps,
            active_stat_set,
            stat_sets: active_meta.stat_sets,
            supports,
        });
    }
    out
}

pub(crate) fn build_current_group_lookup(
    spec: &BuildSpec,
    db: &IndexDb,
    cache: &mut HashMap<String, GemMeta>,
) -> HashMap<String, usize> {
    let mut map = HashMap::new();
    for (idx, grp) in spec.skills.iter().enumerate() {
        if let Some(active) = pick_primary_active_gem(grp, db, cache) {
            let key = canonical_gem_key(active, db, cache);
            if !key.is_empty() {
                map.entry(key).or_insert(idx + 1);
            }
        }
    }
    map
}

pub(crate) fn build_group_options(
    spec: &BuildSpec,
    db: &IndexDb,
    cache: &mut HashMap<String, GemMeta>,
) -> Vec<SkillRoadmapGroupOption> {
    spec.skills
        .iter()
        .enumerate()
        .map(|(idx, grp)| {
            let active_name = pick_primary_active_gem(grp, db, cache)
                .map(|g| lookup_gem_meta(g, db, cache).name)
                .unwrap_or_else(|| format!("Group {}", idx + 1));
            let label = grp
                .label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| active_name.clone());
            SkillRoadmapGroupOption {
                group_index: idx + 1,
                label,
                active_name,
            }
        })
        .collect()
}

fn find_sibling_override_path(planned_path: &Path, milestone: &str) -> Option<PathBuf> {
    let parent = planned_path.parent()?;
    ["toml", "json"]
        .into_iter()
        .map(|ext| parent.join(format!("spec.{milestone}.{ext}")))
        .find(|p| p.is_file())
}

pub(crate) struct StageCtx<'a> {
    pub(crate) planned_path: &'a Path,
    pub(crate) base_spec: &'a BuildSpec,
    pub(crate) base_target: &'a str,
    pub(crate) db: &'a IndexDb,
}

pub(crate) fn resolve_milestone_raw_skills(
    ctx: &StageCtx<'_>,
    ms_name: &str,
    ms_prof: &MilestoneProfile,
    prev_supports: &HashMap<String, Vec<GemSpec>>,
    meta_cache: &mut HashMap<String, GemMeta>,
) -> Vec<SkillGroup> {
    let StageCtx {
        planned_path,
        base_spec,
        base_target,
        db,
    } = *ctx;
    if let Some(ov_path) = find_sibling_override_path(planned_path, ms_name)
        && let Ok(ov) = BuildSpecOverride::from_file(&ov_path)
        && let Some(skills) = ov.skills
    {
        return skills;
    }
    if ms_name == base_target {
        return base_spec.skills.clone();
    }

    let max_gem = ms_prof.max_gem_level.max(1);
    let max_sup = ms_prof.max_support_gems as usize;
    let act_filter = ms_prof.to_act_filter();
    let mut staged = Vec::new();

    for group in &base_spec.skills {
        if !group.enabled {
            continue;
        }
        if ms_prof.ascendancy_points == 0 && group.sets.as_slice() == [3] {
            continue;
        }
        let Some(active) = pick_primary_active_gem(group, db, meta_cache) else {
            continue;
        };
        let active_meta = lookup_gem_meta(active, db, meta_cache);
        if active_meta.tier > 0 && active_meta.tier > max_gem {
            continue;
        }
        let target_sups: Vec<GemSpec> = group
            .gems
            .iter()
            .filter(|g| {
                g.enabled
                    && !std::ptr::eq(*g, active)
                    && lookup_gem_meta(g, db, meta_cache).is_support
            })
            .cloned()
            .collect();
        let carried = prev_supports
            .get(&active_meta.canonical_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let merged_sups =
            merge_milestone_supports(carried, &target_sups, max_sup, &act_filter, db, meta_cache);

        let mut cloned = group.clone();
        let mut active_gem = active.clone();
        active_gem.level = active_gem.level.min(max_gem);
        cloned.gems = std::iter::once(active_gem).chain(merged_sups).collect();
        staged.push(cloned);
    }
    staged
}

fn merge_milestone_supports(
    carried: &[GemSpec],
    target_sups: &[GemSpec],
    max_sup: usize,
    act_filter: &ActFilter,
    db: &IndexDb,
    meta_cache: &mut HashMap<String, GemMeta>,
) -> Vec<GemSpec> {
    let unlocked_targets: Vec<&GemSpec> = target_sups
        .iter()
        .filter(|g| {
            let meta = lookup_gem_meta(g, db, meta_cache);
            act_filter.allows_support_tier(meta.raw_tier, meta.is_lineage)
        })
        .collect();

    if carried.is_empty() {
        return unlocked_targets
            .into_iter()
            .take(max_sup)
            .cloned()
            .collect();
    }

    let target_keys: BTreeSet<String> = target_sups
        .iter()
        .map(|g| canonical_gem_key(g, db, meta_cache))
        .collect();
    let target_families: BTreeSet<String> = target_sups
        .iter()
        .filter_map(|g| lookup_gem_meta(g, db, meta_cache).gem_family)
        .map(|f| f.to_ascii_lowercase())
        .collect();

    let mut slots: Vec<GemSpec> = carried.iter().take(max_sup).cloned().collect();
    let mut used_targets: BTreeSet<String> = BTreeSet::new();

    for slot in &mut slots {
        let smeta = lookup_gem_meta(slot, db, meta_cache);
        if unlocked_targets
            .iter()
            .any(|t| canonical_gem_key(t, db, meta_cache) == smeta.canonical_id)
        {
            used_targets.insert(smeta.canonical_id);
            continue;
        }
        let sfam = smeta.gem_family.map(|f| f.to_ascii_lowercase());
        if let Some(ref fam) = sfam
            && let Some(upgrade) = unlocked_targets.iter().find(|t| {
                let tmeta = lookup_gem_meta(t, db, meta_cache);
                !used_targets.contains(&tmeta.canonical_id)
                    && tmeta
                        .gem_family
                        .as_deref()
                        .is_some_and(|tf| tf.eq_ignore_ascii_case(fam))
            })
        {
            used_targets.insert(canonical_gem_key(upgrade, db, meta_cache));
            *slot = (*upgrade).clone();
        }
    }

    for t in &unlocked_targets {
        if slots.len() >= max_sup {
            break;
        }
        let tk = canonical_gem_key(t, db, meta_cache);
        if used_targets.insert(tk) {
            slots.push((*t).clone());
        }
    }

    for t in &unlocked_targets {
        let tk = canonical_gem_key(t, db, meta_cache);
        if used_targets.contains(&tk) {
            continue;
        }
        let replace_idx = slots
            .iter()
            .position(|s| {
                let sm = lookup_gem_meta(s, db, meta_cache);
                let in_target_fam = sm
                    .gem_family
                    .as_deref()
                    .is_some_and(|f| target_families.contains(&f.to_ascii_lowercase()));
                !target_keys.contains(&sm.canonical_id) && !in_target_fam
            })
            .or_else(|| {
                slots
                    .iter()
                    .position(|s| !target_keys.contains(&canonical_gem_key(s, db, meta_cache)))
            });
        if let Some(idx) = replace_idx {
            used_targets.insert(tk);
            slots[idx] = (*t).clone();
        }
    }

    slots
}
