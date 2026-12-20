use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::UNIX_EPOCH;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

#[path = "http_encoding.rs"]
mod encoding;

pub(crate) use self::encoding::{
    ASYNC_COMPRESS_THRESHOLD, MIN_COMPRESS_BYTES, accepts_gzip, api_no_cache_middleware,
    content_weak_etag, etag_matches, fnv1a_64, gzip_fast, gzip_response_middleware,
    is_compressible_mime,
};

const MAX_TREE_ASSETS_CACHE_BYTES: usize = 48 * 1024 * 1024;
const MAX_WEB_STATIC_CACHE_BYTES: usize = 24 * 1024 * 1024;

#[derive(Clone)]
struct CachedTreeAsset {
    raw: Bytes,
    gzip: Option<Bytes>,
    content_type: &'static str,
    etag: String,
}

impl CachedTreeAsset {
    fn approx_bytes(&self) -> usize {
        self.raw.len() + self.gzip.as_ref().map_or(0, Bytes::len)
    }
}

#[derive(Clone)]
struct CachedWebFile {
    len: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
    etag: String,
    content_type: &'static str,
    raw: Bytes,
    gzip: Option<Bytes>,
}

impl CachedWebFile {
    fn approx_bytes(&self) -> usize {
        self.raw.len() + self.gzip.as_ref().map_or(0, Bytes::len)
    }
}

pub(crate) struct WebStaticCache {
    pub(crate) dir: PathBuf,
    cache: RwLock<(usize, HashMap<String, CachedWebFile>)>,
}

impl WebStaticCache {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            cache: RwLock::new((0, HashMap::new())),
        }
    }

    pub(crate) fn clear(&self) {
        if let Ok(mut guard) = self.cache.write() {
            guard.0 = 0;
            guard.1.clear();
        }
    }
}

pub(crate) struct TreeAssetsState {
    pub(crate) dir: PathBuf,
    cache: RwLock<(usize, HashMap<String, CachedTreeAsset>)>,
    json_cache: Arc<WebStaticCache>,
}

impl TreeAssetsState {
    pub(crate) fn new(dir: PathBuf) -> Self {
        let json_cache = Arc::new(WebStaticCache::new(dir.clone()));
        Self {
            dir,
            cache: RwLock::new((0, HashMap::new())),
            json_cache,
        }
    }

