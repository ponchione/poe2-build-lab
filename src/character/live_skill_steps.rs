use anyhow::{Result, bail};

use crate::buildspec::BuildSpec;

use super::live_skills::SkillCtx;

pub(super) fn apply_roadmap_step_inner(
    spec: &mut BuildSpec,
    ctx: &SkillCtx<'_>,
    step_id: &str,
    completed: bool,
) -> Result<()> {
    let remove_group = |spec: &mut BuildSpec, key: &str| {
        if let Some(idx) = ctx.find_group(spec, key) {
            spec.skills.remove(idx);
        }
    };
    let parts: Vec<&str> = step_id.trim().split(':').collect();
    match parts.as_slice() {
        [] | [_] => bail!("invalid skill roadmap step_id '{step_id}'"),
        [_, "cut", active_key, ..] => {
            if completed {
                ctx.cut_skill(spec, active_key)?;
            } else {
                remove_group(spec, active_key);
            }
        }
        [_, "swap", old_key, new_key, ..] => {
            if completed {
                remove_group(spec, old_key);
                ctx.cut_skill(spec, new_key)?;
            } else {
                remove_group(spec, new_key);
            }
        }
        [_, "sup-add", active_key, sup_key, ..] => {
            if completed {
                let grp = ctx.ensure_active_group(spec, active_key)?;
                ctx.ensure_support(grp, sup_key)?;
            } else if let Some(idx) = ctx.find_group(spec, active_key) {
                spec.skills[idx]
                    .gems
                    .retain(|g| !ctx.gem_matches(g, sup_key));
            }
        }
        [_, "sup-swap", active_key, old_sup_key, new_sup_key, ..] => {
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
        [_, "rank", ..] => {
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
