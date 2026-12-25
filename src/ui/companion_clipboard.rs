use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::Serialize;
use tracing::{info, warn};

use crate::buildspec::BuildSpec;
use crate::character::get_active_character;
use crate::copilot::{
    ClipboardInsight, ClipboardInsightPayload, ClipboardPayload, GemKind, build_clipboard_insight,
    classify_clipboard_payload, evaluate_cut_gem_clipboard, evaluate_socketable_with_session,
    evaluate_uncut_gem_clipboard, evaluate_waystone_with_supervisor, parse_cut_gem_text,
    parse_precursor_tablet,
};

use super::api::{
    ApiError, AppState, ItemEvalRequest, ItemEvalUiResponse, lock_scan_supervisor,
    resolve_live_spec, resolve_planned_spec, resolve_ui_milestone_spec, run_blocking_json,
};
use super::companion_hud::build_clipboard_insight_hud_toast;
use super::item_scan::evaluate_and_record_item_sync;

/// Request payload for `POST /api/characters/{slug}/clipboard-inspect`.
pub type ClipboardInspectRequest = ItemEvalRequest;

/// Unified response payload for `POST /api/characters/{slug}/clipboard-inspect`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "result_kind", rename_all = "snake_case")]
pub enum ClipboardInspectResponse {
    Item { item_eval: Box<ItemEvalUiResponse> },
    Insight { insight: Box<ClipboardInsight> },
}

/// Evaluate a non-gear PoE 2 clipboard payload (Waystone, Precursor Tablet, Cut Gem, Uncut Gem,
/// or Socketable) against the given character profile.
pub fn evaluate_clipboard_insight_sync(
    state: &AppState,
    slug: &str,
    payload: ClipboardPayload,
) -> Result<ClipboardInsight, ApiError> {
    let (clean_slug, profile, live_path) = resolve_live_spec(state, slug)?;
    let milestone = profile.current_milestone.as_str();
    let res = state.resources();
    let live = BuildSpec::from_file(&live_path).map_err(ApiError::bad_request)?;
    let planned = match resolve_planned_spec(&state.paths, &clean_slug) {
        Ok((_, _, planned_path)) => {
            resolve_ui_milestone_spec(state, &res, &profile, &planned_path, "planned", milestone)?
                .spec
        }
        Err(ApiError::NotFound(_)) => live.clone(),
        Err(err) => return Err(err),
    };
    let build_input = live_path.display().to_string();

    let detail = match payload {
        ClipboardPayload::PrecursorTablet(raw) => {
            ClipboardInsightPayload::PrecursorTablet(parse_precursor_tablet(&raw))
        }
        ClipboardPayload::UncutGem(raw) => {
            let db = res.db_pool.checkout()?;
            let report = evaluate_uncut_gem_clipboard(&db, &planned, Some(&live), &raw);
            ClipboardInsightPayload::UncutGem(report)
        }
        ClipboardPayload::Gem(raw) => {
            let db = res.db_pool.checkout()?;
            let mut sup_guard = (parse_cut_gem_text(&raw).gem_kind == GemKind::Support)
                .then(|| lock_scan_supervisor(state))
                .transpose()?;
            let sup_ctx = sup_guard
                .as_deref_mut()
                .map(|sup| (sup, build_input.as_str(), Some(milestone)));
            let report =
                evaluate_cut_gem_clipboard(&state.paths, &db, &planned, Some(&live), &raw, sup_ctx);
            ClipboardInsightPayload::Gem(Box::new(report))
        }
        ClipboardPayload::Waystone(raw) => {
            let mut sup = lock_scan_supervisor(state)?;
            let report = evaluate_waystone_with_supervisor(
                &state.paths,
                &mut sup,
                &build_input,
                Some(milestone),
                &raw,
            )
            .map_err(ApiError::bad_request)?;
            ClipboardInsightPayload::Waystone(Box::new(report))
        }
        ClipboardPayload::Socketable(raw) => {
            let db = res.db_pool.checkout()?;
            let mut sup = lock_scan_supervisor(state)?;
            let mut session = state.lock_item_session()?;
            let report = evaluate_socketable_with_session(
                &state.paths,
                &db,
                &mut sup,
                &mut session,
                &build_input,
                Some(milestone),
                &raw,
            )
            .map_err(ApiError::bad_request)?;
            ClipboardInsightPayload::Socketable(Box::new(report))
        }
        ClipboardPayload::Poe2Item(_)
        | ClipboardPayload::Pob2ShareCode { .. }
        | ClipboardPayload::Ignored => {
            return Err(ApiError::BadRequest(
                "payload is not a Waystone, Precursor Tablet, Gem, Uncut Gem, or Socketable"
                    .to_string(),
            ));
        }
    };
    Ok(build_clipboard_insight(
        Some(clean_slug),
        Some(milestone.to_string()),
        detail,
    ))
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
        let insight = build_clipboard_insight(
            slug,
            None,
            ClipboardInsightPayload::PrecursorTablet(parse_precursor_tablet(&raw)),
        );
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
            let msg = err.message();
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