    pub(crate) fn clear(&self) {
        if let Ok(mut guard) = self.cache.write() {
            guard.0 = 0;
            guard.1.clear();
        }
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

fn insert_bounded_bytes<V: Clone>(
    cache: &RwLock<(usize, HashMap<String, V>)>,
    max_bytes: usize,
    key: String,
    built: V,
    entry_bytes: usize,
    approx_bytes: impl Fn(&V) -> usize,
) {
    if entry_bytes <= max_bytes
        && let Ok(mut guard) = cache.write()
    {
        if guard.0.saturating_add(entry_bytes) > max_bytes {
            guard.0 = 0;
            guard.1.clear();
        }
        if let Some(prev) = guard.1.insert(key, built) {
            guard.0 = guard.0.saturating_sub(approx_bytes(&prev));
        }
        guard.0 = guard.0.saturating_add(entry_bytes);
    }
}

pub(crate) fn build_cached_response(
    headers: &HeaderMap,
    raw: &Bytes,
    gzip: Option<&Bytes>,
    content_type: &'static str,
    etag: &str,
    cache_ctrl: HeaderValue,
) -> Response {
    let etag_val = HeaderValue::from_str(etag).ok();
    if etag_matches(headers, etag) {
        let mut res = StatusCode::NOT_MODIFIED.into_response();
        res.headers_mut().insert(header::CACHE_CONTROL, cache_ctrl);
        if let Some(v) = etag_val {
            res.headers_mut().insert(header::ETAG, v);
        }
        if gzip.is_some() {
            res.headers_mut()
                .insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        }
        return res;
    }

    let use_gzip = accepts_gzip(headers) && gzip.is_some();
    let body = if use_gzip {
        gzip.unwrap().clone()
    } else {
        raw.clone()
    };
    let mut res = (StatusCode::OK, body).into_response();
    res.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    res.headers_mut().insert(header::CACHE_CONTROL, cache_ctrl);
    if let Some(v) = etag_val {
        res.headers_mut().insert(header::ETAG, v);
    }
    if gzip.is_some() {
        res.headers_mut()
            .insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    if use_gzip {
        res.headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    res
}

pub(crate) async fn serve_tree_asset(
    State(assets): State<Arc<TreeAssetsState>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let Some((key, rel)) = sanitize_rel_path(uri.path()) else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let cached = assets
        .cache
        .read()
        .ok()
        .and_then(|guard| guard.1.get(&key).cloned());
    let entry = match cached {
        Some(existing) => existing,
        None => {
            let full = assets.dir.join(&rel);
            let Ok(bytes) = tokio::fs::read(&full).await else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let content_type = content_type_for_path(&key);
            let built = tokio::task::spawn_blocking(move || {
                let bytes = if content_type.starts_with("application/json")
                    && let Some(compacted) = compact_if_texturepacker_manifest(&bytes)
                {
                    compacted
                } else {
                    bytes
                };
                let etag = content_weak_etag(&bytes);
                let gzip = if content_type.starts_with("application/json")
                    && bytes.len() >= MIN_COMPRESS_BYTES
                {
                    gzip_fast(&bytes).filter(|gz| gz.len() < bytes.len())
                } else {
                    None
                };
                CachedTreeAsset {
                    raw: Bytes::from(bytes),
                    gzip,
                    content_type,
                    etag,
                }
            })
            .await;
            let Ok(built) = built else {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            };
            let entry_bytes = built.approx_bytes();
            insert_bounded_bytes(
                &assets.cache,
                MAX_TREE_ASSETS_CACHE_BYTES,
                key,
                built.clone(),
                entry_bytes,
                CachedTreeAsset::approx_bytes,
            );
            built
        }
    };

    build_cached_response(
        &headers,
        &entry.raw,
        entry.gzip.as_ref(),
        entry.content_type,
        &entry.etag,
        HeaderValue::from_static("public, max-age=86400"),
    )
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
    let len = meta.len();
    let (mtime_secs, mtime_nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
    let etag = if mtime_secs > 0 || mtime_nanos > 0 {
        format!("W/\"{len:x}-{mtime_secs:x}-{mtime_nanos:x}\"")
    } else {
        format!("W/\"{len:x}\"")
    };

    let no_cache = HeaderValue::from_static("no-cache");
    if etag_matches(&headers, &etag) {
        let mut res = StatusCode::NOT_MODIFIED.into_response();
        res.headers_mut().insert(header::CACHE_CONTROL, no_cache);
        if let Ok(v) = HeaderValue::from_str(&etag) {
            res.headers_mut().insert(header::ETAG, v);
        }
        return res;
    }

    let cached = web_cache.cache.read().ok().and_then(|guard| {
        let hit = guard.1.get(&key)?;
        (hit.len == len && hit.mtime_secs == mtime_secs && hit.mtime_nanos == mtime_nanos)
            .then(|| hit.clone())
    });

    let entry = match cached {
        Some(hit) => hit,
        None => {
            let Ok(bytes) = tokio::fs::read(&full).await else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let content_type = content_type_for_path(&key);
            let should_gz = is_compressible_mime(content_type) && bytes.len() >= MIN_COMPRESS_BYTES;
            let raw = Bytes::from(bytes);
            let gzip = if should_gz {
                let raw_clone = raw.clone();
                if raw_clone.len() >= ASYNC_COMPRESS_THRESHOLD {
                    tokio::task::spawn_blocking(move || gzip_fast(&raw_clone))
                        .await
                        .ok()
                        .flatten()
                        .filter(|g| g.len() < raw.len())
                } else {
                    gzip_fast(&raw_clone).filter(|g| g.len() < raw.len())
                }
            } else {
                None
            };
            let built = CachedWebFile {
                len,
                mtime_secs,
                mtime_nanos,
                etag,
                content_type,
                raw,
                gzip,
            };
            let entry_bytes = built.approx_bytes();
            insert_bounded_bytes(
                &web_cache.cache,
                MAX_WEB_STATIC_CACHE_BYTES,
                key,
                built.clone(),
                entry_bytes,
                CachedWebFile::approx_bytes,
            );
            built
        }
    };

    build_cached_response(
        &headers,
        &entry.raw,
        entry.gzip.as_ref(),
        entry.content_type,
        &entry.etag,
        no_cache,
    )
}
