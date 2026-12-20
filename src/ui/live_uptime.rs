use anyhow::Context;
use serde_json::json;

use crate::buildspec::{BuildSpec, buildspec_to_xml};
use crate::character::apply_live_uptime_claim;
use crate::guardrails::types::parse_charm_slot_index;

use super::api::{ApiError, AppState, OverviewResponse, lock_ready_supervisor};
use super::live_ops::{finish_live_edit, load_live_edit_target, validate_live_xml_with_pob};
use super::live_routes::LiveUptimeRequest;

pub(crate) fn set_live_uptime_sync(
    state: &AppState,
    slug: &str,
    body: LiveUptimeRequest,
) -> Result<OverviewResponse, ApiError> {
    let live_guard = state.lock_live_writes();
    let (clean_slug, profile, live_path, ms_ctx) = load_live_edit_target(state, slug)?;
    let mut live_spec =
        BuildSpec::from_file(&live_path).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    ms_ctx.strip_milestone_env_config(&mut live_spec.config);

    let min = state
        .resources()
        .guardrails
        .get(&profile.guardrail_profile)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?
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
                profile.guardrail_profile,
                min * 100.0
            )));
        }
    }

    if body.uptime.is_some()
        && let Some(charm_idx) = parse_charm_slot_index(&body.slot)
        && let Some(item_raw) = live_spec
            .items
            .iter()
            .find(|it| {
                it.slot
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(body.slot.trim()))
            })
            .map(|it| it.raw.clone())
    {
        let base_xml = buildspec_to_xml(&live_spec, &ms_ctx)
            .context("failed to render live XML before charm slot check")?;
        let charm_limit = {
            let mut sup = lock_ready_supervisor(state)?;
            sup.ensure_loaded_xml(&base_xml)
                .map_err(|e| ApiError::Internal(anyhow::anyhow!("PoB2 load failed: {e}")))?;
            sup.valid_slots(&item_raw)
                .map_err(|e| ApiError::BadRequest(format!("PoB2 failed to parse item: {e}")))?
                .charm_limit
        };
        if charm_idx > usize::from(charm_limit) {
            return Err(ApiError::BadRequest(format!(
                "{} is beyond your belt's {} charm {}",
                body.slot.trim(),
                charm_limit,
                if charm_limit == 1 { "slot" } else { "slots" }
            )));
        }
    }

    let item_name = apply_live_uptime_claim(&mut live_spec, &body.slot, body.uptime)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let canonical_slot = live_spec
        .items
        .iter()
        .find_map(|it| {
            it.slot
                .as_deref()
                .filter(|s| s.eq_ignore_ascii_case(body.slot.trim()))
                .map(str::to_string)
        })
        .unwrap_or_else(|| body.slot.trim().to_string());

    validate_live_xml_with_pob(state, &live_spec, &ms_ctx, "live uptime claim")?;
    finish_live_edit(
        state,
        live_guard,
        &clean_slug,
        &live_spec,
        body.milestone.as_deref(),
        json!({
            "slug": clean_slug,
            "kind": "uptime",
            "slot": canonical_slot,
            "item_name": item_name,
            "uptime": body.uptime,
        }),
    )
}
