use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tower_http::services::ServeDir;

use super::api::{
    AppState, get_characters, get_health, get_overview, get_search, get_synergy, get_tree_geometry,
    patch_character, post_active_character, post_character, post_death_log, post_eval_preview,
    post_export, post_item_eval, post_sensitivity, post_supports, post_tree_save,
};

/// Handle to a running loopback `poe2lab ui` HTTP server (`127.0.0.1:<port>`).
pub struct UiServerHandle {
    pub addr: SocketAddr,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<Result<()>>,
}

impl UiServerHandle {
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub async fn shutdown(mut self) -> Result<()> {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        self.task.await.context("UI server task panicked")??;
        Ok(())
    }
}

/// Construct the complete `axum::Router` for the §6.13 REST API + `web/` static workbench.
pub fn build_ui_router(state: Arc<AppState>, web_dir: PathBuf) -> Router {
    let api_router = Router::new()
        .route("/health", get(get_health))
        .route("/characters", get(get_characters).post(post_character))
        .route("/characters/active", post(post_active_character))
        .route("/characters/{slug}", patch(patch_character))
        .route("/tree/geometry", get(get_tree_geometry))
        .route("/characters/{slug}/overview", get(get_overview))
        .route("/characters/{slug}/eval-preview", post(post_eval_preview))
        .route("/characters/{slug}/tree/save", post(post_tree_save))
        .route("/characters/{slug}/item-eval", post(post_item_eval))
        .route("/characters/{slug}/supports", post(post_supports))
        .route("/characters/{slug}/sensitivity", post(post_sensitivity))
        .route("/characters/{slug}/export", post(post_export))
        .route("/characters/{slug}/deaths", post(post_death_log))
        .route("/search", get(get_search))
        .route("/synergy", get(get_synergy))
        .fallback(api_not_found);

    let tree_assets_dir = state.paths.skilltree_dir().join("assets");
    let tree_assets_service = ServeDir::new(tree_assets_dir);
    let static_service = ServeDir::new(web_dir);

    Router::new()
        .nest("/api", api_router)
        .nest_service("/tree-assets", tree_assets_service)
        .fallback_service(static_service)
        .layer(middleware::from_fn(normalize_static_mime_types))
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

async fn normalize_static_mime_types(req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let mut res = next.run(req).await;

    if path.starts_with("/api/") || path == "/api" {
        return res;
    }
    if !res.status().is_success() && res.status() != StatusCode::NOT_MODIFIED {
        return res;
    }

    let desired_ct = if path == "/" || path.ends_with(".html") {
        Some("text/html; charset=utf-8")
    } else if path.ends_with(".css") {
        Some("text/css; charset=utf-8")
    } else if path.ends_with(".js") || path.ends_with(".mjs") {
        Some("application/javascript; charset=utf-8")
    } else if path.ends_with(".json") {
        Some("application/json; charset=utf-8")
    } else if path.ends_with(".webp") {
        Some("image/webp")
    } else {
        None
    };

    if res.status().is_success()
        && let Some(ct) = desired_ct
    {
        res.headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
    }
    let cache_control = if path.starts_with("/tree-assets/") {
        HeaderValue::from_static("public, max-age=86400")
    } else {
        HeaderValue::from_static("no-cache")
    };
    res.headers_mut()
        .insert(header::CACHE_CONTROL, cache_control);
    res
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

    let app = build_ui_router(state, web_dir);
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await
            .context("axum UI server exited with error")?;
        Ok(())
    });

    Ok(UiServerHandle {
        addr: local_addr,
        shutdown_tx: Some(shutdown_tx),
        task,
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
