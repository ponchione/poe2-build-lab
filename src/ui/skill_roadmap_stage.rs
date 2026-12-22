use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use anyhow::Result;
use serde::Serialize;
use tracing::warn;

use crate::buildspec::{BuildSpec, GemSpec, SkillGroup};
use crate::db::{IndexDb, SkillStatSetInfo};
use crate::guardrails::{
    MilestoneProfile, MilestoneStageContext, derive_milestone_variant, fit_derived_spirit,
};
use crate::pob::PobSupervisor;

use super::api::LoadedGameResources;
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

pub(crate) struct StageCtx<'a> {
    pub(crate) planned_path: Option<&'a Path>,
    pub(crate) base_spec: &'a BuildSpec,
    pub(crate) res: &'a LoadedGameResources,
    pub(crate) db: &'a IndexDb,
}

/// Resolves one stage's skill groups through the staging `audit` and `export` use, so the
/// roadmap shows the supports and Spirit gems those report. Sockets a derived stage leaves open
/// keep the previous stage's supports.
pub(crate) fn resolve_milestone_skills(
    ctx: &StageCtx<'_>,
    stage_index: usize,
    ms_prof: &MilestoneProfile,
    prev_supports: &HashMap<String, Vec<GemSpec>>,
    sup: Option<&mut PobSupervisor>,
    meta_cache: &mut HashMap<String, GemMeta>,
) -> Result<Vec<SkillGroup>> {
    let StageCtx {
        planned_path,
        base_spec,
        res,
        db,
    } = *ctx;
    let guardrail = res
        .guardrails
        .get(&base_spec.meta.profile)
        .or_else(|_| res.guardrails.get(&res.guardrails.default_profile))?;
    let stage_ctx = MilestoneStageContext::full(
        ms_prof,
        guardrail,
        &res.starter_profiles,
        &res.graph,
        Some(&res.export_index),
        db,
        false,
    );
    let mut staged = derive_milestone_variant(base_spec, planned_path, &stage_ctx, stage_index)?;
    if !staged.skills_derived {
        return Ok(staged.spec.skills);
    }
    if staged.tree_validation.legal
        && let Some(sup) = sup
    {
        let ms_ctx = ms_prof.to_milestone_context();
        let mut fitted = staged.spec.clone();
        match fit_derived_spirit(sup, &res.keys, &mut fitted, &ms_ctx, db) {
            Ok(_) => staged.spec = fitted,
            Err(err) => {
                warn!(milestone = %ms_prof.name, error = %err, "Spirit fit failed while building skill roadmap");
            }
        }
    }

    let mut skills = staged.spec.skills;
    skills.retain(|group| {
        pick_primary_active_gem(group, db, meta_cache)
            .is_some_and(|g| lookup_gem_meta(g, db, meta_cache).tier <= ms_prof.max_gem_level)
    });
    for group in &mut skills {
        let Some(active) = pick_primary_active_gem(group, db, meta_cache) else {
            continue;
        };
        let key = canonical_gem_key(active, db, meta_cache);
        if let Some(carried) = prev_supports.get(&key) {
            let max_sup = ms_prof.max_support_gems as usize;
            fill_open_sockets(group, carried, max_sup, db, meta_cache);
        }
    }
    Ok(skills)
}

fn fill_open_sockets(
    group: &mut SkillGroup,
    carried: &[GemSpec],
    max_sup: usize,
    db: &IndexDb,
    meta_cache: &mut HashMap<String, GemMeta>,
) {
    let mut family_of = |gem: &GemSpec| {
        let meta = lookup_gem_meta(gem, db, meta_cache);
        meta.is_support.then(|| {
            meta.gem_family
                .unwrap_or(meta.canonical_id)
                .to_ascii_lowercase()
        })
    };
    let mut families: BTreeSet<String> = group
        .gems
        .iter()
        .filter(|g| g.enabled)
        .filter_map(&mut family_of)
        .collect();
    for gem in carried {
        if families.len() >= max_sup {
            break;
        }
        if family_of(gem).is_some_and(|family| families.insert(family)) {
            group.gems.push(gem.clone());
        }
    }
}
