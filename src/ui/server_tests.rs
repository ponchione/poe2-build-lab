use super::http_cache::{
    TreeAssetsState, WebStaticCache, gzip_response_middleware, serve_tree_asset, serve_web_static,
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
                .with_state(Arc::new(WebStaticCache::new(web_dir.clone()))),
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

    let (st_js, hdrs_js, body_js) = raw_get(addr, "/app.js", &[("Accept-Encoding", "gzip")]).await;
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

    let (st_tiny, hdrs_tiny, _) = raw_get(addr, "/tiny.js", &[("Accept-Encoding", "gzip")]).await;
    assert_eq!(st_tiny, 200);
    assert!(!hdrs_tiny.contains_key("content-encoding"));

    let updated_js = format!("export const data = '{}';\n", "y".repeat(1200));
    std::fs::write(web_dir.join("app.js"), &updated_js).unwrap();
    let (st_js2, hdrs_js2, body_js2) = raw_get(
        addr,
        "/app.js",
        &[("Accept-Encoding", "gzip"), ("If-None-Match", &js_etag)],
    )
    .await;
    assert_eq!(st_js2, 200);
    assert_ne!(hdrs_js2["etag"], js_etag);
    let mut js_decoded2 = String::new();
    GzDecoder::new(&body_js2[..])
        .read_to_string(&mut js_decoded2)
        .unwrap();
    assert_eq!(js_decoded2, updated_js);

    let (st_trav, _, _) = raw_get(addr, "/tree-assets/..%2Fweb/app.js", &[]).await;
    assert_eq!(st_trav, 404);

    server.abort();
}
