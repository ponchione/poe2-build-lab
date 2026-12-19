use anyhow::Context;
use serde_json::json;

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml};
use crate::character::{
    CharacterProfile, LiveInitMode, LiveSkillAction, LiveTreeToggleParams,
    apply_live_equip_mutation, apply_live_skill_action, apply_live_tree_toggle,
    apply_live_unequip_mutation, build_fresh_live_spec, build_from_planned_live_spec,
    character_dir, current_utc_iso8601, load_character, load_live_spec, resolve_equip_slot,
    save_character, validate_slug, write_live_spec_atomic,
};
use crate::copilot::normalize_raw_item_text;
use crate::pob::WorkerError;
use crate::tree::validate_tree_inferred;

use super::api::{
    ApiError, AppState, OverviewResponse, TreeSaveRequest, apply_tree_save_payload,
    compute_overview_sync, lock_ready_supervisor, resolve_char_profile_and_spec_path,
    resolve_ui_milestone_spec,
};
use super::live_routes::{
    LiveEquipRequest, LiveEquipResponse, LiveInitRequest, LiveSkillsRequest, LiveTreeRequest,
};

fn validate_live_xml_with_pob(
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

fn persist_live_spec(
    state: &AppState,
    slug: &str,
    profile: &mut CharacterProfile,
    spec: &BuildSpec,
) -> Result<(), ApiError> {
    let _guard = state.builds_gate.begin_internal_write();
    write_live_spec_atomic(&state.paths, slug, spec)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("{e:#}")))?;
    profile.updated_at = current_utc_iso8601();
    save_character(&state.paths, profile)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("{e:#}")))?;
    Ok(())
}

pub(crate) fn init_live_spec_sync(
    state: &AppState,
    slug: &str,
    body: LiveInitRequest,
) -> Result<OverviewResponse, ApiError> {
    let clean_slug =
        validate_slug(slug.trim()).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let dir = character_dir(&state.paths, &clean_slug)?;
    if !dir.join("character.toml").is_file() {
        return Err(ApiError::NotFound(format!(
            "character '{clean_slug}' not found"
        )));
    }
    let mut profile = load_character(&state.paths, &clean_slug)?;
    let effective_milestone = body
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    let res = state.resources();
    let ms_profile = res
        .milestones
        .get(&effective_milestone)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let ms_ctx = ms_profile.to_milestone_context();
    let planned_path = dir.join("spec.toml");

    let mut live_spec = match body.mode {
        LiveInitMode::Fresh => {
            let planned = planned_path
                .is_file()
                .then(|| BuildSpec::from_file(&planned_path).ok())
                .flatten();
            build_fresh_live_spec(&profile, planned.as_ref(), &effective_milestone)
                .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?
        }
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
                &effective_milestone,
            )?;
            build_from_planned_live_spec(&profile, &resolved.spec, ms_profile, &res.graph)
                .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?
        }
    };
    ms_ctx.strip_milestone_env_config(&mut live_spec.config);
    validate_live_xml_with_pob(state, &live_spec, &ms_ctx, "initialized live spec")?;
    persist_live_spec(state, &clean_slug, &mut profile, &live_spec)?;
    state.invalidate_character_caches(&clean_slug);
    state.companion.broadcast_json(
        "live_updated",
        &json!({
            "slug": clean_slug,
            "kind": "init",
            "mode": body.mode,
            "level": live_spec.character.level,
            "milestone": effective_milestone,
        }),
    );
    compute_overview_sync(state, &clean_slug, "live", Some(&effective_milestone))
}

