use anyhow::{Context, Result, bail};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;

use crate::buildspec::{BuildSpec, GemSpec, SkillGroup};
use crate::db::IndexDb;
use crate::guardrails::MilestoneProfile;

use super::live_skill_steps::apply_roadmap_step_inner;

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum LiveSkillAction {
    AddGroup {
        gem_id: String,
        #[serde(default)]
        level: Option<u32>,
        #[serde(default)]
        role: Option<String>,
        #[serde(default)]
        full_dps: Option<bool>,
        #[serde(default)]
        sets: Option<Vec<u8>>,
        #[serde(default)]
        supports: Vec<String>,
    },
    ToggleGroup {
        group_index: usize,
        enabled: bool,
    },
    RemoveGroup {
        group_index: usize,
    },
    AddSupport {
        group_index: usize,
        gem_id: String,
        #[serde(default)]
        level: Option<u32>,
    },
    RemoveSupport {
        group_index: usize,
        gem_index: usize,
    },
    ToggleGem {
        group_index: usize,
        gem_index: usize,
        enabled: bool,
    },
    SetGemLevel {
        group_index: usize,
        gem_index: usize,
        level: u32,
        #[serde(default)]
        quality: Option<u32>,
    },
    /// Records a gem copied from the game, adding its skill when the live sheet lacks it.
    WearGem {
        gem_id: String,
        level: u32,
        quality: u32,
    },
    ApplyRoadmapStep {
        step_id: String,
        completed: bool,
        #[serde(default)]
        milestone: Option<String>,
    },
}

pub(super) struct SkillCtx<'a> {
    planned: Option<&'a BuildSpec>,
    pub(super) ms: &'a MilestoneProfile,
    db: &'a IndexDb,
}

impl<'a> SkillCtx<'a> {
    fn lookup_db_gem(&self, raw: &str) -> Result<Option<(String, String)>> {
        let key = raw.trim();
        if key.is_empty() {
            return Ok(None);
        }
        self.db
            .connection()
            .query_row(
                "SELECT id, kind FROM entities \
                 WHERE kind IN ('gem', 'support', 'skill') AND scope = '' \
                   AND (id = ?1 OR pob_id = ?1 OR LOWER(id) = LOWER(?1) \
                        OR LOWER(pob_id) = LOWER(?1) OR LOWER(name) = LOWER(?1)) \
                 ORDER BY CASE kind WHEN 'gem' THEN 0 WHEN 'support' THEN 1 ELSE 2 END, id \
                 LIMIT 1",
                params![key],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .context("failed to query gem in poe2.db")
    }

    pub(super) fn gem_matches(&self, gem: &GemSpec, target: &str) -> bool {
        let t = target.trim();
        if t.is_empty() {
            return false;
        }
        let eq = |k: &str| {
            gem.id.eq_ignore_ascii_case(k)
                || gem
                    .skill_id
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(k))
        };
        if eq(t) {
            return true;
        }
        if let Ok(Some((canon_t, _))) = self.lookup_db_gem(t) {
            return eq(&canon_t)
                || self
                    .lookup_db_gem(gem_raw_key(gem))
                    .ok()
                    .flatten()
                    .is_some_and(|(canon_g, _)| canon_g.eq_ignore_ascii_case(&canon_t));
        }
        false
    }

