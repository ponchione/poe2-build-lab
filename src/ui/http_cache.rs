use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

#[path = "http_encoding.rs"]
mod encoding;

pub(crate) use self::encoding::{
    MIN_COMPRESS_BYTES, accepts_gzip, api_no_cache_middleware, content_weak_etag, etag_matches,
    fnv1a_64, gzip_fast, gzip_if_smaller, gzip_response_middleware, is_compressible_mime,
};
use crate::ui::api::api_pool::FileSig;

const MAX_TREE_ASSETS_CACHE_BYTES: usize = 48 * 1024 * 1024;
const MAX_WEB_STATIC_CACHE_BYTES: usize = 24 * 1024 * 1024;

/// A response body with its optional gzip copy, ready to send.
#[derive(Clone)]
pub(crate) struct CachedFile {
    pub(crate) raw: Bytes,
    pub(crate) gzip: Option<Bytes>,
    pub(crate) content_type: &'static str,
    pub(crate) etag: String,
}

impl CachedFile {
    fn approx_bytes(&self) -> usize {
        self.raw.len() + self.gzip.as_ref().map_or(0, Bytes::len)
    }
}

/// Files by path with their total size, emptied when the next file would exceed `max_bytes`.
struct FileCache {
    max_bytes: usize,
    entries: RwLock<(usize, HashMap<String, CachedFile>)>,
}

impl FileCache {
    fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            entries: RwLock::new((0, HashMap::new())),
        }
    }

    fn get(&self, key: &str) -> Option<CachedFile> {
        self.entries.read().ok()?.1.get(key).cloned()
    }

    fn insert(&self, key: String, file: CachedFile) {
        let file_bytes = file.approx_bytes();
        if file_bytes <= self.max_bytes
            && let Ok(mut guard) = self.entries.write()
        {
            if guard.0.saturating_add(file_bytes) > self.max_bytes {
                *guard = (0, HashMap::new());
            }
            if let Some(prev) = guard.1.insert(key, file) {
                guard.0 = guard.0.saturating_sub(prev.approx_bytes());
            }
            guard.0 = guard.0.saturating_add(file_bytes);
        }
    }

    fn clear(&self) {
        if let Ok(mut guard) = self.entries.write() {
            *guard = (0, HashMap::new());
        }
    }
}

pub(crate) struct WebStaticCache {
    pub(crate) dir: PathBuf,
    cache: FileCache,
}

impl WebStaticCache {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            cache: FileCache::new(MAX_WEB_STATIC_CACHE_BYTES),
        }
    }

    pub(crate) fn clear(&self) {
        self.cache.clear();
    }
}

pub(crate) struct TreeAssetsState {
    pub(crate) dir: PathBuf,
    cache: FileCache,
    json_cache: Arc<WebStaticCache>,
}

impl TreeAssetsState {
    pub(crate) fn new(dir: PathBuf) -> Self {
        let json_cache = Arc::new(WebStaticCache::new(dir.clone()));
        Self {
            dir,
            cache: FileCache::new(MAX_TREE_ASSETS_CACHE_BYTES),
            json_cache,
        }
    }

    pub(crate) fn clear(&self) {
        self.cache.clear();
        self.json_cache.clear();
    }
}

fn compact_if_texturepacker_manifest(bytes: &[u8]) -> Option<Vec<u8>> {
    let raw: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    raw.get("meta")?;
    let frames_obj = raw.get("frames")?.as_object()?;
    if frames_obj.is_empty() || !frames_obj.values().any(|v| v.get("frame").is_some()) {
        return None;
    }
    let compact = crate::ui::tree_assets::compact_atlas_manifest_value(&raw);
    serde_json::to_vec(&compact).ok()
}

fn sanitize_rel_path(raw: &str) -> Option<(String, PathBuf)> {
    let trimmed = raw.trim_start_matches('/');
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.contains('\\') {
        return None;
    }
    let mut clean = PathBuf::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            _ => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        return None;
    }
    Some((trimmed.to_string(), clean))
}

fn content_type_for_path(path: &str) -> &'static str {
    if path == "/" || path.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if path.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if path.ends_with(".js") || path.ends_with(".mjs") {
        "application/javascript; charset=utf-8"
    } else if path.ends_with(".json") {
        "application/json; charset=utf-8"
    } else if path.ends_with(".webp") {
        "image/webp"
    } else if path.ends_with(".png") {
        "image/png"
    } else if path.ends_with(".svg") {
        "image/svg+xml"
    } else {
        "application/octet-stream"
    }
}

