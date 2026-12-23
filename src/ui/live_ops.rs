use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

use anyhow::Context;
use serde_json::{Value, json};

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml};
use crate::character::validate::non_empty_trimmed;
use crate::character::{
    CharacterProfile, LiveInitMode, LiveSkillAction, LiveTreeToggleParams, LoggedAllocation,
    apply_live_equip_mutation, apply_live_skill_action, apply_live_tree_toggle,
    apply_live_unequip_mutation, apply_logged_passive_allocations, build_fresh_live_spec,
    build_from_planned_live_spec, character_dir, load_live_spec, resolve_equip_slot,
    write_live_spec_atomic,
};
use crate::copilot::normalize_raw_item_text;
use crate::guardrails::fit_derived_spirit;
use crate::pob::WorkerError;
use crate::tree::validate_tree_inferred;

use super::api::{
    ApiError, AppState, OverviewResponse, apply_tree_save_payload, compute_overview_sync,
    lock_ready_supervisor, resolve_character, resolve_live_spec, resolve_ui_milestone_spec,
};
use super::live_attributes::update_confirmed_attributes;
use super::live_routes::{
    LiveEquipRequest, LiveEquipResponse, LiveInitRequest, LiveSkillsRequest, LiveTreeRequest,
};

pub(crate) fn validate_live_xml_with_pob(
    state: &AppState,
    spec: &BuildSpec,
    ms_ctx: &MilestoneContext,
    context_label: &str,
) -> Result<(), ApiError> {
    let xml = buildspec_to_xml(spec, ms_ctx)
        .with_context(|| format!("failed to render XML for {context_label}"))?;
    let mut sup = lock_ready_supervisor(state)?;
    sup.ensure_loaded_xml(&xml).map_err(|e| match e {
        WorkerError::AppliedStateMismatch { report, .. } => ApiError::BadRequest(format!(
            "PoB2 rejected {context_label}: {}",
            report.mismatch_summary()
        )),
        other => ApiError::Internal(anyhow::anyhow!(
            "PoB2 worker failed validating {context_label}: {other}"
        )),
    })?;
    Ok(())
}

/// Takes off the off-hand when PoB2 no longer allows it beside the main hand just changed in
/// `slot` (a quiver without a bow, a shield with one), and returns its name.
fn take_off_blocked_offhand(
    state: &AppState,
    spec: &mut BuildSpec,
    ms_ctx: &MilestoneContext,
    slot: &str,
) -> Result<Option<String>, ApiError> {
    let Some((_, set)) = slot
        .split_at_checked("Weapon 1".len())
        .filter(|(hand, _)| hand.eq_ignore_ascii_case("Weapon 1"))
    else {
        return Ok(None);
    };
    let offhand = format!("Weapon 2{set}");
    let xml = buildspec_to_xml(spec, ms_ctx).context("failed to render XML for off-hand check")?;
    let loaded = lock_ready_supervisor(state)?.ensure_loaded_xml(&xml);
    let blocked = matches!(
        &loaded,
        Err(WorkerError::AppliedStateMismatch { report, .. })
            if report.unequipped_items.iter().any(|u| u.slot.eq_ignore_ascii_case(&offhand))
    );
    if !blocked {
        return Ok(None);
    }
    apply_live_unequip_mutation(spec, &offhand).map_err(|e| ApiError::BadRequest(format!("{e:#}")))
}

/// Writes `live.toml`; callers hold [`AppState::lock_live_writes`] from read to write.
pub(crate) fn persist_live_spec(
    state: &AppState,
    slug: &str,
    spec: &BuildSpec,
) -> Result<(), ApiError> {
    let _guard = state.builds_gate.begin_internal_write();
    write_live_spec_atomic(&state.paths, slug, spec)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("{e:#}")))?;
    Ok(())
}

fn load_optional_planned(dir: &Path) -> Option<BuildSpec> {
    let planned_path = dir.join("spec.toml");
    planned_path
        .is_file()
        .then(|| BuildSpec::from_file(&planned_path).ok())
        .flatten()
}

