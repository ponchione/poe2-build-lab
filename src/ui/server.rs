use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::Router;
use axum::http::StatusCode;
use axum::middleware;
use axum::response::IntoResponse;
use axum::routing::{get, patch, post};
use tokio::net::TcpListener;

#[path = "http_cache.rs"]
pub(crate) mod http_cache;

use self::http_cache::{
    WebStaticCache, api_no_cache_middleware, gzip_response_middleware, serve_game_asset,
    serve_tree_asset, serve_web_static,
};
use super::api::{
    AppState, get_characters, get_health, get_overview, get_search, get_synergy, get_tree_geometry,
    patch_character, post_active_character, post_character, post_death_log, post_eval_preview,
    post_export, post_item_eval, post_sensitivity, post_supports,
};
use super::companion::CompanionState;
use super::companion_clipboard::post_clipboard_inspect;
use super::companion_death::patch_death_log;
use super::companion_export::{get_death_screenshot, post_export_filter};
use super::companion_hud::post_companion_hud_test;
use super::companion_new_character::post_track_new_character;
use super::companion_quests::post_character_quests;
use super::companion_routes::{
    get_companion, get_events, get_upstream_status, post_companion, post_session_shutdown,
    post_snapshot_clipboard, post_upstream_apply, post_upstream_check,
};
use super::diagnostics::{get_diagnostics, get_logs, http_logging_middleware, post_client_log};
use super::hot_reload::start_hot_reload_watcher;
use super::live_routes::{
    post_live_attributes, post_live_equip, post_live_init, post_live_skills, post_live_tree,
    post_live_tree_resync, post_live_uptime,
};

/// Handle to a running loopback `poe2lab ui` HTTP server (`127.0.0.1:<port>`).
pub struct UiServerHandle {
    pub addr: SocketAddr,
    companion: Arc<CompanionState>,
    task: tokio::task::JoinHandle<Result<()>>,
}

impl UiServerHandle {
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Await natural server termination (for example, triggered via `POST /api/session/shutdown`)
    /// and join all companion background threads.
    pub async fn wait(self) -> Result<()> {
        self.task.await.context("UI server task panicked")??;
        let companion = self.companion;
        tokio::task::spawn_blocking(move || companion.join_background_threads())
            .await
            .context("companion background join task panicked")?;
        Ok(())
    }

    pub async fn shutdown(self) -> Result<()> {
        self.companion.request_shutdown();
        self.wait().await
    }
}

/// Construct the complete `axum::Router` for the §6.13 REST API + `web/` static workbench.
pub fn build_ui_router(state: Arc<AppState>, web_dir: PathBuf) -> Router {
    let api_router = Router::new()
        .route("/health", get(get_health))
        .route("/diagnostics", get(get_diagnostics))
        .route("/logs", get(get_logs))
        .route("/client-log", post(post_client_log))
        .route("/events", get(get_events))
        .route("/companion", get(get_companion).post(post_companion))
        .route("/companion/hud-test", post(post_companion_hud_test))
        .route("/companion/new-character", post(post_track_new_character))
        .route("/upstream/status", get(get_upstream_status))
        .route("/upstream/check", post(post_upstream_check))
        .route("/upstream/apply", post(post_upstream_apply))
        .route("/session/shutdown", post(post_session_shutdown))
        .route("/characters", get(get_characters).post(post_character))
        .route("/characters/active", post(post_active_character))
        .route("/characters/{slug}", patch(patch_character))
        .route("/tree/geometry", get(get_tree_geometry))
        .route("/characters/{slug}/overview", get(get_overview))
        .route("/characters/{slug}/eval-preview", post(post_eval_preview))
        .route("/characters/{slug}/live/init", post(post_live_init))
        .route("/characters/{slug}/live/equip", post(post_live_equip))
        .route("/characters/{slug}/live/uptime", post(post_live_uptime))
        .route("/characters/{slug}/live/tree", post(post_live_tree))
        .route(
            "/characters/{slug}/live/attributes",
            post(post_live_attributes),
        )
        .route(
            "/characters/{slug}/live/tree-resync",
            post(post_live_tree_resync),
        )
        .route("/characters/{slug}/live/skills", post(post_live_skills))
        .route(
            "/characters/{slug}/snapshot-clipboard",
            post(post_snapshot_clipboard),
        )
        .route("/characters/{slug}/item-eval", post(post_item_eval))
        .route(
            "/characters/{slug}/clipboard-inspect",
            post(post_clipboard_inspect),
        )
        .route("/characters/{slug}/supports", post(post_supports))
        .route("/characters/{slug}/sensitivity", post(post_sensitivity))
        .route("/characters/{slug}/export", post(post_export))
        .route("/characters/{slug}/export-filter", post(post_export_filter))
        .route("/characters/{slug}/quests", post(post_character_quests))
        .route("/characters/{slug}/deaths", post(post_death_log))
        .route(
            "/characters/{slug}/deaths/{death_id}",
            patch(patch_death_log),
        )
        .route(
            "/characters/{slug}/deaths/{death_id}/screenshot",
            get(get_death_screenshot),
        )
        .route("/search", get(get_search))
        .route("/synergy", get(get_synergy))
        .fallback(api_not_found)
        .layer(middleware::from_fn(api_no_cache_middleware));

    let tree_assets_router = Router::new()
        .fallback(get(serve_tree_asset))
        .with_state(Arc::clone(&state.tree_assets));
    let game_assets_router = Router::new()
        .fallback(get(serve_game_asset))
        .with_state(Arc::clone(&state.game_assets));
    let web_cache = if state.web_cache.dir == web_dir {
        Arc::clone(&state.web_cache)
    } else {
        Arc::new(WebStaticCache::new(web_dir))
    };
    let static_router = Router::new()
        .fallback(get(serve_web_static))
        .with_state(web_cache);

    Router::new()
        .nest("/api", api_router)
        .nest("/tree-assets", tree_assets_router)
        .nest("/game-assets", game_assets_router)
        .fallback_service(static_router)
        .layer(middleware::from_fn(gzip_response_middleware))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            http_logging_middleware,
        ))
        .with_state(state)
}

