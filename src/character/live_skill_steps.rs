use anyhow::{Result, bail};

use crate::buildspec::BuildSpec;

use super::live_skills::SkillCtx;

pub(super) fn apply_roadmap_step_inner(
    spec: &mut BuildSpec,
    ctx: &SkillCtx<'_>,
    step_id: &str,
    completed: bool,
) -> Result<()> {
    let parts: Vec<&str> = step_id.trim().split(':').collect();
    if parts.len() < 2 {
        bail!("invalid skill roadmap step_id '{step_id}'");
    }
    match parts[1] {
        "cut" if parts.len() >= 3 => {
            let active_key = parts[2];
            if completed {
                ctx.cut_skill(spec, active_key)?;
            } else if let Some(idx) = ctx.find_group(spec, active_key) {
                spec.skills.remove(idx);
            }
        }
        "swap" if parts.len() >= 4 => {
            let (old_key, new_key) = (parts[2], parts[3]);
            if completed {
                if let Some(old_idx) = ctx.find_group(spec, old_key) {
                    spec.skills.remove(old_idx);
                }
                ctx.cut_skill(spec, new_key)?;
            } else if let Some(idx) = ctx.find_group(spec, new_key) {
                spec.skills.remove(idx);
            }
        }
        "sup-add" if parts.len() >= 4 => {
            let (active_key, sup_key) = (parts[2], parts[3]);
            if completed {
                let grp = ctx.ensure_active_group(spec, active_key)?;
                ctx.ensure_support(grp, sup_key)?;
            } else if let Some(idx) = ctx.find_group(spec, active_key) {
                spec.skills[idx]
                    .gems
                    .retain(|g| !ctx.gem_matches(g, sup_key));
            }
        }
        "sup-swap" if parts.len() >= 5 => {
            let (active_key, old_sup_key, new_sup_key) = (parts[2], parts[3], parts[4]);
            if completed {
                let grp = ctx.ensure_active_group(spec, active_key)?;
                grp.gems.retain(|g| !ctx.gem_matches(g, old_sup_key));
                ctx.ensure_support(grp, new_sup_key)?;
            } else if let Some(idx) = ctx.find_group(spec, active_key) {
                let grp = &mut spec.skills[idx];
                grp.gems.retain(|g| !ctx.gem_matches(g, new_sup_key));
                let _ = ctx.ensure_support(grp, old_sup_key);
            }
        }
        "rank" => {
            let cap = ctx.ms.max_gem_level.max(1);
            for first in spec
                .skills
                .iter_mut()
                .filter(|g| g.enabled)
                .filter_map(|g| g.gems.first_mut())
            {
                if completed && first.level < cap {
                    first.level = cap;
                } else if !completed && first.level >= cap {
                    first.level = cap.saturating_sub(1).max(1);
                }
            }
        }
        _ => bail!("unsupported skill roadmap step_id '{step_id}'"),
    }
    Ok(())
}