/// Answers 304 when the client already has `file`, else sends its gzip or raw body.
pub(crate) fn build_cached_response(
    headers: &HeaderMap,
    file: &CachedFile,
    cache_control: &'static str,
) -> Response {
    let etag = file.etag.as_str();
    let mut res = if etag_matches(headers, etag) {
        not_modified(etag, cache_control)
    } else {
        let gzip = file.gzip.as_ref().filter(|_| accepts_gzip(headers));
        let mut res = (
            [
                (header::CONTENT_TYPE, file.content_type),
                (header::CACHE_CONTROL, cache_control),
                (header::ETAG, etag),
            ],
            gzip.unwrap_or(&file.raw).clone(),
        )
            .into_response();
        if gzip.is_some() {
            res.headers_mut()
                .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        }
        res
    };
    if file.gzip.is_some() {
        res.headers_mut()
            .insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    res
}

fn not_modified(etag: &str, cache_control: &'static str) -> Response {
    let headers = [(header::CACHE_CONTROL, cache_control), (header::ETAG, etag)];
    (StatusCode::NOT_MODIFIED, headers).into_response()
}

pub(crate) async fn serve_tree_asset(
    State(assets): State<Arc<TreeAssetsState>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let Some((key, rel)) = sanitize_rel_path(uri.path()) else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let file = match assets.cache.get(&key) {
        Some(hit) => hit,
        None => {
            let Ok(bytes) = tokio::fs::read(assets.dir.join(&rel)).await else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let content_type = content_type_for_path(&key);
            let built = tokio::task::spawn_blocking(move || {
                let is_json = content_type.starts_with("application/json");
                let raw = is_json
                    .then(|| compact_if_texturepacker_manifest(&bytes))
                    .flatten()
                    .unwrap_or(bytes);
                let gzip = (is_json && raw.len() >= MIN_COMPRESS_BYTES)
                    .then(|| gzip_fast(&raw))
                    .flatten()
                    .filter(|gz| gz.len() < raw.len());
                CachedFile {
                    etag: content_weak_etag(&raw),
                    raw: Bytes::from(raw),
                    gzip,
                    content_type,
                }
            })
            .await;
            let Ok(built) = built else {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            };
            assets.cache.insert(key, built.clone());
            built
        }
    };
    build_cached_response(&headers, &file, "public, max-age=86400")
}

pub(crate) async fn serve_game_asset(
    State(assets): State<Arc<TreeAssetsState>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if uri.path().ends_with(".json") {
        return serve_web_static(State(Arc::clone(&assets.json_cache)), uri, headers).await;
    }
    serve_tree_asset(State(assets), uri, headers).await
}

pub(crate) async fn serve_web_static(
    State(web_cache): State<Arc<WebStaticCache>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let raw_path = if uri.path() == "/" || uri.path().is_empty() {
        "index.html"
    } else {
        uri.path()
    };
    let Some((key, rel)) = sanitize_rel_path(raw_path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let full = web_cache.dir.join(&rel);
    let Ok(meta) = tokio::fs::metadata(&full).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !meta.is_file() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let FileSig {
        len,
        mtime_secs,
        mtime_nanos,
        ..
    } = FileSig::from_metadata(&meta);
    let etag = if mtime_secs > 0 || mtime_nanos > 0 {
        format!("W/\"{len:x}-{mtime_secs:x}-{mtime_nanos:x}\"")
    } else {
        format!("W/\"{len:x}\"")
    };
    if etag_matches(&headers, &etag) {
        return not_modified(&etag, "no-cache");
    }

    let file = match web_cache.cache.get(&key).filter(|hit| hit.etag == etag) {
        Some(hit) => hit,
        None => {
            let Ok(bytes) = tokio::fs::read(&full).await else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let raw = Bytes::from(bytes);
            let content_type = content_type_for_path(&key);
            let gzip = if is_compressible_mime(content_type) {
                gzip_if_smaller(&raw).await
            } else {
                None
            };
            let built = CachedFile {
                raw,
                gzip,
                content_type,
                etag,
            };
            web_cache.cache.insert(key, built.clone());
            built
        }
    };
    build_cached_response(&headers, &file, "no-cache")
}