async fn api_not_found() -> impl IntoResponse {
    (
        StatusCode::NOT_FOUND,
        axum::Json(serde_json::json!({
            "error": "API endpoint not found",
            "code": "NOT_FOUND"
        })),
    )
}

/// Bind strictly to `127.0.0.1:<port>` (passing `port = 0` lets the OS pick an ephemeral port)
/// and spawn the `axum` server on the active Tokio runtime.
pub async fn spawn_ui_server(state: Arc<AppState>, port: u16) -> Result<UiServerHandle> {
    let web_dir = state.paths.web_dir();
    if !web_dir.is_dir() || !web_dir.join("index.html").is_file() {
        bail!(
            "frontend directory {} is missing index.html",
            web_dir.display()
        );
    }

    let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let listener = TcpListener::bind(bind_addr)
        .await
        .with_context(|| format!("failed to bind loopback HTTP server on {bind_addr}"))?;
    let local_addr = listener
        .local_addr()
        .context("failed to read bound socket address")?;

    let companion = Arc::clone(&state.companion);
    let mut shutdown_rx = companion.subscribe_shutdown();
    start_hot_reload_watcher(Arc::clone(&state));
    let app = build_ui_router(state, web_dir);

    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                if *shutdown_rx.borrow() {
                    return;
                }
                while shutdown_rx.changed().await.is_ok() {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
            })
            .await
            .context("axum UI server exited with error")?;
        Ok(())
    });

    Ok(UiServerHandle {
        addr: local_addr,
        companion,
        task,
    })
}

/// Probe `127.0.0.1:<port>/api/health` to check whether a `poe2lab ui` server is already listening.
pub fn probe_existing_ui_server(port: u16) -> bool {
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(250)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
    let req = format!(
        "GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = Vec::with_capacity(1024);
    if stream.take(8192).read_to_end(&mut buf).is_err() {
        return false;
    }
    is_valid_poe2lab_health_response(&buf)
}

fn is_valid_poe2lab_health_response(raw: &[u8]) -> bool {
    let Some(sep) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let Ok(head) = std::str::from_utf8(&raw[..sep]) else {
        return false;
    };
    let Some(status_line) = head.lines().next() else {
        return false;
    };
    if status_line.split_whitespace().nth(1) != Some("200") {
        return false;
    }
    let body = &raw[sep + 4..];
    serde_json::from_slice::<serde_json::Value>(body).is_ok_and(|val| {
        val.get("ok").and_then(serde_json::Value::as_bool) == Some(true)
            && val
                .get("pob2_rev")
                .and_then(serde_json::Value::as_str)
                .is_some()
            && val
                .get("skilltree_rev")
                .and_then(serde_json::Value::as_str)
                .is_some()
    })
}

/// Wait for Ctrl+C / SIGINT (or SIGTERM on Unix) to gracefully stop the UI server.
pub async fn wait_for_shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sigterm) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sigterm.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;