pub(super) fn finish_live_edit(
    state: &AppState,
    live_guard: MutexGuard<'_, ()>,
    slug: &str,
    spec: &BuildSpec,
    compare_milestone: Option<&str>,
    event_payload: Value,
) -> Result<OverviewResponse, ApiError> {
    persist_live_spec(state, slug, spec)?;
    drop(live_guard);
    state.invalidate_character_caches(slug);
    state
        .companion
        .broadcast_json("live_updated", &event_payload);
    compute_overview_sync(state, slug, compare_milestone)
}

pub(super) fn load_live_edit_target(
    state: &AppState,
    slug: &str,
) -> Result<(String, CharacterProfile, PathBuf, MilestoneContext), ApiError> {
    let (clean_slug, profile, live_path) = resolve_live_spec(state, slug)?;
    let ms_ctx = state
        .resources()
        .milestones
        .get(&profile.current_milestone)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?
        .to_milestone_context();
    Ok((clean_slug, profile, live_path, ms_ctx))
}

pub(crate) fn init_live_spec_sync(
    state: &AppState,
    slug: &str,
    body: LiveInitRequest,
) -> Result<OverviewResponse, ApiError> {
    let live_guard = state.lock_live_writes();
    let (clean_slug, profile) = resolve_character(&state.paths, slug)?;
    let live_milestone = profile.current_milestone.clone();
    let res = state.resources();
    let ms_profile = res
        .milestones
        .get(&live_milestone)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let ms_ctx = ms_profile.to_milestone_context();
    let planned_path = character_dir(&state.paths, &clean_slug)?.join("spec.toml");

    let mut live_spec = match body.mode {
        LiveInitMode::Fresh => build_fresh_live_spec(&profile, &live_milestone)
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?,
        LiveInitMode::FromPlanned => {
            if !planned_path.is_file() {
                return Err(ApiError::NotFound(format!(
                    "planned spec '{}' not found for character '{clean_slug}'",
                    planned_path.display()
                )));
            }
            let resolved = resolve_ui_milestone_spec(
                &state.paths,
                &res,
                &profile,
                &planned_path,
                "planned",
                &live_milestone,
            )?;
            let live_ascendancy = load_live_spec(&state.paths, &clean_slug)
                .ok()
                .flatten()
                .map(|live| live.character.ascendancy)
                .unwrap_or_default();
            let mut live_spec = build_from_planned_live_spec(
                &profile,
                &live_ascendancy,
                &resolved.spec,
                ms_profile,
                &res.graph,
            )
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
            if resolved.skills_derived {
                let db = res.db_pool.checkout()?;
                let mut sup = lock_ready_supervisor(state)?;
                fit_derived_spirit(&mut sup, &res.keys, &mut live_spec, &ms_ctx, &db)
                    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
            }
            live_spec
        }
    };
    ms_ctx.strip_milestone_env_config(&mut live_spec.config);
    validate_live_xml_with_pob(state, &live_spec, &ms_ctx, "initialized live spec")?;
    finish_live_edit(
        state,
        live_guard,
        &clean_slug,
        &live_spec,
        body.milestone.as_deref(),
        json!({
            "slug": clean_slug,
            "kind": "init",
            "mode": body.mode,
            "level": live_spec.character.level,
            "milestone": live_milestone,
        }),
    )
}

