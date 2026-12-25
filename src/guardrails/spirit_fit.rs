use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::OptionalExtension;

use crate::buildspec::{BuildSpec, MilestoneContext, SkillGroup, buildspec_to_xml};
use crate::db::IndexDb;
use crate::pob::{EvalRequestOptions, PobSupervisor};

use super::db_cache::GuardrailDbCache;
use super::milestone_staging::{
    MilestoneStageContext, canonical_milestone_index, derive_milestone_variant,
};
use super::output_keys::OutputKeyRegistry;
use super::pass5_resources::primary_skill_group_for_ws;
use super::types::AuditFinding;
use super::{AuditContext, AuditOptions, AuditResources, MilestoneProfile};

pub(crate) struct AuditStageTarget<'a> {
    pub(crate) effective_milestone: &'a str,
    pub(crate) milestone_profile: &'a MilestoneProfile,
    pub(crate) milestone_ctx: &'a MilestoneContext,
    pub(crate) guardrail_profile: &'a super::GuardrailProfile,
}

pub(crate) fn stage_audit_working_spec(
    spec: &BuildSpec,
    source: &str,
    target: AuditStageTarget<'_>,
    res: AuditResources<'_>,
    opts: &AuditOptions,
    ctx: AuditContext<'_>,
) -> Result<(BuildSpec, bool)> {
    let orig_milestone = Some(spec.meta.milestone.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("endgame");
    if opts.milestone.is_some()
        && let Some(orig_pos) = canonical_milestone_index(orig_milestone)
        && let Some(req_pos) = canonical_milestone_index(target.effective_milestone)
        && req_pos < orig_pos
    {
        let p = Path::new(source);
        let stage_ctx = MilestoneStageContext::full(
            target.milestone_profile,
            target.guardrail_profile,
            res.starter_profiles,
            res.graph,
            ctx.export_index,
            res.db,
            opts.strict_ws_pool,
        );
        let mut staged =
            derive_milestone_variant(spec, p.is_file().then_some(p), &stage_ctx, req_pos)?;
        target
            .milestone_ctx
            .strip_milestone_env_config(&mut staged.spec.config);
        Ok((staged.spec, staged.skills_derived))
    } else {
        let mut cloned = spec.clone();
        cloned.meta.milestone = target.effective_milestone.to_string();
        if opts.milestone.is_some() {
            target
                .milestone_ctx
                .strip_milestone_env_config(&mut cloned.config);
        }
        Ok((cloned, false))
    }
}

/// Switches off derived skill groups, last first, until `SpiritUnreserved` is non-negative, and
/// returns the names of the skills it dropped.
pub fn fit_derived_spirit(
    sup: &mut PobSupervisor,
    keys: &OutputKeyRegistry,
    spec: &mut BuildSpec,
    ms_ctx: &MilestoneContext,
    db: &IndexDb,
) -> Result<Vec<String>> {
    if spec.skills.is_empty() {
        return Ok(Vec::new());
    }
    let primary_ws = spec.character.weapon_set.clamp(1, 3);
    let main_group = if spec
        .skills
        .get(spec.character.main_socket_group.saturating_sub(1) as usize)
        .is_some_and(|g| g.enabled)
    {
        spec.character.main_socket_group as usize
    } else {
        primary_skill_group_for_ws(spec, primary_ws)
    };
    let candidates: Vec<usize> = (0..spec.skills.len())
        .rev()
        .filter(|&i| i + 1 != main_group && spec.skills[i].enabled)
        .collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }

    let eval_opts = EvalRequestOptions {
        include_coverage: Some(false),
        ..Default::default()
    };
    let xml =
        buildspec_to_xml(spec, ms_ctx).context("failed to render BuildSpec XML for Spirit fit")?;
    sup.ensure_loaded_xml_fast(&xml)
        .context("PoB2 worker load failed during Spirit fit")?;
    let initial = sup
        .eval_with_options(Some(primary_ws), Some(main_group), &eval_opts)
        .context("PoB2 eval failed during Spirit fit")?;
    let mut spirit_unreserved = keys
        .require_f64(&initial, "SpiritUnreserved")
        .map_err(|e| anyhow::anyhow!("Spirit fit output key check failed: {e}"))?;
    if spirit_unreserved >= -1e-6 {
        return Ok(Vec::new());
    }

    let cache = GuardrailDbCache::load_or_cached(db)?;
    let mut drops = Vec::new();
    for idx in candidates {
        spec.skills[idx].enabled = false;
        let next_xml = buildspec_to_xml(spec, ms_ctx)
            .context("failed to render BuildSpec XML while fitting Spirit")?;
        sup.ensure_loaded_xml_fast(&next_xml)
            .context("PoB2 worker load failed while fitting Spirit")?;
        let next_eval = sup
            .eval_with_options(Some(primary_ws), Some(main_group), &eval_opts)
            .context("PoB2 eval failed while fitting Spirit")?;
        let next_unreserved = keys
            .require_f64(&next_eval, "SpiritUnreserved")
            .map_err(|e| anyhow::anyhow!("Spirit fit output key check failed: {e}"))?;
        if next_unreserved > spirit_unreserved + 1e-6 {
            spirit_unreserved = next_unreserved;
            drops.push(skill_group_active_name(
                &spec.skills[idx],
                idx + 1,
                db,
                &cache,
            )?);
            if spirit_unreserved >= -1e-6 {
                break;
            }
        } else {
            spec.skills[idx].enabled = true;
        }
    }
    Ok(drops)
}

pub(crate) fn info_from_eval(
    milestone: &str,
    keys: &OutputKeyRegistry,
    eval: &crate::pob::EvalOutput,
    dropped_skills: &[String],
) -> Result<Option<AuditFinding>> {
    if dropped_skills.is_empty() {
        return Ok(None);
    }
    let spirit = keys.optional_f64(eval, "Spirit")?.unwrap_or(0.0);
    Ok(Some(AuditFinding::info(
        5,
        "DERIVED_SPIRIT_FIT_DROPPED",
        format!(
            "Disabled {} to fit {milestone} Spirit ({spirit:.0})",
            format_name_list(dropped_skills)
        ),
    )))
}

fn format_name_list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [only] => only.clone(),
        [first, second] => format!("{first} and {second}"),
        [head @ .., last] => format!("{}, and {last}", head.join(", ")),
    }
}

fn skill_group_active_name(
    group: &SkillGroup,
    group_index: usize,
    db: &IndexDb,
    cache: &GuardrailDbCache,
) -> Result<String> {
    let gem = group
        .gems
        .iter()
        .find(|g| g.enabled && !cache.is_support_gem_id(&g.id))
        .or_else(|| group.gems.iter().find(|g| g.enabled))
        .or_else(|| group.gems.first());
    let label = non_blank(group.label.as_deref());
    let lookup_id = gem.and_then(|g| non_blank(Some(&g.id)).or(non_blank(g.skill_id.as_deref())));
    if let Some(id) = lookup_id {
        let mut stmt = db.connection().prepare_cached(
            "SELECT name FROM entities WHERE kind IN ('gem', 'skill', 'support') \
             AND (id = ?1 OR pob_id = ?1) LIMIT 1",
        )?;
        if let Some(name) = stmt
            .query_row([id], |r| r.get::<_, String>(0))
            .optional()?
            .filter(|n| !n.trim().is_empty())
        {
            return Ok(name);
        }
    }
    Ok(gem
        .and_then(|g| non_blank(g.name_spec.as_deref()))
        .or(label)
        .or(lookup_id)
        .map_or_else(|| format!("Group {group_index}"), str::to_string))
}

fn non_blank(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|s| !s.is_empty())
}
