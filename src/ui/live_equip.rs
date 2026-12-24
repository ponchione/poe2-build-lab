use anyhow::Context;
use serde_json::json;

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml};
use crate::character::validate::non_empty_trimmed;
use crate::character::{
    apply_live_equip_mutation, apply_live_unequip_mutation, resolve_equip_slot,
};
use crate::copilot::normalize_raw_item_text;
use crate::pob::WorkerError;

use super::api::{ApiError, AppState, compute_overview_sync, lock_scan_supervisor};
use super::live_ops::{load_live_edit_target, publish_live_edit, validate_live_xml_with_pob};
use super::live_routes::{LiveEquipRequest, LiveEquipResponse, SavedLiveItem};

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
    let loaded = lock_scan_supervisor(state)?.ensure_loaded_xml(&xml);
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

pub(crate) fn equip_live_item_sync(
    state: &AppState,
    slug: &str,
    body: LiveEquipRequest,
) -> Result<LiveEquipResponse, ApiError> {
    let saved = save_live_item_sync(state, slug, &body)?;
    let overview = compute_overview_sync(state, &saved.slug, body.milestone.as_deref())?;
    Ok(LiveEquipResponse { saved, overview })
}

/// Equips or takes off a live item without recomputing the overview.
pub(crate) fn save_live_item_sync(
    state: &AppState,
    slug: &str,
    body: &LiveEquipRequest,
) -> Result<SavedLiveItem, ApiError> {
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
            let mut sup = lock_scan_supervisor(state)?;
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

    publish_live_edit(
        state,
        live_guard,
        &clean_slug,
        &live_spec,
        json!({
            "slug": clean_slug,
            "kind": if body.unequip { "unequip" } else { "equip" },
            "slot": resolved_slot,
            "item_name": item_name,
            "replaced_item": replaced_item,
        }),
    )?;
    Ok(SavedLiveItem {
        slug: clean_slug,
        slot: resolved_slot,
        item_name,
        replaced_item,
    })
}