pub(crate) fn equip_live_item_sync(
    state: &AppState,
    slug: &str,
    body: LiveEquipRequest,
) -> Result<LiveEquipResponse, ApiError> {
    let live_guard = state.lock_live_writes();
    let (clean_slug, _, live_path, ms_ctx) = load_live_edit_target(state, slug)?;
    let mut live_spec =
        BuildSpec::from_file(&live_path).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    ms_ctx.strip_milestone_env_config(&mut live_spec.config);

    let (resolved_slot, item_name, replaced) = if body.unequip {
        let slot = non_empty_trimmed(body.slot.as_deref())
            .ok_or_else(|| ApiError::BadRequest("slot is required when unequip=true".to_string()))?
            .to_string();
        let removed = apply_live_unequip_mutation(&mut live_spec, &slot)
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        (slot, None, removed)
    } else {
        let raw_in = non_empty_trimmed(body.raw_text.as_deref()).ok_or_else(|| {
            ApiError::BadRequest("raw_text is required when equipping a live item".to_string())
        })?;
        let normalized =
            normalize_raw_item_text(raw_in).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        let base_xml = buildspec_to_xml(&live_spec, &ms_ctx)
            .context("failed to render live XML before slot resolution")?;
        let valid_info = {
            let mut sup = lock_ready_supervisor(state)?;
            sup.ensure_loaded_xml(&base_xml)
                .map_err(|e| ApiError::Internal(anyhow::anyhow!("PoB2 load failed: {e}")))?;
            sup.valid_slots(&normalized)
                .map_err(|e| ApiError::BadRequest(format!("PoB2 failed to parse item: {e}")))?
        };
        let slot = resolve_equip_slot(&live_spec, &valid_info, body.slot.as_deref(), &normalized)
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        let replaced = apply_live_equip_mutation(&mut live_spec, &normalized, &slot)
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        (slot, Some(valid_info.item_name), replaced)
    };
    let offhand = take_off_blocked_offhand(state, &mut live_spec, &ms_ctx, &resolved_slot)?;
    let label = if body.unequip {
        "live unequip"
    } else {
        "live item equip"
    };
    validate_live_xml_with_pob(state, &live_spec, &ms_ctx, label)?;
    let taken_off: Vec<String> = replaced.into_iter().chain(offhand).collect();
    let replaced_item = (!taken_off.is_empty()).then(|| taken_off.join(" + "));

    let overview = finish_live_edit(
        state,
        live_guard,
        &clean_slug,
        &live_spec,
        body.milestone.as_deref(),
        json!({
            "slug": clean_slug,
            "kind": if body.unequip { "unequip" } else { "equip" },
            "slot": resolved_slot,
            "item_name": item_name,
            "replaced_item": replaced_item,
        }),
    )?;
    Ok(LiveEquipResponse {
        slug: clean_slug,
        slot: resolved_slot,
        item_name,
        replaced_item,
        overview,
    })
}