    fn resolve_gem(&self, raw: &str, level_opt: Option<u32>) -> Result<GemSpec> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            bail!("gem_id must not be empty");
        }
        if let Some(planned) = self.planned {
            for grp in &planned.skills {
                if let Some(found) = grp.gems.iter().find(|g| self.gem_matches(g, trimmed)) {
                    let mut cloned = found.clone();
                    cloned.enabled = true;
                    if let Some(lv) = level_opt {
                        cloned.level = lv.clamp(1, 40);
                    }
                    return Ok(cloned);
                }
            }
        }
        if let Some((db_id, kind)) = self.lookup_db_gem(trimmed)? {
            let level = level_opt.unwrap_or(1).clamp(1, 40);
            let is_bare_skill = kind == "skill" && !db_id.starts_with("Metadata/");
            return Ok(GemSpec {
                id: if is_bare_skill {
                    String::new()
                } else {
                    db_id.clone()
                },
                skill_id: is_bare_skill.then_some(db_id),
                level,
                enabled: true,
                ..Default::default()
            });
        }
        bail!("unknown gem or skill '{trimmed}' in PoE 2 v1.0 index")
    }

    pub(super) fn find_group(&self, spec: &BuildSpec, active_key: &str) -> Option<usize> {
        spec.skills
            .iter()
            .position(|grp| grp.gems.iter().any(|g| self.gem_matches(g, active_key)))
    }

    /// The planned group for a skill with its support sockets empty.
    fn build_group(&self, active_key: &str) -> Result<SkillGroup> {
        let cap = self.ms.max_gem_level.max(1);
        if let Some(planned) = self.planned
            && let Some(idx) = self.find_group(planned, active_key)
        {
            let mut grp = planned.skills[idx].clone();
            grp.enabled = true;
            grp.gems.retain(|g| g.enabled && !self.is_support(g));
            for g in &mut grp.gems {
                g.level = g.level.clamp(1, cap);
            }
            return Ok(grp);
        }
        Ok(SkillGroup {
            enabled: true,
            gems: vec![self.resolve_gem(active_key, Some(cap))?],
            ..Default::default()
        })
    }

    fn is_support(&self, gem: &GemSpec) -> bool {
        matches!(self.lookup_db_gem(gem_raw_key(gem)), Ok(Some((_, kind))) if kind == "support")
    }

    pub(super) fn ensure_active_group<'b>(
        &self,
        spec: &'b mut BuildSpec,
        key: &str,
    ) -> Result<&'b mut SkillGroup> {
        if let Some(idx) = self.find_group(spec, key) {
            spec.skills[idx].enabled = true;
            return Ok(&mut spec.skills[idx]);
        }
        spec.skills.push(self.build_group(key)?);
        Ok(spec.skills.last_mut().expect("pushed group"))
    }

    /// Adds the skill, or raises it to its planned level when it is already on the live sheet.
    pub(super) fn cut_skill(&self, spec: &mut BuildSpec, key: &str) -> Result<()> {
        let planned = self.build_group(key)?;
        let target = planned
            .gems
            .iter()
            .find(|g| self.gem_matches(g, key))
            .map_or(1, |g| g.level);
        let grp = self.ensure_active_group(spec, key)?;
        if let Some(gem) = grp.gems.iter_mut().find(|g| self.gem_matches(g, key)) {
            gem.level = gem.level.max(target);
        }
        Ok(())
    }

    fn wear_gem(&self, spec: &mut BuildSpec, key: &str, level: u32, quality: u32) -> Result<()> {
        let is_support = matches!(self.lookup_db_gem(key)?, Some((_, kind)) if kind == "support");
        if is_support && self.find_group(spec, key).is_none() {
            bail!("the game does not say which skill '{key}' supports; add it on the Skills tab");
        }
        let grp = self.ensure_active_group(spec, key)?;
        if let Some(gem) = grp.gems.iter_mut().find(|g| self.gem_matches(g, key)) {
            gem.enabled = true;
            gem.level = level.clamp(1, 40);
            gem.quality = quality.min(30);
        }
        Ok(())
    }

    pub(super) fn ensure_support(&self, grp: &mut SkillGroup, sup_key: &str) -> Result<()> {
        if let Some(existing) = grp.gems.iter_mut().find(|g| self.gem_matches(g, sup_key)) {
            existing.enabled = true;
            return Ok(());
        }
        grp.gems.push(self.resolve_gem(sup_key, Some(1))?);
        Ok(())
    }
}

fn gem_raw_key(gem: &GemSpec) -> &str {
    if !gem.id.is_empty() {
        gem.id.as_str()
    } else {
        gem.skill_id.as_deref().unwrap_or("")
    }
}

fn normalize_main_socket_group(spec: &mut BuildSpec) {
    if spec.skills.is_empty() {
        spec.character.main_socket_group = 1;
        return;
    }
    let idx = spec.character.main_socket_group as usize;
    if idx == 0 || idx > spec.skills.len() || !spec.skills[idx - 1].enabled {
        spec.character.main_socket_group = spec
            .skills
            .iter()
            .position(|g| g.enabled)
            .map(|i| (i + 1) as u32)
            .unwrap_or(1);
    }
}