pub(crate) fn equip_live_item_sync(
    state: &AppState,
    slug: &str,
    body: LiveEquipRequest,
) -> Result<LiveEquipResponse, ApiError> {
    let clean_slug =
        validate_slug(slug.trim()).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let dir = character_dir(&state.paths, &clean_slug)?;
    if !dir.join("character.toml").is_file() {
        return Err(ApiError::NotFound(format!(
            "character '{clean_slug}' not found"
        )));
    }
    let mut profile = load_character(&state.paths, &clean_slug)?;
    let effective_milestone = body
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    let res = state.resources();
    let ms_profile = res
        .milestones
        .get(&effective_milestone)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let ms_ctx = ms_profile.to_milestone_context();

    let (mut live_spec, auto_initialized) = match load_live_spec(&state.paths, &clean_slug)? {
        Some(spec) => (spec, false),
        None if body.unequip => {
            return Err(ApiError::NotFound(format!(
                "live spec not found for character '{clean_slug}'"
            )));
        }
        None => {
            let planned_path = dir.join("spec.toml");
            let planned = planned_path
                .is_file()
                .then(|| BuildSpec::from_file(&planned_path).ok())
                .flatten();
            let fresh = build_fresh_live_spec(&profile, planned.as_ref(), &effective_milestone)
                .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
            (fresh, true)
        }
    };
    ms_ctx.strip_milestone_env_config(&mut live_spec.config);

    let (resolved_slot, item_name, replaced_item) = if body.unequip {
        let slot = body
            .slot
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ApiError::BadRequest("slot is required when unequip=true".to_string()))?
            .to_string();
        let removed = apply_live_unequip_mutation(&mut live_spec, &slot)
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        validate_live_xml_with_pob(state, &live_spec, &ms_ctx, "live unequip")?;
        (slot, None, removed)
    } else {
        let raw_in = body
            .raw_text
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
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
        let slot = resolve_equip_slot(&live_spec, &valid_info, body.slot.as_deref())
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        let replaced = apply_live_equip_mutation(&mut live_spec, &normalized, &slot, &valid_info);
        validate_live_xml_with_pob(state, &live_spec, &ms_ctx, "live item equip")?;
        (slot, Some(valid_info.item_name), replaced)
    };

    persist_live_spec(state, &clean_slug, &mut profile, &live_spec)?;
    state.invalidate_character_caches(&clean_slug);
    state.companion.broadcast_json(
        "live_updated",
        &json!({
            "slug": clean_slug,
            "kind": if body.unequip { "unequip" } else { "equip" },
            "slot": resolved_slot,
            "item_name": item_name,
            "replaced_item": replaced_item,
            "auto_initialized": auto_initialized,
        }),
    );
    let overview = compute_overview_sync(state, &clean_slug, "live", Some(&effective_milestone))?;
    Ok(LiveEquipResponse {
        slug: clean_slug,
        slot: resolved_slot,
        item_name,
        replaced_item,
        auto_initialized,
        overview,
    })
}

pub(crate) fn save_live_tree_sync(
    state: &AppState,
    slug: &str,
    body: LiveTreeRequest,
) -> Result<OverviewResponse, ApiError> {
    let (clean_slug, mut profile, live_path, _) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "live")?;
    let effective_milestone = body
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    let res = state.resources();
    let ms_profile = res
        .milestones
        .get(&effective_milestone)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let ms_ctx = ms_profile.to_milestone_context();

    let mut candidate_spec =
        BuildSpec::from_file(&live_path).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    ms_ctx.strip_milestone_env_config(&mut candidate_spec.config);

    if let Some(toggle) = body.toggle_node {
        let planned_path = character_dir(&state.paths, &clean_slug)?.join("spec.toml");
        let planned = planned_path
            .is_file()
            .then(|| BuildSpec::from_file(&planned_path).ok())
            .flatten();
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
        let tree_req = TreeSaveRequest {
            set0: body.set0.unwrap_or_default(),
            ascendancy: body.ascendancy.unwrap_or_default(),
            weapon_set_1: body.weapon_set_1.unwrap_or_default(),
            weapon_set_2: body.weapon_set_2.unwrap_or_default(),
            weapon_set_3: body.weapon_set_3.unwrap_or_default(),
            attributes: body.attributes,
            variants: body.variants.unwrap_or_default(),
            milestone: Some(effective_milestone.clone()),
            spec_source: Some("live".to_string()),
            auto_install: false,
        };
        apply_tree_save_payload(&mut candidate_spec, tree_req)?;
    }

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
    persist_live_spec(state, &clean_slug, &mut profile, &candidate_spec)?;
    state.invalidate_character_caches(&clean_slug);
    state.companion.broadcast_json(
        "live_updated",
        &json!({ "slug": clean_slug, "kind": "tree" }),
    );
    compute_overview_sync(state, &clean_slug, "live", Some(&effective_milestone))
}

pub(crate) fn update_live_skills_sync(
    state: &AppState,
    slug: &str,
    body: LiveSkillsRequest,
) -> Result<OverviewResponse, ApiError> {
    let (clean_slug, mut profile, live_path, _) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "live")?;
    let effective_milestone = body
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    let res = state.resources();
    let step_ms = match &body.action {
        LiveSkillAction::ApplyRoadmapStep {
            step_id, milestone, ..
        } => milestone
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| step_id.trim().split(':').next())
            .filter(|m| res.milestones.get(m).is_ok())
            .unwrap_or(effective_milestone.as_str()),
        _ => effective_milestone.as_str(),
    };
    let ms_profile = res
        .milestones
        .get(step_ms)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let env_ms_profile = res
        .milestones
        .get(&effective_milestone)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let ms_ctx = env_ms_profile.to_milestone_context();

    let planned_path = character_dir(&state.paths, &clean_slug)?.join("spec.toml");
    let planned_ms_spec = if planned_path.is_file() {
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
    } else {
        None
    };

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
    persist_live_spec(state, &clean_slug, &mut profile, &candidate_spec)?;
    state.invalidate_character_caches(&clean_slug);
    state.companion.broadcast_json(
        "live_updated",
        &json!({ "slug": clean_slug, "kind": "skills" }),
    );
    compute_overview_sync(state, &clean_slug, "live", Some(&effective_milestone))
}
