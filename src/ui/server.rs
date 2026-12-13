use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use axum::Router;
use axum::http::StatusCode;
use axum::middleware;
use axum::response::IntoResponse;
use axum::routing::{get, patch, post};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

#[path = "http_cache.rs"]
pub(crate) mod http_cache;

use self::http_cache::{
    TreeAssetsState, gzip_response_middleware, serve_tree_asset, serve_web_static,
};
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

    let tree_assets_state = Arc::new(TreeAssetsState::new(
        state.paths.skilltree_dir().join("assets"),
    ));
    let tree_assets_router = Router::new()
        .fallback(get(serve_tree_asset))
        .with_state(tree_assets_state);
    let static_router = Router::new()
        .fallback(get(serve_web_static))
        .with_state(Arc::new(web_dir));

    Router::new()
        .nest("/api", api_router)
        .nest("/tree-assets", tree_assets_router)
        .fallback_service(static_router)
        .layer(middleware::from_fn(gzip_response_middleware))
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

#[cfg(test)]
mod tests {
    use super::http_cache::{
        TreeAssetsState, gzip_response_middleware, serve_tree_asset, serve_web_static,
    };
    use super::*;
    use flate2::read::GzDecoder;
    use std::collections::BTreeMap;
    use std::io::Read;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    async fn raw_get(
        addr: SocketAddr,
        path: &str,
        extra_headers: &[(&str, &str)],
    ) -> (u16, BTreeMap<String, String>, Vec<u8>) {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let mut req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
        for (k, v) in extra_headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        let sep = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = std::str::from_utf8(&buf[..sep]).unwrap();
        let mut lines = head.lines();
        let status = lines
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let mut headers = BTreeMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        (status, headers, buf[sep + 4..].to_vec())
    }

    #[tokio::test]
    async fn tree_assets_and_static_serve_etag_304_and_gzip() {
        let dir = tempfile::TempDir::new().unwrap();
        let assets_dir = dir.path().join("assets");
        let web_dir = dir.path().join("web");
        std::fs::create_dir_all(&assets_dir).unwrap();
        std::fs::create_dir_all(&web_dir).unwrap();

        let big_json = format!(
            "{{\"frames\":{{\"k\":{{\"x\":0}},\"pad\":\"{}\"}}}}",
            "a".repeat(1024)
        );
        std::fs::write(assets_dir.join("frame.json"), &big_json).unwrap();
        std::fs::write(assets_dir.join("skills.webp"), b"RIFF0000WEBP").unwrap();
        let big_js = format!("export const data = '{}';\n", "x".repeat(1024));
        std::fs::write(web_dir.join("app.js"), &big_js).unwrap();
        std::fs::write(web_dir.join("tiny.js"), "export const x = 1;").unwrap();

        let router = Router::new()
            .nest(
                "/tree-assets",
                Router::new()
                    .fallback(get(serve_tree_asset))
                    .with_state(Arc::new(TreeAssetsState::new(assets_dir))),
            )
            .fallback_service(
                Router::new()
                    .fallback(get(serve_web_static))
                    .with_state(Arc::new(web_dir)),
            )
            .layer(middleware::from_fn(gzip_response_middleware));

        let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let (st, hdrs, body) = raw_get(
            addr,
            "/tree-assets/frame.json",
            &[("Accept-Encoding", "gzip, deflate")],
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(
            hdrs.get("content-encoding").map(String::as_str),
            Some("gzip")
        );
        assert_eq!(
            hdrs.get("cache-control").map(String::as_str),
            Some("public, max-age=86400")
        );
        let etag = hdrs["etag"].clone();
        let mut decoded = String::new();
        GzDecoder::new(&body[..])
            .read_to_string(&mut decoded)
            .unwrap();
        assert_eq!(decoded, big_json);

        let (st304, _, body304) =
            raw_get(addr, "/tree-assets/frame.json", &[("If-None-Match", &etag)]).await;
        assert_eq!(st304, 304);
        assert!(body304.is_empty());

        let (st_webp, hdrs_webp, body_webp) = raw_get(
            addr,
            "/tree-assets/skills.webp",
            &[("Accept-Encoding", "gzip")],
        )
        .await;
        assert_eq!(st_webp, 200);
        assert!(!hdrs_webp.contains_key("content-encoding"));
        assert_eq!(
            hdrs_webp.get("content-type").map(String::as_str),
            Some("image/webp")
        );
        assert_eq!(body_webp, b"RIFF0000WEBP");

        let (st_js, hdrs_js, body_js) =
            raw_get(addr, "/app.js", &[("Accept-Encoding", "gzip")]).await;
        assert_eq!(st_js, 200);
        assert_eq!(
            hdrs_js.get("cache-control").map(String::as_str),
            Some("no-cache")
        );
        assert_eq!(
            hdrs_js.get("content-encoding").map(String::as_str),
            Some("gzip")
        );
        let mut js_decoded = String::new();
        GzDecoder::new(&body_js[..])
            .read_to_string(&mut js_decoded)
            .unwrap();
        assert_eq!(js_decoded, big_js);
        let js_etag = hdrs_js["etag"].clone();

        let (st_js_304, hdrs_js_304, _) =
            raw_get(addr, "/app.js", &[("If-None-Match", &js_etag)]).await;
        assert_eq!(st_js_304, 304);
        assert_eq!(
            hdrs_js_304.get("cache-control").map(String::as_str),
            Some("no-cache")
        );

        let (st_tiny, hdrs_tiny, _) =
            raw_get(addr, "/tiny.js", &[("Accept-Encoding", "gzip")]).await;
        assert_eq!(st_tiny, 200);
        assert!(!hdrs_tiny.contains_key("content-encoding"));

        let (st_trav, _, _) = raw_get(addr, "/tree-assets/..%2Fweb/app.js", &[]).await;
        assert_eq!(st_trav, 404);

        server.abort();
    }
}
