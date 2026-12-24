use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::Serialize;
use tracing::{info, warn};

use crate::buildspec::BuildSpec;
use crate::character::get_active_character;
use crate::copilot::{
    ClipboardInsight, ClipboardPayload, GemKind, build_gem_insight, build_socketable_insight,
    build_tablet_insight, build_uncut_gem_insight, build_waystone_insight,
    classify_clipboard_payload, evaluate_cut_gem_clipboard, evaluate_socketable_with_session,
    evaluate_uncut_gem_clipboard, evaluate_waystone_with_supervisor, parse_cut_gem_text,
    parse_precursor_tablet,
};

use super::api::{
    ApiError, AppState, ItemEvalRequest, ItemEvalUiResponse, api_error_message,
    evaluate_and_record_item_sync, lock_ready_supervisor, resolve_live_spec, resolve_planned_spec,
    resolve_ui_milestone_spec, run_blocking_json,
};
use super::companion_hud::{
    build_clipboard_insight_hud_toast, build_item_failed_hud_toast, build_live_equip_hud_toast,
};
use super::live_ops::equip_live_item_sync;
use super::live_routes::LiveEquipRequest;

/// Request payload for `POST /api/characters/{slug}/clipboard-inspect`.
pub type ClipboardInspectRequest = ItemEvalRequest;

/// Unified response payload for `POST /api/characters/{slug}/clipboard-inspect`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "result_kind", rename_all = "snake_case")]
pub enum ClipboardInspectResponse {
    Item { item_eval: Box<ItemEvalUiResponse> },
    Insight { insight: Box<ClipboardInsight> },
}

/// Save a worn item copied in Save Worn Gear mode to the live sheet and report the result in game.
pub(super) fn equip_scanned_item(state: &AppState, slug: &str, raw_text: String) {
    let req = LiveEquipRequest {
        raw_text: Some(raw_text),
        scan_order: Some(state.companion.scan_order()),
        ..Default::default()
    };
    match equip_live_item_sync(state, slug, req) {
        Ok(resp) => {
            state.companion.note_scanned_slot(&resp.slot);
            state.companion.clear_clipboard_warning();
            state.companion.set_last_error(None);
            state
                .companion
                .dispatch_hud_toast(build_live_equip_hud_toast(
                    resp.item_name.as_deref(),
                    &resp.slot,
                    resp.replaced_item.as_deref(),
                ));
            info!(target: "poe2lab::companion", slug = %slug, slot = %resp.slot, item = resp.item_name.as_deref().unwrap_or(""), "equipped clipboard item into live.toml");
        }
        Err(err) => {
            let msg = api_error_message(&err);
            warn!(slug = %slug, error = %msg, "companion clipboard live equip failed");
            state
                .companion
                .dispatch_hud_toast(build_item_failed_hud_toast("Item not saved", &msg));
            state.companion.set_last_error(Some(msg));
            state
                .companion
                .broadcast_json("companion_state", &state.companion.status_snapshot());
        }
    }
}

/// Evaluate a non-gear PoE 2 clipboard payload (Waystone, Precursor Tablet, Cut Gem, Uncut Gem,
/// or Socketable) against the given character profile.
pub fn evaluate_clipboard_insight_sync(
    state: &AppState,
    slug: &str,
    payload: ClipboardPayload,
) -> Result<ClipboardInsight, ApiError> {
    let (clean_slug, profile, live_path) = resolve_live_spec(state, slug)?;
    let effective_milestone = profile.current_milestone.clone();
    let res = state.resources();
    let live =
        BuildSpec::from_file(&live_path).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let planned = match resolve_planned_spec(&state.paths, &clean_slug) {
        Ok((_, _, planned_path)) => {
            resolve_ui_milestone_spec(
                &state.paths,
                &res,
                &profile,
                &planned_path,
                "planned",
                &effective_milestone,
            )?
            .spec
        }
        Err(ApiError::NotFound(_)) => live.clone(),
        Err(err) => return Err(err),
    };
    let live_spec = Some(live);
    let build_input = live_path.display().to_string();
    let eval_ms = Some(effective_milestone.as_str());

    match payload {
        ClipboardPayload::PrecursorTablet(raw) => {
            let report = parse_precursor_tablet(&raw);
            Ok(build_tablet_insight(
                Some(clean_slug),
                Some(effective_milestone),
                report,
            ))
        }
        ClipboardPayload::UncutGem(raw) => {
            let db = res.db_pool.checkout()?;
            let report = evaluate_uncut_gem_clipboard(&db, &planned, live_spec.as_ref(), &raw);
            Ok(build_uncut_gem_insight(
                Some(clean_slug),
                Some(effective_milestone),
                report,
            ))
        }
        ClipboardPayload::Gem(raw) => {
            let db = res.db_pool.checkout()?;
            let mut sup_guard = (parse_cut_gem_text(&raw).gem_kind == GemKind::Support)
                .then(|| lock_ready_supervisor(state))
                .transpose()?;
            let sup_ctx = sup_guard
                .as_deref_mut()
                .map(|sup| (sup, build_input.as_str(), eval_ms));
            let report = evaluate_cut_gem_clipboard(
                &state.paths,
                &db,
                &planned,
                live_spec.as_ref(),
                &raw,
                sup_ctx,
            );
            Ok(build_gem_insight(
                Some(clean_slug),
                Some(effective_milestone),
                report,
            ))
        }
        ClipboardPayload::Waystone(raw) => {
            let mut sup = lock_ready_supervisor(state)?;
            let report = evaluate_waystone_with_supervisor(
                &state.paths,
                &mut sup,
                &build_input,
                eval_ms,
                &raw,
            )
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
            Ok(build_waystone_insight(
                Some(clean_slug),
                Some(effective_milestone),
                report,
            ))
        }
        ClipboardPayload::Socketable(raw) => {
            let db = res.db_pool.checkout()?;
            let mut sup = lock_ready_supervisor(state)?;
            let mut session = state.item_eval_session.lock().map_err(|_| {
                ApiError::Internal(anyhow::anyhow!("item_eval_session mutex poisoned"))
            })?;
            let report = evaluate_socketable_with_session(
                &state.paths,
                &db,
                &mut sup,
                &mut session,
                &build_input,
                eval_ms,
                &raw,
            )
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
            Ok(build_socketable_insight(
                Some(clean_slug),
                Some(effective_milestone),
                report,
            ))
        }
        ClipboardPayload::Poe2Item(_)
        | ClipboardPayload::Pob2ShareCode { .. }
        | ClipboardPayload::Ignored => Err(ApiError::BadRequest(
            "payload is not a Waystone, Precursor Tablet, Gem, Uncut Gem, or Socketable"
                .to_string(),
        )),
    }
}

