use serde_json::json;

use crate::buildspec::BuildSpec;
use crate::character::apply_live_uptime_claim;
use crate::guardrails::types::parse_charm_slot_index;

use super::api::{ApiError, AppState, OverviewResponse};
use super::live_ops::LiveEdit;
use super::live_routes::LiveUptimeRequest;

pub(crate) fn set_live_uptime_sync(
    state: &AppState,
    slug: &str,
    body: LiveUptimeRequest,
) -> Result<OverviewResponse, ApiError> {
    let edit = LiveEdit::open(state, slug)?;
    let mut live_spec = edit.read_spec()?;

    let min = state
        .resources()
        .guardrails
        .get(&edit.profile.guardrail_profile)
        .map_err(ApiError::bad_request)?
        .config
        .headline_min_uptime;

    if let Some(u) = body.uptime {
        if !u.is_finite() {
            return Err(ApiError::BadRequest(
                "Uptime must be a finite number".to_string(),
            ));
        }
        if u > 1.0 {
            return Err(ApiError::BadRequest(
                "Uptime cannot exceed 100%".to_string(),
            ));
        }
        if u < min {
            return Err(ApiError::BadRequest(format!(
                "Uptime {:.0}% is below the {} profile's {:.0}% headline threshold; leave it off",
                u * 100.0,
                edit.profile.guardrail_profile,
                min * 100.0
            )));
        }
    }

    let slot = body.slot.trim();
    let slot_item = |spec: &BuildSpec| {
        spec.items
            .iter()
            .find(|it| {
                it.slot
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(slot))
            })
            .cloned()
    };
    if body.uptime.is_some()
        && let Some(charm_idx) = parse_charm_slot_index(&body.slot)
        && let Some(item) = slot_item(&live_spec)
    {
        let charm_limit = edit
            .valid_slots(&live_spec, &item.raw, "charm slot check")?
            .charm_limit;
        if charm_idx > usize::from(charm_limit) {
            return Err(ApiError::BadRequest(format!(
                "{slot} is beyond your belt's {charm_limit} charm {}",
                if charm_limit == 1 { "slot" } else { "slots" }
            )));
        }
    }

    let item_name = apply_live_uptime_claim(&mut live_spec, &body.slot, body.uptime)
        .map_err(ApiError::bad_request)?;
    let canonical_slot = slot_item(&live_spec)
        .and_then(|it| it.slot)
        .unwrap_or_else(|| slot.to_string());

    edit.validate(&live_spec, "live uptime claim")?;
    let event = json!({
        "kind": "uptime",
        "slot": canonical_slot,
        "item_name": item_name,
        "uptime": body.uptime,
    });
    edit.finish(&live_spec, body.milestone.as_deref(), event)
}
