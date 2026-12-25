use anyhow::Context;
use serde_json::json;

use crate::buildspec::{BuildSpec, buildspec_to_xml};
use crate::character::validate::non_empty_trimmed;
use crate::character::{
    apply_live_equip_mutation, apply_live_unequip_mutation, resolve_equip_slot,
};
use crate::copilot::normalize_raw_item_text;
use crate::pob::WorkerError;

use super::api::{ApiError, AppState, compute_overview_sync, lock_scan_supervisor};
use super::live_ops::LiveEdit;
use super::live_routes::{LiveEquipRequest, LiveEquipResponse, SavedLiveItem};

/// Takes off the off-hand when PoB2 no longer allows it beside the main hand just changed in
/// `slot` (a quiver without a bow, a shield with one), and returns its name.
fn take_off_blocked_offhand(
    state: &AppState,
    edit: &LiveEdit<'_>,
    spec: &mut BuildSpec,
    slot: &str,
) -> Result<Option<String>, ApiError> {
    let Some((_, set)) = slot
        .split_at_checked("Weapon 1".len())
        .filter(|(hand, _)| hand.eq_ignore_ascii_case("Weapon 1"))
    else {
        return Ok(None);
    };
    let offhand = format!("Weapon 2{set}");
    let xml =
        buildspec_to_xml(spec, &edit.ms_ctx).context("failed to render XML for off-hand check")?;
    let loaded = lock_scan_supervisor(state)?.ensure_loaded_xml(&xml);
    let blocked = matches!(
        &loaded,
        Err(WorkerError::AppliedStateMismatch { report, .. })
            if report.unequipped_items.iter().any(|u| u.slot.eq_ignore_ascii_case(&offhand))
    );
    if !blocked {
        return Ok(None);
    }
    apply_live_unequip_mutation(spec, &offhand).map_err(ApiError::bad_request)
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
    let edit = LiveEdit::open(state, slug)?;
    let mut live_spec = edit.read_spec()?;

    let (slot, item_name, replaced) = if body.unequip {
        let slot = non_empty_trimmed(body.slot.as_deref())
            .ok_or_else(|| ApiError::BadRequest("slot is required when unequip=true".to_string()))?
            .to_string();
        let removed =
            apply_live_unequip_mutation(&mut live_spec, &slot).map_err(ApiError::bad_request)?;
        (slot, None, removed)
    } else {
        let raw_in = non_empty_trimmed(body.raw_text.as_deref()).ok_or_else(|| {
            ApiError::BadRequest("raw_text is required when equipping a live item".to_string())
        })?;
        let normalized = normalize_raw_item_text(raw_in).map_err(ApiError::bad_request)?;
        let valid_info = edit.valid_slots(&live_spec, &normalized, "slot resolution")?;
        let slot = resolve_equip_slot(&live_spec, &valid_info, body.slot.as_deref(), &normalized)
            .map_err(ApiError::bad_request)?;
        let replaced = apply_live_equip_mutation(&mut live_spec, &normalized, &slot)
            .map_err(ApiError::bad_request)?;
        (slot, Some(valid_info.item_name), replaced)
    };
    let offhand = take_off_blocked_offhand(state, &edit, &mut live_spec, &slot)?;
    let (kind, label) = if body.unequip {
        ("unequip", "live unequip")
    } else {
        ("equip", "live item equip")
    };
    edit.validate(&live_spec, label)?;
    let taken_off: Vec<String> = replaced.into_iter().chain(offhand).collect();
    let replaced_item = (!taken_off.is_empty()).then(|| taken_off.join(" + "));

    let slug = edit.publish(
        &live_spec,
        json!({
            "kind": kind,
            "slot": slot,
            "item_name": item_name,
            "replaced_item": replaced_item,
        }),
    )?;
    Ok(SavedLiveItem {
        slug,
        slot,
        item_name,
        replaced_item,
    })
}
