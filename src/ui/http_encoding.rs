use std::io::Write;

use axum::body::{Body, Bytes, to_bytes};
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use flate2::Compression;
use flate2::write::GzEncoder;

pub(crate) const MAX_COMPRESS_BODY_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const MIN_COMPRESS_BYTES: usize = 512;
pub(crate) const ASYNC_COMPRESS_THRESHOLD: usize = 16 * 1024;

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

pub(crate) fn is_compressible_mime(ct: &str) -> bool {
    (ct.starts_with("text/") && !ct.starts_with("text/event-stream"))
        || ct.starts_with("application/javascript")
        || ct.starts_with("application/json")
        || ct.starts_with("image/svg+xml")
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

pub(crate) async fn api_no_cache_middleware(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    if !res.headers().contains_key(header::CACHE_CONTROL) {
        let is_sse = res
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.starts_with("text/event-stream"));
        if !is_sse {
            res.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        }
    }
    res
}

pub(crate) async fn gzip_response_middleware(req: Request, next: Next) -> Response {
    let wants_gzip = accepts_gzip(req.headers());
    let res = next.run(req).await;
    let compressible = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(is_compressible_mime);
    if !wants_gzip
        || !res.status().is_success()
        || res.headers().contains_key(header::CONTENT_ENCODING)
        || !compressible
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
