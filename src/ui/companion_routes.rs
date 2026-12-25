use std::convert::Infallible;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_core::Stream;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};

use crate::buildspec::BuildSpec;
use crate::character::{SaveSnapshotOptions, SaveSnapshotReport, save_snapshot_with_supervisor};

use super::api::{
    ApiError, AppState, ensure_character_exists, lock_ready_supervisor, run_blocking_json,
};
use super::companion::{CompanionSseEvent, CompanionState, CompanionStatus};
use super::live_attributes::{replace_confirmed_attributes, share_code_or_pending};
use super::upstream::{UpstreamStatus, trigger_upstream_run};

/// Request payload for `POST /api/companion`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct UpdateCompanionRequest {
    pub watch_enabled: Option<bool>,
    pub auto_install_build: Option<bool>,
    pub client_log_enabled: Option<bool>,
    pub hud_overlay_enabled: Option<bool>,
    pub audio_cues_enabled: Option<bool>,
    pub hud_corner: Option<String>,
    pub clear_pending_share_code: Option<bool>,
    pub dismiss_pending_new_character: Option<bool>,
}

/// Request payload for `POST /api/characters/{slug}/snapshot-clipboard`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SnapshotClipboardRequest {
    pub code: Option<String>,
    pub note: Option<String>,
}

const SSE_KEEPALIVE_SECS: u64 = 15;

type NextSseEvent = Option<(
    Event,
    broadcast::Receiver<CompanionSseEvent>,
    watch::Receiver<bool>,
)>;

/// SSE [`Stream`] emitting an immediate `companion_state` frame followed by live broadcast events.
pub struct CompanionEventStream {
    initial: Option<Event>,
    companion: Arc<CompanionState>,
    next: Option<Pin<Box<dyn Future<Output = NextSseEvent> + Send>>>,
}

fn companion_state_event(companion: &CompanionState) -> Event {
    let data =
        serde_json::to_string(&companion.status_snapshot()).unwrap_or_else(|_| "{}".to_string());
    Event::default().event("companion_state").data(data)
}

/// Waits for the next broadcast, or `None` once the companion shuts down.
async fn next_sse_event(
    companion: Arc<CompanionState>,
    mut rx: broadcast::Receiver<CompanionSseEvent>,
    mut shutdown: watch::Receiver<bool>,
) -> NextSseEvent {
    let event = tokio::select! {
        biased;
        _ = shutdown.wait_for(|stop| *stop) => return None,
        received = rx.recv() => match received {
            Ok(msg) => Event::default().event(msg.event).data(msg.data),
            Err(broadcast::error::RecvError::Lagged(_)) => companion_state_event(&companion),
            Err(broadcast::error::RecvError::Closed) => return None,
        }
    };
    Some((event, rx, shutdown))
}

impl CompanionEventStream {
    pub fn subscribe(companion: &Arc<CompanionState>) -> Self {
        let rx = companion.subscribe_events();
        let shutdown = companion.subscribe_shutdown();
        Self {
            initial: Some(companion_state_event(companion)),
            companion: Arc::clone(companion),
            next: Some(Box::pin(next_sse_event(
                Arc::clone(companion),
                rx,
                shutdown,
            ))),
        }
    }
}

impl Stream for CompanionEventStream {
    type Item = Result<Event, Infallible>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if let Some(event) = this.initial.take() {
            return Poll::Ready(Some(Ok(event)));
        }
        let Some(next) = this.next.as_mut() else {
            return Poll::Ready(None);
        };
        let received = ready!(next.as_mut().poll(cx));
        this.next = None;
        Poll::Ready(received.map(|(event, rx, shutdown)| {
            let companion = Arc::clone(&this.companion);
            this.next = Some(Box::pin(next_sse_event(companion, rx, shutdown)));
            Ok(event)
        }))
    }
}

/// `GET /api/events` — Server-Sent Events stream emitting `companion_state` immediately plus live events.
pub async fn get_events(
    State(state): State<Arc<AppState>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let stream = CompanionEventStream::subscribe(&state.companion);
    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(SSE_KEEPALIVE_SECS))
            .text("keepalive"),
    )
}

/// `GET /api/companion` — Current companion runtime status, zone, pending alerts, and upstream status.
pub async fn get_companion(State(state): State<Arc<AppState>>) -> Json<CompanionStatus> {
    Json(state.companion.status_snapshot())
}

/// `POST /api/companion` — Toggle watcher/auto-install/client-log or clear pending alerts.
pub async fn post_companion(
    State(state): State<Arc<AppState>>,
    Json(body): Json<UpdateCompanionRequest>,
) -> Json<CompanionStatus> {
    Json(state.companion.apply_update(&body))
}

/// `POST /api/characters/{slug}/snapshot-clipboard` — Validate and save a PoB2 share code as `live.toml`.
pub async fn post_snapshot_clipboard(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<SnapshotClipboardRequest>,
) -> Result<Json<SaveSnapshotReport>, ApiError> {
    run_blocking_json("snapshot-clipboard", move || {
        let (clean_slug, _) = ensure_character_exists(&state.paths, &slug)?;
        let code = share_code_or_pending(&state, body.code.as_deref())?;
        let opts = SaveSnapshotOptions {
            char_slug: Some(clean_slug.clone()),
            from: None,
            raw_text: Some(code),
            clipboard: false,
            note: body.note,
        };
        let mut saved = {
            let mut sup = lock_ready_supervisor(&state)?;
            let _guard = state.builds_gate.begin_internal_write();
            save_snapshot_with_supervisor(&state.paths, &mut sup, &opts)
                .map_err(ApiError::bad_request)?
        };
        if let Ok(live) = BuildSpec::from_file(Path::new(&saved.live_spec_path)) {
            saved.character =
                replace_confirmed_attributes(&state, &clean_slug, &live, &state.resources().graph)?;
        }
        state.companion.clear_tree_resync_for(&clean_slug);
        state.companion.set_pending_share_code(None);
        state.invalidate_character_caches(&clean_slug);
        state.companion.broadcast_json(
            "live_updated",
            &json!({ "slug": clean_slug, "kind": "snapshot" }),
        );
        state.companion.broadcast_status();
        Ok(saved)
    })
    .await
}

/// `GET /api/upstream/status` — Current upstream PoB2/skilltree check and qualification status.
pub async fn get_upstream_status(State(state): State<Arc<AppState>>) -> Json<UpstreamStatus> {
    Json(state.companion.upstream().status())
}

/// `POST /api/upstream/check` — Trigger non-blocking `scripts/bump-upstream.sh` dry-run qualification.
pub async fn post_upstream_check(State(state): State<Arc<AppState>>) -> Json<UpstreamStatus> {
    Json(trigger_upstream_run(state, false))
}

/// `POST /api/upstream/apply` — Trigger non-blocking `scripts/bump-upstream.sh --apply` and hot-reload.
pub async fn post_upstream_apply(State(state): State<Arc<AppState>>) -> Json<UpstreamStatus> {
    Json(trigger_upstream_run(state, true))
}

/// `POST /api/session/shutdown` — Trigger graceful shutdown of companion threads, HTTP server, and worker.
pub async fn post_session_shutdown(State(state): State<Arc<AppState>>) -> Json<Value> {
    state.companion.request_shutdown();
    Json(json!({ "shutting_down": true }))
}
