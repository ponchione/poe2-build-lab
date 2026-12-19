use std::sync::Arc;

use anyhow::Context;
use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::buildspec::{BuildSpec, buildspec_to_xml};
use crate::character::{get_active_character, live_spec_file_path, live_spec_path};
use crate::copilot::{
    ClipboardInsight, ClipboardPayload, GemKind, build_gem_insight, build_socketable_insight,
    build_tablet_insight, build_uncut_gem_insight, build_waystone_insight,
    classify_clipboard_payload, evaluate_cut_gem_clipboard, evaluate_socketable_with_session,
    evaluate_uncut_gem_clipboard, evaluate_waystone_with_supervisor, parse_cut_gem_text,
    parse_precursor_tablet,
};

use super::api::{
    ApiError, AppState, ItemEvalUiResponse, api_error_message, evaluate_and_record_item_sync,
    lock_ready_supervisor, resolve_char_profile_and_spec_path, resolve_ui_milestone_spec,
};
use super::companion::CompanionState;
use super::companion_hud::build_clipboard_insight_hud_toast;

/// Record a [`ClipboardInsight`] into recent companion history and broadcast SSE `clipboard_insight`.
pub fn record_clipboard_insight(companion: &CompanionState, insight: ClipboardInsight) {
    if let Ok(mut guard) = companion.inner.lock() {
        guard.push_clipboard_insight(insight.clone());
    }
    companion.broadcast_json("clipboard_insight", &insight);
}

/// Request payload for `POST /api/characters/{slug}/clipboard-inspect`.
#[derive(Debug, Deserialize)]
pub struct ClipboardInspectRequest {
    pub raw_text: String,
    #[serde(default)]
    pub slot: Option<String>,
    #[serde(default)]
    pub milestone: Option<String>,
    #[serde(default)]
    pub spec_source: Option<String>,
}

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
    milestone_override: Option<&str>,
    spec_source_override: Option<&str>,
) -> Result<ClipboardInsight, ApiError> {
    let (clean_slug, profile, planned_spec_path, _) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "planned")?;
    let effective_milestone = milestone_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    let res = state.resources();
    let resolved_planned = resolve_ui_milestone_spec(
        &state.paths,
        &res,
        &profile,
        &planned_spec_path,
        "planned",
        &effective_milestone,
    )?;
    let live_file = live_spec_file_path(&state.paths, &clean_slug).ok();
    let live_spec = live_file
        .as_deref()
        .filter(|p| p.is_file())
        .and_then(|p| BuildSpec::from_file(p).ok());

    let use_planned = spec_source_override
        .map(str::trim)
        .is_some_and(|s| s.eq_ignore_ascii_case("planned"));
    let (build_input, eval_ms) = if use_planned || live_spec.is_none() {
        let xml = buildspec_to_xml(&resolved_planned.spec, &resolved_planned.milestone_context)
            .context("failed to render planned Act Split XML for clipboard insight")?;
        (xml, Some(effective_milestone.as_str()))
    } else {
        let target_path = live_spec_path(&state.paths, &profile)?;
        (
            target_path.display().to_string(),
            Some(effective_milestone.as_str()),
        )
    };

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
            let report =
                evaluate_uncut_gem_clipboard(&db, &resolved_planned.spec, live_spec.as_ref(), &raw);
            Ok(build_uncut_gem_insight(
                Some(clean_slug),
                Some(effective_milestone),
                report,
            ))
        }
        ClipboardPayload::Gem(raw) => {
            let db = res.db_pool.checkout()?;
            let parsed_preview = parse_cut_gem_text(&raw);
            let report = if parsed_preview.gem_kind == GemKind::Support {
                let mut sup = lock_ready_supervisor(state)?;
                evaluate_cut_gem_clipboard(
                    &state.paths,
                    &db,
                    &resolved_planned.spec,
                    live_spec.as_ref(),
                    &raw,
                    Some((&mut sup, &build_input, eval_ms)),
                )
            } else {
                evaluate_cut_gem_clipboard(
                    &state.paths,
                    &db,
                    &resolved_planned.spec,
                    live_spec.as_ref(),
                    &raw,
                    None,
                )
            };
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

/// Process a non-gear PoE 2 clipboard payload captured by the live Companion watcher, updating
/// recent insights and broadcasting SSE `clipboard_insight` without polluting `last_error`.
pub fn handle_companion_clipboard_insight(state: &AppState, payload: ClipboardPayload) {
    if let ClipboardPayload::PrecursorTablet(raw) = payload {
        let slug = get_active_character(&state.paths).ok().flatten();
        let report = parse_precursor_tablet(&raw);
        let insight = build_tablet_insight(slug, None, report);
        state.companion.clear_clipboard_warning();
        state.companion.set_last_error(None);
        info!(target: "poe2lab::companion", kind = "precursor_tablet", headline = %insight.headline, "summarized clipboard tablet");
        state
            .companion
            .dispatch_hud_toast(build_clipboard_insight_hud_toast(&insight));
        record_clipboard_insight(&state.companion, insight);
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

    match evaluate_clipboard_insight_sync(state, &slug, payload, None, None) {
        Ok(insight) => {
            state.companion.clear_clipboard_warning();
            state.companion.set_last_error(None);
            info!(
                target: "poe2lab::companion",
                slug = %slug,
                kind = %insight.kind,
                severity = insight.severity.as_str(),
                headline = %insight.headline,
                "evaluated clipboard insight"
            );
            state
                .companion
                .dispatch_hud_toast(build_clipboard_insight_hud_toast(&insight));
            record_clipboard_insight(&state.companion, insight);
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
    let state_cloned = Arc::clone(&state);
    let resp = tokio::task::spawn_blocking(move || -> Result<ClipboardInspectResponse, ApiError> {
        let payload = classify_clipboard_payload(None, &body.raw_text);
        match payload {
            ClipboardPayload::Poe2Item(item_text) => {
                let eval = evaluate_and_record_item_sync(
                    &state_cloned,
                    &slug,
                    &item_text,
                    body.slot.as_deref(),
                    body.milestone.as_deref(),
                    body.spec_source.as_deref(),
                )?;
                Ok(ClipboardInspectResponse::Item {
                    item_eval: Box::new(eval),
                })
            }
            ClipboardPayload::Waystone(_)
            | ClipboardPayload::PrecursorTablet(_)
            | ClipboardPayload::Gem(_)
            | ClipboardPayload::UncutGem(_)
            | ClipboardPayload::Socketable(_) => {
                let insight = evaluate_clipboard_insight_sync(
                    &state_cloned,
                    &slug,
                    payload,
                    body.milestone.as_deref(),
                    body.spec_source.as_deref(),
                )?;
                record_clipboard_insight(&state_cloned.companion, insight.clone());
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
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("clipboard-inspect task failed: {e}")))??;

    Ok(Json(resp))
}