pub(crate) fn save_live_tree_sync(
    state: &AppState,
    slug: &str,
    body: LiveTreeRequest,
) -> Result<OverviewResponse, ApiError> {
    let live_guard = state.lock_live_writes();
    let (clean_slug, _, live_path, ms_ctx) = load_live_edit_target(state, slug)?;
    let res = state.resources();
    let mut candidate_spec =
        BuildSpec::from_file(&live_path).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    ms_ctx.strip_milestone_env_config(&mut candidate_spec.config);

    let dir = character_dir(&state.paths, &clean_slug)?;
    let pending_retry = state.companion.pending_tree_resync_for(&clean_slug);
    let planned = (body.toggle_node.is_some() || pending_retry.is_some())
        .then(|| load_optional_planned(&dir))
        .flatten();
    let confirmed_toggle_node = body
        .toggle_node
        .as_ref()
        .filter(|t| t.allocated && non_empty_trimmed(t.attribute.as_deref()).is_some())
        .map(|t| t.node_id);
    let full_tree_edit = body.toggle_node.is_none();
    let removed_toggle = body.toggle_node.as_ref().is_some_and(|t| !t.allocated);

    if let Some(toggle) = body.toggle_node {
        apply_live_tree_toggle(
            &mut candidate_spec,
            planned.as_ref(),
            &res.graph,
            LiveTreeToggleParams {
                node_id: toggle.node_id,
                allocated: toggle.allocated,
                pool: toggle.pool.as_deref(),
                attribute: toggle.attribute.as_deref(),
                variant_effect_id: toggle.variant_effect_id,
            },
        )
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    } else {
        apply_tree_save_payload(&mut candidate_spec, body.tree)?;
    }

    let (placed_retry_sids, retry_provisional) = if let Some(pending) = pending_retry {
        let logged: Vec<LoggedAllocation> = pending
            .passives
            .iter()
            .map(|p| LoggedAllocation {
                string_id: p.string_id.clone(),
                after_cursor: false,
            })
            .collect();
        let outcome = apply_logged_passive_allocations(
            &mut candidate_spec,
            planned.as_ref(),
            &res.graph,
            &ms_ctx,
            &logged,
        );
        (outcome.applied, outcome.provisional)
    } else {
        (Vec::new(), Vec::new())
    };

    let (_, validation) = validate_tree_inferred(&res.graph, &candidate_spec, &ms_ctx, false);
    if !validation.legal {
        let summary = validation
            .violations
            .first()
            .map(|v| v.message.clone())
            .unwrap_or_else(|| "Live passive tree failed 8-rule legality check".to_string());
        return Err(ApiError::TreeIllegal {
            message: summary,
            violations: validation.violations,
        });
    }

    validate_live_xml_with_pob(state, &candidate_spec, &ms_ctx, "live passive tree")?;
    if confirmed_toggle_node.is_some()
        || !retry_provisional.is_empty()
        || removed_toggle
        || full_tree_edit
    {
        let add_ids: Vec<u32> = confirmed_toggle_node.into_iter().collect();
        update_confirmed_attributes(
            state,
            &clean_slug,
            &add_ids,
            &retry_provisional,
            &candidate_spec,
            &res.graph,
        )?;
    }
    if !placed_retry_sids.is_empty() {
        state
            .companion
            .remove_placed_tree_resync_passives(&clean_slug, &placed_retry_sids);
    }
    finish_live_edit(
        state,
        live_guard,
        &clean_slug,
        &candidate_spec,
        body.milestone.as_deref(),
        json!({ "slug": clean_slug, "kind": "tree" }),
    )
}

pub(crate) fn update_live_skills_sync(
    state: &AppState,
    slug: &str,
    body: LiveSkillsRequest,
) -> Result<OverviewResponse, ApiError> {
    let live_guard = state.lock_live_writes();
    let (clean_slug, profile, live_path, ms_ctx) = load_live_edit_target(state, slug)?;
    let live_milestone = profile.current_milestone.clone();
    let res = state.resources();
    let step_ms = match &body.action {
        LiveSkillAction::ApplyRoadmapStep {
            step_id, milestone, ..
        } => non_empty_trimmed(milestone.as_deref())
            .or_else(|| step_id.trim().split(':').next())
            .filter(|m| res.milestones.get(m).is_ok())
            .unwrap_or(live_milestone.as_str()),
        _ => live_milestone.as_str(),
    };
    let ms_profile = res
        .milestones
        .get(step_ms)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;

    let planned_path = character_dir(&state.paths, &clean_slug)?.join("spec.toml");
    let planned_ms_spec = planned_path
        .is_file()
        .then(|| {
            resolve_ui_milestone_spec(
                &state.paths,
                &res,
                &profile,
                &planned_path,
                "planned",
                step_ms,
            )
            .ok()
            .map(|r| r.spec)
        })
        .flatten();

    let mut candidate_spec =
        BuildSpec::from_file(&live_path).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    ms_ctx.strip_milestone_env_config(&mut candidate_spec.config);
    {
        let db = res.db_pool.checkout()?;
        apply_live_skill_action(
            &mut candidate_spec,
            planned_ms_spec.as_ref(),
            ms_profile,
            &db,
            body.action,
        )
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    }

    validate_live_xml_with_pob(state, &candidate_spec, &ms_ctx, "live skill update")?;
    finish_live_edit(
        state,
        live_guard,
        &clean_slug,
        &candidate_spec,
        body.milestone.as_deref(),
        json!({ "slug": clean_slug, "kind": "skills" }),
    )
}