pub fn apply_live_skill_action(
    spec: &mut BuildSpec,
    planned_milestone_spec: Option<&BuildSpec>,
    ms_profile: &MilestoneProfile,
    db: &IndexDb,
    action: LiveSkillAction,
) -> Result<()> {
    let ctx = SkillCtx {
        planned: planned_milestone_spec,
        ms: ms_profile,
        db,
    };
    match action {
        LiveSkillAction::AddGroup {
            gem_id,
            level,
            role,
            full_dps,
            sets,
            supports,
        } => {
            let mut gems = vec![ctx.resolve_gem(&gem_id, level)?];
            for sup_raw in supports {
                gems.push(ctx.resolve_gem(&sup_raw, Some(1))?);
            }
            let valid_sets = sets
                .map(|s| {
                    s.into_iter()
                        .filter(|w| (1..=3).contains(w))
                        .collect::<Vec<_>>()
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| vec![1, 2, 3]);
            spec.skills.push(SkillGroup {
                role: role.unwrap_or_default(),
                enabled: true,
                sets: valid_sets,
                full_dps: full_dps.unwrap_or(false),
                gems,
                ..Default::default()
            });
        }
        LiveSkillAction::ToggleGroup {
            group_index,
            enabled,
        } => {
            get_group_mut(spec, group_index)?.enabled = enabled;
        }
        LiveSkillAction::RemoveGroup { group_index } => {
            let idx = validate_index(group_index, spec.skills.len(), "group_index")?;
            spec.skills.remove(idx);
        }
        LiveSkillAction::AddSupport {
            group_index,
            gem_id,
            level,
        } => {
            let sup = ctx.resolve_gem(&gem_id, level.or(Some(1)))?;
            let grp = get_group_mut(spec, group_index)?;
            if let Some(existing) = grp.gems.iter_mut().find(|g| ctx.gem_matches(g, &gem_id)) {
                existing.enabled = true;
                if let Some(lv) = level {
                    existing.level = lv.clamp(1, 40);
                }
            } else {
                grp.gems.push(sup);
            }
        }
        LiveSkillAction::RemoveSupport {
            group_index,
            gem_index,
        } => {
            let grp = get_group_mut(spec, group_index)?;
            let g_idx = validate_index(gem_index, grp.gems.len(), "gem_index")?;
            grp.gems.remove(g_idx);
        }
        LiveSkillAction::ToggleGem {
            group_index,
            gem_index,
            enabled,
        } => {
            get_gem_mut(spec, group_index, gem_index)?.enabled = enabled;
        }
        LiveSkillAction::SetGemLevel {
            group_index,
            gem_index,
            level,
            quality,
        } => {
            if !(1..=40).contains(&level) {
                bail!("gem level must be between 1 and 40 (got {level})");
            }
            let gem = get_gem_mut(spec, group_index, gem_index)?;
            gem.level = level;
            if let Some(q) = quality {
                gem.quality = q.min(30);
            }
        }
        LiveSkillAction::WearGem {
            gem_id,
            level,
            quality,
        } => ctx.wear_gem(spec, &gem_id, level, quality)?,
        LiveSkillAction::ApplyRoadmapStep {
            step_id, completed, ..
        } => {
            apply_roadmap_step_inner(spec, &ctx, &step_id, completed)?;
        }
    }
    normalize_main_socket_group(spec);
    Ok(())
}

fn validate_index(one_based: usize, len: usize, label: &str) -> Result<usize> {
    if one_based == 0 || one_based > len {
        bail!("{label} {one_based} out of range (1..={len})");
    }
    Ok(one_based - 1)
}

fn get_group_mut(spec: &mut BuildSpec, group_index: usize) -> Result<&mut SkillGroup> {
    let idx = validate_index(group_index, spec.skills.len(), "group_index")?;
    Ok(&mut spec.skills[idx])
}

fn get_gem_mut(spec: &mut BuildSpec, group_index: usize, gem_index: usize) -> Result<&mut GemSpec> {
    let grp = get_group_mut(spec, group_index)?;
    let idx = validate_index(gem_index, grp.gems.len(), "gem_index")?;
    Ok(&mut grp.gems[idx])
}
