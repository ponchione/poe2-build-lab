use std::sync::Arc;

use crate::buildspec::{BuildSpec, GemSpec, SkillGroup};
use crate::character::validate::non_empty_trimmed;
use crate::optimizer::{
    GearPlan, SensitivityOptions, SensitivityServiceReport, ServiceInput, SupportRankOptions,
    SupportsServiceReport, sensitivity_with_supervisor, supports_with_supervisor,
};

use super::api_milestone::{ResolvedUiMilestoneSpec, resolve_ui_milestone_spec};
use super::{
    ApiError, AppState, LoadedGameResources, SensitivityRequest, SupportsRequest,
    lock_ready_supervisor, resolve_live_spec, resolve_planned_spec,
};
use crate::ui::skill_roadmap_index::load_or_cache_gem_meta_index;

fn resolve_live_milestone_for_action(
    state: &AppState,
    slug: &str,
) -> Result<(Arc<LoadedGameResources>, ResolvedUiMilestoneSpec, String), ApiError> {
    let (_, profile, spec_path) = resolve_live_spec(state, slug)?;
    let milestone = profile.current_milestone.clone();
    let res = state.resources();
    let resolved =
        resolve_ui_milestone_spec(&state.paths, &res, &profile, &spec_path, "live", &milestone)?;
    Ok((res, resolved, milestone))
}

pub(super) fn supports_sync(
    state: &AppState,
    slug: &str,
    body: SupportsRequest,
) -> Result<SupportsServiceReport, ApiError> {
    let (res, resolved, milestone) = resolve_live_milestone_for_action(state, slug)?;
    let db = res.db_pool.checkout()?;
    let mut eval_spec = resolved.spec;
    let (group_index, replace_gem_index) =
        if let Some(raw_gem_id) = non_empty_trimmed(body.gem_id.as_deref()) {
            let meta = load_or_cache_gem_meta_index(&db)
                .lookup(raw_gem_id)
                .cloned()
                .ok_or_else(|| {
                    ApiError::BadRequest(format!("unknown active gem '{raw_gem_id}' in poe2.db"))
                })?;
            if meta.is_support {
                return Err(ApiError::BadRequest(format!(
                    "'{}' is a support gem, expected an active or spirit gem",
                    meta.name
                )));
            }
            let ms_max = res
                .milestones
                .get(&milestone)
                .map(|m| m.max_gem_level)
                .unwrap_or(1);
            let level = body
                .gem_level
                .unwrap_or_else(|| ms_max.max(meta.tier))
                .clamp(1, 20);
            let ws = eval_spec.character.weapon_set.clamp(1, 3);
            eval_spec.skills.push(SkillGroup {
                role: if meta.is_spirit {
                    "aura_reservation"
                } else {
                    "optional"
                }
                .to_string(),
                enabled: true,
                sets: vec![ws],
                full_dps: false,
                label: Some(meta.name),
                main_active_skill: 1,
                gems: vec![GemSpec {
                    id: meta.canonical_id,
                    level,
                    quality: 0,
                    enabled: true,
                    ..Default::default()
                }],
                ..Default::default()
            });
            (eval_spec.skills.len(), None)
        } else {
            if eval_spec.skills.is_empty() {
                return Err(ApiError::BadRequest(
                    "character has no skill groups in live.toml yet".to_string(),
                ));
            }
            (body.group_index.unwrap_or(1), body.replace_gem_index)
        };
    let opts = SupportRankOptions {
        milestone: Some(milestone),
        group_index,
        replace_gem_index,
        stat_set: body.stat_set,
        top_n: body.top.unwrap_or(25),
        ..Default::default()
    };
    let mut sup = lock_ready_supervisor(state)?;
    supports_with_supervisor(
        &state.paths,
        &mut sup,
        &db,
        &res.keys,
        &res.milestones,
        ServiceInput {
            source: resolved.input_source,
            input_format: resolved.input_format,
            spec: &eval_spec,
        },
        &opts,
    )
    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))
}

pub(super) fn sensitivity_sync(
    state: &AppState,
    slug: &str,
    body: SensitivityRequest,
) -> Result<SensitivityServiceReport, ApiError> {
    let (_, profile, live_path) = resolve_live_spec(state, slug)?;
    let milestone = profile.current_milestone.clone();
    let res = state.resources();
    let mut live =
        resolve_ui_milestone_spec(&state.paths, &res, &profile, &live_path, "live", &milestone)?;
    live.spec.meta.profile = profile.guardrail_profile.clone();
    let plan = match resolve_planned_spec(&state.paths, slug) {
        Ok((_, _, path)) => Some(GearPlan {
            current: resolve_ui_milestone_spec(
                &state.paths,
                &res,
                &profile,
                &path,
                "planned",
                &milestone,
            )?
            .spec,
            goal: BuildSpec::from_file(&path)
                .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?,
        }),
        Err(ApiError::NotFound(_)) => None,
        Err(err) => return Err(err),
    };
    let opts = SensitivityOptions {
        milestone: Some(milestone),
        weapon_set: body.weapon_set,
        plan,
        ..Default::default()
    };
    let mut sup = lock_ready_supervisor(state)?;
    sensitivity_with_supervisor(
        &state.paths,
        &mut sup,
        &res.keys,
        &res.milestones,
        ServiceInput {
            source: live.input_source,
            input_format: live.input_format,
            spec: &live.spec,
        },
        &opts,
    )
    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))
}