fn publish_companion_insight(state: &AppState, insight: ClipboardInsight) {
    state.companion.clear_clipboard_warning();
    state.companion.set_last_error(None);
    state
        .companion
        .dispatch_hud_toast(build_clipboard_insight_hud_toast(&insight));
    state
        .companion
        .broadcast_json("clipboard_insight", &insight);
}

/// Process a non-gear PoE 2 clipboard payload captured by the live Companion watcher, updating
/// recent insights and broadcasting SSE `clipboard_insight` without polluting `last_error`.
pub fn handle_companion_clipboard_insight(state: &AppState, payload: ClipboardPayload) {
    if let ClipboardPayload::PrecursorTablet(raw) = payload {
        let slug = get_active_character(&state.paths).ok().flatten();
        let insight = build_tablet_insight(slug, None, parse_precursor_tablet(&raw));
        info!(target: "poe2lab::companion", kind = "precursor_tablet", headline = %insight.headline, "summarized clipboard tablet");
        publish_companion_insight(state, insight);
        return;
    }

    let slug = match get_active_character(&state.paths) {
        Ok(Some(slug)) => slug,
        Ok(None) => {
            warn!(target: "poe2lab::companion", "ignored clipboard insight payload: no active character selected");
            return;
        }
        Err(err) => {
            warn!(target: "poe2lab::companion", error = %err, "failed to resolve active character for clipboard insight");
            return;
        }
    };

    match evaluate_clipboard_insight_sync(state, &slug, payload) {
        Ok(insight) => {
            info!(
                target: "poe2lab::companion",
                slug = %slug,
                kind = %insight.kind,
                severity = insight.severity.as_str(),
                headline = %insight.headline,
                "evaluated clipboard insight"
            );
            publish_companion_insight(state, insight);
        }
        Err(err) => {
            let msg = api_error_message(&err);
            warn!(slug = %slug, error = %msg, "companion clipboard insight evaluation failed");
        }
    }
}

/// `POST /api/characters/{slug}/clipboard-inspect` — Classify raw PoE 2 clipboard text and run
/// either gear `item-eval` or smart Waystone / Tablet / Gem / Uncut Gem / Socketable intelligence.
pub async fn post_clipboard_inspect(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<ClipboardInspectRequest>,
) -> Result<Json<ClipboardInspectResponse>, ApiError> {
    run_blocking_json("clipboard-inspect", move || {
        match classify_clipboard_payload(None, &body.raw_text) {
            ClipboardPayload::Poe2Item(item_text) => {
                let eval = evaluate_and_record_item_sync(
                    &state,
                    &slug,
                    &item_text,
                    body.slot.as_deref(),
                )?;
                Ok(ClipboardInspectResponse::Item {
                    item_eval: Box::new(eval),
                })
            }
            payload @ (ClipboardPayload::Waystone(_)
            | ClipboardPayload::PrecursorTablet(_)
            | ClipboardPayload::Gem(_)
            | ClipboardPayload::UncutGem(_)
            | ClipboardPayload::Socketable(_)) => {
                let insight = evaluate_clipboard_insight_sync(
                    &state,
                    &slug,
                    payload,
                )?;
                state.companion.broadcast_json("clipboard_insight", &insight);
                Ok(ClipboardInspectResponse::Insight {
                    insight: Box::new(insight),
                })
            }
            ClipboardPayload::Pob2ShareCode { preview, .. } => Err(ApiError::BadRequest(format!(
                "Detected PoB2 share code (Lv {} {} with {} passives); use Save Live Snapshot in Companion to import it.",
                preview.level, preview.class, preview.passive_count
            ))),
            ClipboardPayload::Ignored => Err(ApiError::BadRequest(
                "Clipboard text was not recognized as a PoE 2 equippable item, Waystone, Precursor Tablet, Gem, Uncut Gem, or Socketable."
                    .to_string(),
            )),
        }
    })
    .await
}
