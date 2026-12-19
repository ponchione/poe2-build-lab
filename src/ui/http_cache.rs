use std::collections::HashMap;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::UNIX_EPOCH;

use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use flate2::Compression;
use flate2::write::GzEncoder;

const MAX_COMPRESS_BODY_BYTES: usize = 32 * 1024 * 1024;
const MIN_COMPRESS_BYTES: usize = 512;
const ASYNC_COMPRESS_THRESHOLD: usize = 16 * 1024;

#[derive(Clone)]
struct CachedTreeAsset {
    raw: Bytes,
    gzip: Option<Bytes>,
    content_type: &'static str,
    etag: String,
}

pub(crate) struct TreeAssetsState {
    pub(crate) dir: PathBuf,
    cache: RwLock<HashMap<String, CachedTreeAsset>>,
}

impl TreeAssetsState {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            cache: RwLock::new(HashMap::new()),
        }
    }

    pub(crate) fn clear(&self) {
        if let Ok(mut guard) = self.cache.write() {
            guard.clear();
        }
    }
}

pub(crate) fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x00000100000001b3);
    }
    hash
}

pub(crate) fn content_weak_etag(bytes: &[u8]) -> String {
    format!("W/\"{:x}-{:016x}\"", bytes.len(), fnv1a_64(bytes))
}

pub(crate) fn gzip_fast(bytes: &[u8]) -> Option<Bytes> {
    let mut encoder = GzEncoder::new(Vec::with_capacity(bytes.len() / 4), Compression::fast());
    encoder.write_all(bytes).ok()?;
    let out = encoder.finish().ok()?;
    Some(Bytes::from(out))
}

fn compact_if_texturepacker_manifest(bytes: &[u8]) -> Option<Vec<u8>> {
    let raw: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    raw.get("meta")?;
    let frames_obj = raw.get("frames")?.as_object()?;
    if frames_obj.is_empty() || !frames_obj.values().any(|v| v.get("frame").is_some()) {
        return None;
    }
    let compact = crate::ui::tree_assets::compact_atlas_manifest(bytes).ok()?;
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

pub(crate) fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|raw| {
            raw.split(',').any(|part| {
                let mut segs = part.split(';');
                let enc = segs.next().unwrap_or("").trim();
                enc.eq_ignore_ascii_case("gzip")
                    && !segs.any(|p| p.trim().eq_ignore_ascii_case("q=0"))
            })
        })
}

pub(crate) fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    let Some(raw) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let target = etag.strip_prefix("W/").unwrap_or(etag);
    raw.split(',').any(|item| {
        let trimmed = item.trim();
        trimmed == "*" || trimmed.strip_prefix("W/").unwrap_or(trimmed) == target
    })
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
        .and_then(|guard| guard.get(&key).cloned());
    let entry = match cached {
        Some(existing) => existing,
        None => {
            let full = assets.dir.join(&rel);
            let Ok(bytes) = tokio::fs::read(&full).await else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let content_type = content_type_for_path(&key);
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
            let built = CachedTreeAsset {
                raw: Bytes::from(bytes),
                gzip,
                content_type,
                etag,
            };
            if let Ok(mut guard) = assets.cache.write() {
                guard.insert(key, built.clone());
            }
            built
        }
    };

    let cache_ctrl = HeaderValue::from_static("public, max-age=86400");
    let etag_val = HeaderValue::from_str(&entry.etag).ok();
    if etag_matches(&headers, &entry.etag) {
        let mut res = StatusCode::NOT_MODIFIED.into_response();
        res.headers_mut().insert(header::CACHE_CONTROL, cache_ctrl);
        if let Some(v) = etag_val {
            res.headers_mut().insert(header::ETAG, v);
        }
        if entry.gzip.is_some() {
            res.headers_mut()
                .insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        }
        return res;
    }

    let use_gzip = accepts_gzip(&headers) && entry.gzip.is_some();
    let body = if use_gzip {
        entry.gzip.clone().unwrap()
    } else {
        entry.raw.clone()
    };
    let mut res = (StatusCode::OK, body).into_response();
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(entry.content_type),
    );
    res.headers_mut().insert(header::CACHE_CONTROL, cache_ctrl);
    if let Some(v) = etag_val {
        res.headers_mut().insert(header::ETAG, v);
    }
    if entry.gzip.is_some() {
        res.headers_mut()
            .insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    if use_gzip {
        res.headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    res
}

pub(crate) async fn serve_game_asset(
    State(assets): State<Arc<TreeAssetsState>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if uri.path().ends_with(".json") {
        let dir = Arc::new(assets.dir.clone());
        return serve_web_static(State(dir), uri, headers).await;
    }
    serve_tree_asset(State(assets), uri, headers).await
}

pub(crate) async fn serve_web_static(
    State(web_dir): State<Arc<PathBuf>>,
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
    let full = web_dir.join(&rel);
    let Ok(meta) = tokio::fs::metadata(&full).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !meta.is_file() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    let etag = match mtime {
        Some(d) => format!(
            "W/\"{:x}-{:x}-{:x}\"",
            meta.len(),
            d.as_secs(),
            d.subsec_nanos()
        ),
        None => format!("W/\"{:x}\"", meta.len()),
    };

    let no_cache = HeaderValue::from_static("no-cache");
    let etag_val = HeaderValue::from_str(&etag).ok();
    if etag_matches(&headers, &etag) {
        let mut res = StatusCode::NOT_MODIFIED.into_response();
        res.headers_mut().insert(header::CACHE_CONTROL, no_cache);
        if let Some(v) = etag_val {
            res.headers_mut().insert(header::ETAG, v);
        }
        return res;
    }

    let Ok(bytes) = tokio::fs::read(&full).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut res = (StatusCode::OK, Bytes::from(bytes)).into_response();
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(content_type_for_path(&key)),
    );
    res.headers_mut().insert(header::CACHE_CONTROL, no_cache);
    if let Some(v) = etag_val {
        res.headers_mut().insert(header::ETAG, v);
    }
    res
}

fn is_compressible_content_type(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| {
            (ct.starts_with("text/") && !ct.starts_with("text/event-stream"))
                || ct.starts_with("application/javascript")
                || ct.starts_with("application/json")
        })
}

pub(crate) async fn gzip_response_middleware(req: Request, next: Next) -> Response {
    let wants_gzip = accepts_gzip(req.headers());
    let res = next.run(req).await;
    if !wants_gzip
        || !res.status().is_success()
        || res.headers().contains_key(header::CONTENT_ENCODING)
        || !is_compressible_content_type(res.headers())
    {
        return res;
    }
    let (mut parts, body) = res.into_parts();
    let Ok(raw) = to_bytes(body, MAX_COMPRESS_BODY_BYTES).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if raw.len() < MIN_COMPRESS_BYTES {
        return Response::from_parts(parts, Body::from(raw));
    }
    let gz_opt = if raw.len() >= ASYNC_COMPRESS_THRESHOLD {
        let raw_for_task = raw.clone();
        tokio::task::spawn_blocking(move || gzip_fast(&raw_for_task))
            .await
            .ok()
            .flatten()
    } else {
        gzip_fast(&raw)
    };
    let Some(gz) = gz_opt.filter(|g| g.len() < raw.len()) else {
        return Response::from_parts(parts, Body::from(raw));
    };
    parts
        .headers
        .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    parts
        .headers
        .insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    if let Ok(len_val) = HeaderValue::from_str(&gz.len().to_string()) {
        parts.headers.insert(header::CONTENT_LENGTH, len_val);
    }
    Response::from_parts(parts, Body::from(gz))
}
