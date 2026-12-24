mod common;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use common::{create_temp_workspace, fixture_path, poe2lab_cmd};
use poe2lab::buildspec::{
    BuildSpec, ClaimSource, ConfigValue, InputFormat, ItemSpec, MilestoneContext, UptimeClaim,
    buildspec_to_xml, encode_share_code, load_buildspec_input,
};
use poe2lab::character::{
    CreateCharacterOptions, UpdateCharacterOptions, character_dir, create_character,
    load_character, update_character,
};
use poe2lab::copilot::{
    ClientLogEvent, ClipboardPayload, CompanionClipboardEvent, HudChime, HudCorner,
    HudOverlayBridge, HudToastKind, ShareCodePreview, capture_screenshot_file_for_death,
    default_death_log_path, parse_client_log_line, read_death_entries,
};
use poe2lab::eval::{EvalOptions, evaluate_with_supervisor};
use poe2lab::guardrails::{
    AuditContext, AuditOptions, AuditResources, MilestonesFile, audit_spec_with_eval_and_context,
    primary_skill_group_for_ws,
};
use poe2lab::logging::LogStore;
use poe2lab::ui::api::compute_overview_sync;
use poe2lab::ui::companion_export::attach_captured_death_screenshot;
use poe2lab::ui::{
    AppState, export_standalone_html, handle_client_log_event, handle_clipboard_event,
    probe_existing_ui_server, spawn_ui_server,
};
use serde_json::{Value, json};

#[derive(Debug)]
struct HttpResponse {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| {
            panic!(
                "invalid JSON body (status={}): {e}\nbody={}",
                self.status,
                String::from_utf8_lossy(&self.body)
            )
        })
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    json_body: Option<&Value>,
) -> HttpResponse {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .unwrap_or_else(|e| panic!("connect {addr}: {e}"));
    stream
        .set_read_timeout(Some(Duration::from_secs(120)))
        .expect("set read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .expect("set write timeout");

    let body_bytes = json_body
        .map(|v| serde_json::to_vec(v).expect("serialize request body"))
        .unwrap_or_default();

    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccept: application/json, */*\r\n"
    );
    if json_body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .expect("write request head");
    if !body_bytes.is_empty() {
        stream.write_all(&body_bytes).expect("write request body");
    }
    stream.flush().expect("flush HTTP request");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read HTTP response");

    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| {
            panic!(
                "malformed HTTP response: {:?}",
                String::from_utf8_lossy(&raw)
            )
        });
    let head_str = std::str::from_utf8(&raw[..sep]).expect("UTF-8 headers");
    let raw_body = &raw[sep + 4..];

    let mut lines = head_str.lines();
    let status_line = lines.next().expect("HTTP status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("HTTP status code")
        .parse()
        .expect("numeric HTTP status code");

    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let body = if headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        decode_chunked_body(raw_body)
    } else {
        raw_body.to_vec()
    };

    HttpResponse {
        status,
        headers,
        body,
    }
}

fn decode_chunked_body(mut input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(pos) = input.windows(2).position(|w| w == b"\r\n") {
        let size_str = std::str::from_utf8(&input[..pos])
            .expect("chunk size UTF-8")
            .split(';')
            .next()
            .unwrap()
            .trim();
        let size = usize::from_str_radix(size_str, 16).expect("hex chunk size");
        input = &input[pos + 2..];
        if size == 0 {
            break;
        }
        out.extend_from_slice(&input[..size]);
        input = &input[size + 2..];
    }
    out
}

fn extract_inline_scripts(html: &str) -> Vec<String> {
    let mut scripts = Vec::new();
    let mut rest = html;
    while let Some(start_rel) = rest.find("<script>") {
        let after_open = &rest[start_rel + "<script>".len()..];
        let Some(end_rel) = after_open.find("</script>") else {
            panic!("unclosed <script> block in offline HTML");
        };
        scripts.push(after_open[..end_rel].to_string());
        rest = &after_open[end_rel + "</script>".len()..];
    }
    scripts
}

struct TestUiServer {
    rt: tokio::runtime::Runtime,
    state: Arc<AppState>,
    handle: poe2lab::ui::UiServerHandle,
    addr: SocketAddr,
}

impl TestUiServer {
    fn from_state(state: Arc<AppState>) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let handle = rt
            .block_on(spawn_ui_server(Arc::clone(&state), 0))
            .expect("spawn loopback UI server");
        let addr = handle.addr;
        Self {
            rt,
            state,
            handle,
            addr,
        }
    }

    fn start_with_timeouts(paths: poe2lab::config::WorkspacePaths, boot: u64, req: u64) -> Self {
        let state = Arc::new(
            AppState::initialize(paths, Duration::from_secs(boot), Duration::from_secs(req))
                .expect("initialize UI AppState"),
        );
        Self::from_state(state)
    }

    fn start(paths: poe2lab::config::WorkspacePaths) -> Self {
        Self::start_with_timeouts(paths, 30, 30)
    }

    fn shutdown(self) {
        self.rt
            .block_on(self.handle.shutdown())
            .expect("shutdown UI server");
        shutdown_app_supervisor(self.state);
    }
}

fn shutdown_app_supervisor(state: Arc<AppState>) {
    if let Ok(owned) = Arc::try_unwrap(state)
        && let Ok(sup_mutex) = Arc::try_unwrap(owned.supervisor)
        && let Ok(sup) = sup_mutex.into_inner()
    {
        sup.shutdown().expect("shutdown PoB2 supervisor");
    }
}

#[test]
fn full_ui_server_e2e_workflow() {
    let (tempdir, paths) = create_temp_workspace();
    let srv = TestUiServer::start(paths.clone());
    let addr = srv.addr;
    assert!(addr.ip().is_loopback(), "server must bind to 127.0.0.1");
    assert_ne!(addr.port(), 0, "ephemeral port must be assigned");

    let index_resp = http_request(addr, "GET", "/", None);
    assert_eq!(index_resp.status, 200);
    assert!(
        index_resp
            .headers
            .get("content-type")
            .is_some_and(|v| v.starts_with("text/html"))
    );
    assert!(
        index_resp
            .text()
            .contains(r#"<script type="module" src="app.js"></script>"#)
    );

    let css_resp = http_request(addr, "GET", "/styles.css", None);
    assert_eq!(css_resp.status, 200);
    assert!(
        css_resp
            .headers
            .get("content-type")
            .is_some_and(|v| v.starts_with("text/css"))
    );

    for js_path in ["/app.js", "/core.js", "/panels/stats.js"] {
        let js_resp = http_request(addr, "GET", js_path, None);
        assert_eq!(js_resp.status, 200, "path={js_path}");
        assert!(
            js_resp
                .headers
                .get("content-type")
                .is_some_and(|v| v.starts_with("application/javascript")),
            "js_path={js_path} headers={:?}",
            js_resp.headers
        );
        assert_eq!(
            js_resp.headers.get("cache-control").map(String::as_str),
            Some("no-cache"),
            "js_path={js_path} headers={:?}",
            js_resp.headers
        );
    }

    let frame_json_resp = http_request(addr, "GET", "/tree-assets/frame.json", None);
    assert_eq!(frame_json_resp.status, 200);
    assert!(
        frame_json_resp
            .headers
            .get("content-type")
            .is_some_and(|v| v.starts_with("application/json"))
    );
    assert!(frame_json_resp.json()["frames"]["frame:KeystoneFrameAllocated"].is_object());

    let skills_webp_resp = http_request(addr, "GET", "/tree-assets/skills.webp", None);
    assert_eq!(skills_webp_resp.status, 200);
    assert!(
        skills_webp_resp
            .headers
            .get("content-type")
            .is_some_and(|v| v == "image/webp")
    );
    assert_eq!(
        skills_webp_resp
            .headers
            .get("cache-control")
            .map(String::as_str),
        Some("public, max-age=86400")
    );
    assert!(skills_webp_resp.body.starts_with(b"RIFF"));

    let api_404 = http_request(addr, "GET", "/api/does-not-exist", None);
    assert_eq!(api_404.status, 404);
    assert_eq!(api_404.json()["code"], "NOT_FOUND");

    let health = http_request(addr, "GET", "/api/health", None);
    assert_eq!(health.status, 200);
    let health_json = health.json();
    assert_eq!(health_json["ok"], true);
    assert!(!health_json["pob2_rev"].as_str().unwrap().is_empty());
    assert!(!health_json["skilltree_rev"].as_str().unwrap().is_empty());
    assert!(health_json["active_character"].is_null());

    let empty_chars = http_request(addr, "GET", "/api/characters", None);
    assert_eq!(empty_chars.status, 200);
    let empty_chars_json = empty_chars.json();
    assert!(empty_chars_json["active_slug"].is_null());
    assert_eq!(empty_chars_json["characters"].as_array().unwrap().len(), 0);

    let bad_slug = http_request(
        addr,
        "POST",
        "/api/characters",
        Some(&json!({ "slug": "../bad", "class": "Witch" })),
    );
    assert_eq!(bad_slug.status, 400);

    let witch_create = http_request(
        addr,
        "POST",
        "/api/characters",
        Some(&json!({
            "slug": "witch-starter",
            "display_name": "Blood Starter",
            "class": "Witch",
            "ascendancy": "Blood Mage",
            "activate": true
        })),
    );
    assert_eq!(witch_create.status, 201, "body={}", witch_create.text());

    let witch_dup = http_request(
        addr,
        "POST",
        "/api/characters",
        Some(&json!({
            "slug": "witch-starter",
            "class": "Witch"
        })),
    );
    assert_eq!(witch_dup.status, 409);

    let fixture_spec = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let shadow_create = http_request(
        addr,
        "POST",
        "/api/characters",
        Some(&json!({
            "slug": "shadow-endgame",
            "display_name": "Shadow Endgame",
            "from": fixture_spec.display().to_string(),
            "notes": "safe note with </script><script>alert(1)</script> marker",
            "activate": true
        })),
    );
    assert_eq!(shadow_create.status, 201, "body={}", shadow_create.text());

    let chars_list = http_request(addr, "GET", "/api/characters", None);
    assert_eq!(chars_list.status, 200);
    let chars_json = chars_list.json();
    assert_eq!(chars_json["active_slug"], "shadow-endgame");
    assert_eq!(chars_json["characters"].as_array().unwrap().len(), 2);

    let switch_witch = http_request(
        addr,
        "POST",
        "/api/characters/active",
        Some(&json!({ "slug": "witch-starter" })),
    );
    assert_eq!(switch_witch.status, 200);
    assert_eq!(
        http_request(addr, "GET", "/api/health", None).json()["active_character"],
        "witch-starter"
    );

    let switch_shadow = http_request(
        addr,
        "POST",
        "/api/characters/active",
        Some(&json!({ "slug": "shadow-endgame" })),
    );
    assert_eq!(switch_shadow.status, 200);

    let patched = http_request(
        addr,
        "PATCH",
        "/api/characters/shadow-endgame",
        Some(&json!({
            "current_level": 91,
            "tags": ["endgame", "ui-e2e"],
            "notes": "updated note </script> safe"
        })),
    );
    assert_eq!(patched.status, 200, "body={}", patched.text());
    let patched_json = patched.json();
    assert_eq!(patched_json["current_level"], 91);
    assert_eq!(patched_json["notes"], "updated note </script> safe");

    let geom_witch_resp = http_request(
        addr,
        "GET",
        "/api/tree/geometry?class=Witch&ascendancy=Blood%20Mage",
        None,
    );
    assert_eq!(geom_witch_resp.status, 200);
    let geom_witch = geom_witch_resp.json();
    let witch_nodes = geom_witch["nodes"].as_array().unwrap();
    let witch_edges = geom_witch["edges"].as_array().unwrap();
    assert!(witch_nodes.len() >= 5000);
    assert!(witch_edges.len() >= 5000);
    assert!(geom_witch["ascendancy_start_node_id"].is_u64());
    assert!(
        geom_witch["bounds"]["min_x"].as_f64().unwrap()
            < geom_witch["bounds"]["max_x"].as_f64().unwrap()
    );
    assert!(
        geom_witch["bounds"]["min_y"].as_f64().unwrap()
            < geom_witch["bounds"]["max_y"].as_f64().unwrap()
    );
    assert!(
        witch_edges.iter().any(|e| e["orbit"].as_i64().unwrap() > 0
            && e["orbit_x"].is_f64()
            && e["orbit_y"].is_f64()),
        "expected curved orbital edges with orbit_x/orbit_y"
    );
    assert!(
        witch_edges.iter().any(|e| e["orbit"].as_i64().unwrap() == 0
            && e["orbit_x"].is_null()
            && e["orbit_y"].is_null()),
        "expected straight edges with null orbit_x/orbit_y"
    );
    assert!(
        witch_nodes.iter().any(|n| n["coverage"] == "full"),
        "expected full coverage nodes from data/poe2.db"
    );
    assert!(
        witch_nodes
            .iter()
            .all(|n| matches!(n["coverage"].as_str(), Some("full" | "partial" | "none"))),
        "every node coverage must be full|partial|none"
    );
    assert!(
        witch_nodes
            .iter()
            .any(|n| n["kind"] == "notable" && !n["anoint_recipe"].as_array().unwrap().is_empty()),
        "expected anointed notable with oil recipe from data/poe2.db"
    );
    assert!(
        witch_nodes.iter().filter(|n| n["icon"].is_string()).count() >= 4900,
        "expected resolved node icons on Witch geometry"
    );
    assert_eq!(
        geom_witch["backgrounds"]["center"]["atlas"],
        "background-witch"
    );
    assert_eq!(
        geom_witch["backgrounds"]["center"]["frame_key"],
        "classWitch:Class2"
    );
    assert!(
        geom_witch["backgrounds"]["ascendancies"]
            .as_array()
            .unwrap()
            .len()
            >= 20
    );
    assert!(geom_witch["decorations"].as_array().unwrap().len() >= 400);

    let geom_shadow_resp = http_request(
        addr,
        "GET",
        "/api/tree/geometry?class=Shadow&ascendancy=Infiltrator",
        None,
    );
    assert_eq!(geom_shadow_resp.status, 200);
    let geom_shadow = geom_shadow_resp.json();
    let shadow_nodes = geom_shadow["nodes"].as_array().unwrap();
    assert_eq!(shadow_nodes.len(), witch_nodes.len());
    assert_eq!(
        geom_shadow["edges"].as_array().unwrap().len(),
        witch_edges.len()
    );
    assert_ne!(
        geom_shadow["class_start_node_id"],
        geom_witch["class_start_node_id"]
    );

    let witch_by_id: HashMap<u64, &Value> = witch_nodes
        .iter()
        .map(|n| (n["id"].as_u64().unwrap(), n))
        .collect();
    let overridden_diffs = shadow_nodes
        .iter()
        .filter(|sn| {
            let id = sn["id"].as_u64().unwrap();
            let wn = witch_by_id[&id];
            sn["name"] != wn["name"] || sn["stats"] != wn["stats"]
        })
        .count();
    assert!(
        overridden_diffs > 0,
        "expected class/ascendancy overridePairs to change node stats/names between Witch and Shadow"
    );

    let shadow_live_path = character_dir(&paths, "shadow-endgame")
        .unwrap()
        .join("live.toml");
    fs::copy(
        character_dir(&paths, "shadow-endgame")
            .unwrap()
            .join("spec.toml"),
        &shadow_live_path,
    )
    .expect("seed live.toml with the endgame build");
    let overview_resp = http_request(addr, "GET", "/api/characters/shadow-endgame/overview", None);
    assert_eq!(overview_resp.status, 200, "body={}", overview_resp.text());
    let overview = overview_resp.json();
    let full_dps = overview["eval"]["headline"]["full_dps"].as_f64().unwrap();
    let life = overview["eval"]["headline"]["life"].as_f64().unwrap();
    let total_ehp = overview["eval"]["headline"]["total_ehp"].as_f64().unwrap();
    assert!(
        full_dps > 100.0,
        "expected real non-zero full_dps={full_dps}"
    );
    assert!(life > 100.0, "expected real non-zero life={life}");
    assert!(
        total_ehp > 100.0,
        "expected real non-zero total_ehp={total_ehp}"
    );
    assert!(overview["audit"]["pass1_coverage"].is_object());
    assert!(overview["audit"]["pass6_playability"].is_object());
    assert_eq!(
        overview["audit"]["tree_legality"]["budget"]["strict_ws_pool"],
        false
    );
    assert_eq!(overview["staged_milestones"].as_array().unwrap().len(), 8);
    assert!(
        !overview["skill_roadmap"]["acts"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        !overview["skill_roadmap"]["rank_order"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let act1_overview_resp = http_request(
        addr,
        "GET",
        "/api/characters/shadow-endgame/overview?milestone=act1",
        None,
    );
    assert_eq!(
        act1_overview_resp.status,
        200,
        "body={}",
        act1_overview_resp.text()
    );
    let act1_overview = act1_overview_resp.json();
    assert_eq!(act1_overview["milestone"], "act1");
    assert_eq!(act1_overview["skill_roadmap"]["current_milestone"], "act1");
    assert_eq!(
        act1_overview["staged_milestones"].as_array().unwrap().len(),
        8
    );
    assert_eq!(act1_overview["audit"]["milestone"], "endgame");
    assert_eq!(act1_overview["audit"]["tree_legality"]["legal"], true);
    assert_eq!(act1_overview["spec"], overview["spec"]);
    assert_eq!(act1_overview["spec"]["character"]["level"], 92);
    let act1_stage = act1_overview["staged_milestones"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["milestone"] == "act1")
        .expect("act1 staged milestone");
    assert_eq!(act1_stage["level"], 16);
    assert_eq!(act1_stage["has_override"], false);
    assert_eq!(act1_stage["set0"].as_array().unwrap().len(), 22);
    assert_eq!(act1_stage["point_count"], 19);
    let act1_full_dps = act1_overview["eval"]["headline"]["full_dps"]
        .as_f64()
        .unwrap();
    assert!(
        (act1_full_dps - full_dps).abs() <= 1e-6 * full_dps,
        "milestone=act1 only picks the planned stage; live DPS ({act1_full_dps}) must match ({full_dps})"
    );

    let shadow_node_map: HashMap<u32, &Value> = shadow_nodes
        .iter()
        .map(|n| (n["id"].as_u64().unwrap() as u32, n))
        .collect();
    let mut adj: HashMap<u32, Vec<u32>> = HashMap::new();
    for e in geom_shadow["edges"].as_array().unwrap() {
        let a = e["from"].as_u64().unwrap() as u32;
        let b = e["to"].as_u64().unwrap() as u32;
        adj.entry(a).or_default().push(b);
        adj.entry(b).or_default().push(a);
    }

    let set0_orig: Vec<u32> = overview["tree_state"]["set0"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap() as u32)
        .collect();
    let asc_orig: Vec<u32> = overview["tree_state"]["ascendancy"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap() as u32)
        .collect();
    let ws1_orig: Vec<u32> = overview["tree_state"]["weapon_set_1"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap() as u32)
        .collect();
    let ws2_orig: Vec<u32> = overview["tree_state"]["weapon_set_2"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap() as u32)
        .collect();

    let mut allocated_all: HashSet<u32> = HashSet::new();
    allocated_all.extend(set0_orig.iter().copied());
    allocated_all.extend(asc_orig.iter().copied());
    allocated_all.extend(ws1_orig.iter().copied());
    allocated_all.extend(ws2_orig.iter().copied());
    allocated_all.insert(geom_shadow["class_start_node_id"].as_u64().unwrap() as u32);

    let candidate_node = set0_orig
        .iter()
        .flat_map(|nid| adj.get(nid).into_iter().flatten().copied())
        .find(|cand| {
            !allocated_all.contains(cand)
                && shadow_node_map.get(cand).is_some_and(|n| {
                    n["ascendancy_id"].is_null()
                        && matches!(n["kind"].as_str(), Some("attribute" | "small" | "notable"))
                        && n["unlock_constraints"].as_array().unwrap().is_empty()
                })
        })
        .expect("connected unallocated passive candidate adjacent to set0");
    let candidate_kind = shadow_node_map[&candidate_node]["kind"].as_str().unwrap();
    let candidate_attr = if candidate_kind == "attribute" {
        Some("int")
    } else {
        None
    };

    let live_health = http_request(addr, "GET", "/api/health", None).json();
    let live_bundle_path = tempdir.path().join("live_shape_check.json");
    fs::write(
        &live_bundle_path,
        serde_json::to_vec(&json!({
            "health": live_health,
            "characters": chars_json,
            "geometry": geom_shadow,
            "overview": overview,
        }))
        .unwrap(),
    )
    .unwrap();
    let core_js_url = format!("file://{}", paths.root.join("web/core.js").display());
    let shape_script = format!(
        "import fs from 'node:fs'; \
         import {{ VALID_NODE_KINDS }} from {core_js_url:?}; \
         const data = JSON.parse(fs.readFileSync({:?}, 'utf8')); \
         for (const k of ['ok','pob2_rev','skilltree_rev','active_character','server_version']) {{ if (!(k in data.health)) process.exit(1); }} \
         if (!('active_slug' in data.characters) || !Array.isArray(data.characters.characters)) process.exit(1); \
         for (const k of ['tree_version','class','ascendancy','class_start_node_id','ascendancy_start_node_id','bounds','nodes','edges']) {{ if (!(k in data.geometry)) process.exit(1); }} \
         for (const n of data.geometry.nodes) {{ if (!VALID_NODE_KINDS.has(n.kind)) process.exit(1); }} \
         for (const k of ['character','milestone','spec','tree_state','staged_milestones','eval','audit','tree_progression','quest_tracker']) {{ if (!(k in data.overview)) process.exit(1); }} \
         for (const k of ['full_dps','total_dps','combined_dps','life','energy_shield','mana','total_ehp','phys_max_hit','fire_max_hit','cold_max_hit','lightning_max_hit','chaos_max_hit','spirit_unreserved','mana_unreserved']) {{ if (!(k in data.overview.eval.headline)) process.exit(1); }}",
        live_bundle_path.display().to_string()
    );
    let shape_check = Command::new("node")
        .args(["--input-type=module", "-e", &shape_script])
        .output()
        .expect("run node shape check");
    assert!(
        shape_check.status.success(),
        "web/core.js contract check failed on live Rust responses: {}",
        String::from_utf8_lossy(&shape_check.stderr)
    );

    let mut spec_copy =
        load_buildspec_input(&shadow_live_path.display().to_string(), None, Some(&paths))
            .expect("load spec")
            .spec;
    spec_copy.tree.nodes.push(candidate_node);
    if candidate_attr == Some("int") {
        spec_copy.tree.attributes.int.push(candidate_node);
    }
    let tmp_spec_path = tempdir.path().join("toggle_check.toml");
    fs::write(&tmp_spec_path, toml::to_string_pretty(&spec_copy).unwrap()).unwrap();
    let primary_ws = spec_copy.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(&spec_copy, primary_ws);
    let direct_eval = {
        let mut sup = srv.state.supervisor.lock().expect("sup lock");
        evaluate_with_supervisor(
            &paths,
            &mut sup,
            &tmp_spec_path.display().to_string(),
            &EvalOptions {
                milestone: Some(spec_copy.meta.milestone.clone()),
                weapon_set: Some(primary_ws),
                main_socket_group: Some(primary_group),
            },
        )
        .expect("direct evaluate")
    };
    let expected_full_dps = direct_eval
        .outputs
        .get("FullDPS")
        .and_then(|v| v.as_f64())
        .expect("direct FullDPS");

    let disconnected_node = shadow_nodes
        .iter()
        .find(|n| {
            let id = n["id"].as_u64().unwrap() as u32;
            !allocated_all.contains(&id)
                && n["ascendancy_id"].is_null()
                && matches!(n["kind"].as_str(), Some("small" | "notable"))
                && adj
                    .get(&id)
                    .is_some_and(|nbrs| nbrs.iter().all(|nb| !allocated_all.contains(nb)))
        })
        .expect("disconnected node")["id"]
        .as_u64()
        .unwrap() as u32;

    let illegal_save = http_request(
        addr,
        "POST",
        "/api/characters/shadow-endgame/live/tree",
        Some(&json!({ "toggle_node": { "node_id": disconnected_node, "allocated": true } })),
    );
    assert_eq!(illegal_save.status, 422, "body={}", illegal_save.text());
    let illegal_save_json = illegal_save.json();
    assert_eq!(illegal_save_json["code"], "TREE_ILLEGAL");
    assert!(
        illegal_save_json["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["code"] == "DISCONNECTED_NODE"),
        "expected DISCONNECTED_NODE violation, got {:?}",
        illegal_save_json["violations"]
    );

    let legal_save = http_request(
        addr,
        "POST",
        "/api/characters/shadow-endgame/live/tree",
        Some(&json!({
            "toggle_node": {
                "node_id": candidate_node,
                "allocated": true,
                "pool": "set0",
                "attribute": candidate_attr,
            }
        })),
    );
    assert_eq!(legal_save.status, 200, "body={}", legal_save.text());
    let saved_overview = legal_save.json();
    let saved_set0: HashSet<u32> = saved_overview["tree_state"]["set0"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap() as u32)
        .collect();
    assert!(saved_set0.contains(&candidate_node));
    for asc in &asc_orig {
        assert!(
            saved_overview["tree_state"]["ascendancy"]
                .as_array()
                .unwrap()
                .contains(&json!(asc)),
            "toggling a passive dropped ascendancy node {asc}"
        );
    }
    let saved_full_dps = saved_overview["eval"]["headline"]["full_dps"]
        .as_f64()
        .unwrap();
    assert!(
        (saved_full_dps - expected_full_dps).abs() <= 1.0,
        "live full_dps after the toggle ({saved_full_dps}) should match a direct PoB2 eval ({expected_full_dps})"
    );
    assert!(
        BuildSpec::from_file(&shadow_live_path)
            .expect("reload live.toml")
            .tree
            .nodes
            .contains(&candidate_node)
    );
    let helmet_raw = fs::read_to_string(fixture_path("items/rare_helmet_upgrade.txt"))
        .expect("read rare_helmet_upgrade.txt");
    let item_eval = http_request(
        addr,
        "POST",
        "/api/characters/shadow-endgame/item-eval",
        Some(&json!({
            "raw_text": helmet_raw,
            "slot": "Helmet"
        })),
    );
    assert_eq!(item_eval.status, 200, "body={}", item_eval.text());
    let ie_json = item_eval.json();
    assert!(ie_json["verdict"].is_string());
    assert!(
        !ie_json["report"]["weapon_sets"]
            .as_array()
            .unwrap()
            .is_empty(),
        "expected non-empty weapon_sets in ItemEvalReport"
    );
    assert!(
        character_dir(&paths, "shadow-endgame")
            .unwrap()
            .join("loot_evals.jsonl")
            .is_file()
    );

    let supports_resp = http_request(
        addr,
        "POST",
        "/api/characters/shadow-endgame/supports",
        Some(&json!({ "group_index": 1, "top": 5 })),
    );
    assert_eq!(supports_resp.status, 200, "body={}", supports_resp.text());
    let supp_json = supports_resp.json();
    assert!(
        !supp_json["rankings"].as_array().unwrap().is_empty(),
        "expected non-empty support gem rankings"
    );

    let live_before_opt =
        fs::read_to_string(&shadow_live_path).expect("read live.toml before optional supports");
    let opt_supports_resp = http_request(
        addr,
        "POST",
        "/api/characters/shadow-endgame/supports",
        Some(&json!({
            "gem_id": "Metadata/Items/Gem/SkillGemVineArrow",
            "stat_set": 2,
            "top": 5
        })),
    );
    assert_eq!(
        opt_supports_resp.status,
        200,
        "body={}",
        opt_supports_resp.text()
    );
    let opt_supp_json = opt_supports_resp.json();
    assert_eq!(opt_supp_json["group_label"], "Vine Arrow");
    assert_eq!(opt_supp_json["active_stat_set_index"], 2);
    assert_eq!(opt_supp_json["active_stat_set_label"], "Vines");
    assert!(
        !opt_supp_json["rankings"].as_array().unwrap().is_empty(),
        "expected non-empty optional gem support rankings"
    );
    assert_eq!(
        fs::read_to_string(&shadow_live_path).expect("read live.toml after optional supports"),
        live_before_opt,
        "optional support ranking must not mutate live.toml"
    );
    let bad_opt_resp = http_request(
        addr,
        "POST",
        "/api/characters/shadow-endgame/supports",
        Some(&json!({ "gem_id": "Metadata/Items/Gems/SupportGemBrutality" })),
    );
    assert_eq!(bad_opt_resp.status, 400);

    let sens_resp = http_request(
        addr,
        "POST",
        "/api/characters/shadow-endgame/sensitivity",
        Some(&json!({})),
    );
    assert_eq!(sens_resp.status, 200, "body={}", sens_resp.text());
    let sens_json = sens_resp.json();
    assert_eq!(
        sens_json["probes"].as_array().unwrap().len(),
        poe2lab::optimizer::default_sensitivity_probes().len()
    );

    let export_resp = http_request(
        addr,
        "POST",
        "/api/characters/shadow-endgame/export",
        Some(&json!({ "install": false })),
    );
    assert_eq!(export_resp.status, 200, "body={}", export_resp.text());
    let exp_json = export_resp.json();
    assert!(!exp_json["share_code"].as_str().unwrap().is_empty());
    let files = exp_json["files"].as_array().unwrap();
    assert!(!files.is_empty());
    for f in files {
        assert!(Path::new(f.as_str().unwrap()).is_file());
    }
    let act1_export_resp = http_request(
        addr,
        "POST",
        "/api/characters/shadow-endgame/export",
        Some(&json!({ "install": false, "milestone": "act1" })),
    );
    assert_eq!(
        act1_export_resp.status,
        200,
        "body={}",
        act1_export_resp.text()
    );
    let act1_share_code = act1_export_resp.json()["share_code"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!act1_share_code.is_empty());
    assert_ne!(act1_share_code, exp_json["share_code"].as_str().unwrap());

    let html_out = tempdir.path().join("snapshot.html");
    let export_report = export_standalone_html(&srv.state, &html_out, Some("shadow-endgame"))
        .expect("export standalone HTML");
    assert_eq!(export_report.characters_embedded, 2);
    assert_eq!(export_report.active_slug.as_deref(), Some("shadow-endgame"));

    let html_content = fs::read_to_string(&html_out).expect("read exported HTML");
    assert!(html_content.contains("<style>"));
    assert!(!html_content.contains(r#"<link rel="stylesheet" href="styles.css" />"#));
    assert!(!html_content.contains(r#"<script type="module" src="app.js"></script>"#));
    assert!(html_content.contains("window.__POE2LAB_BOOTSTRAP__ = "));
    assert!(!html_content.contains("updated note </script>"));
    assert!(html_content.contains(r"updated note \u003c/script\u003e safe"));

    let scripts = extract_inline_scripts(&html_content);
    assert_eq!(
        scripts.len(),
        2,
        "expected bootstrap + bundled JS <script> blocks"
    );
    let bootstrap_json_str = scripts[0]
        .strip_prefix("window.__POE2LAB_BOOTSTRAP__ = ")
        .and_then(|s| s.strip_suffix(';'))
        .expect("extract offline bootstrap JSON");
    let bootstrap_val: Value =
        serde_json::from_str(bootstrap_json_str).expect("parse offline bootstrap JSON");
    assert!(
        bootstrap_val["tree_assets"]["images"]["skills"]
            .as_str()
            .is_some_and(|s| s.starts_with("data:image/webp;base64,"))
    );
    assert!(
        bootstrap_val["tree_assets"]["images"]["background-shadow"]
            .as_str()
            .is_some_and(|s| s.starts_with("data:image/webp;base64,"))
    );
    assert!(
        bootstrap_val["tree_assets"]["images"]["background-witch"]
            .as_str()
            .is_some_and(|s| s.starts_with("data:image/webp;base64,"))
    );
    assert!(bootstrap_val["tree_assets"]["manifests"]["frame"]["frames"].is_object());
    assert_eq!(
        bootstrap_val["overviews_by_milestone"]["shadow-endgame"]["act1"]["milestone"],
        "act1"
    );
    assert_eq!(
        bootstrap_val["overviews_by_milestone"]["shadow-endgame"]["act1"]["spec"]["character"]["level"],
        92
    );
    assert_eq!(
        bootstrap_val["overviews_by_milestone"]["shadow-endgame"]["endgame"]["spec"]["character"]["level"],
        92
    );

    let bundle_check_path = tempdir.path().join("bundle_check.js");
    fs::write(&bundle_check_path, &scripts[1]).expect("write bundle_check.js");
    let node_check = Command::new("node")
        .arg("--check")
        .arg(&bundle_check_path)
        .output()
        .expect("run node --check on bundled HTML JS");
    assert!(
        node_check.status.success(),
        "node --check failed on inlined JS: {}",
        String::from_utf8_lossy(&node_check.stderr)
    );

    srv.shutdown();
}

#[test]
fn cli_ui_export_html_produces_valid_offline_bundle() {
    let (tempdir, paths) = create_temp_workspace();
    let fixture_spec = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let created = poe2lab::character::create_character(
        &paths,
        poe2lab::character::CreateCharacterOptions {
            slug: "cli-shadow".to_string(),
            display_name: Some("CLI Shadow".to_string()),
            class: None,
            ascendancy: None,
            league: None,
            current_level: None,
            current_milestone: None,
            guardrail_profile: None,
            from: Some(fixture_spec.display().to_string()),
            tags: vec![],
            notes: None,
            activate: true,
        },
    )
    .expect("create cli-shadow");
    assert_eq!(created.slug, "cli-shadow");

    let html_path = tempdir.path().join("cli_snapshot.html");
    let output = poe2lab_cmd()
        .current_dir(tempdir.path())
        .args([
            "--json",
            "ui",
            "--char",
            "cli-shadow",
            "--export-html",
            html_path.to_str().unwrap(),
        ])
        .output()
        .expect("run poe2lab ui --export-html");

    assert!(
        output.status.success(),
        "CLI failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value =
        serde_json::from_slice(&output.stdout).expect("JSON report from poe2lab ui --export-html");
    assert_eq!(report["active_slug"], "cli-shadow");
    assert_eq!(report["characters_embedded"], 1);
    assert!(html_path.is_file());
    let html = fs::read_to_string(&html_path).unwrap();
    assert!(html.contains("window.__POE2LAB_BOOTSTRAP__ = "));
    assert!(html.contains("cli-shadow"));
}

struct SseClient {
    reader: BufReader<TcpStream>,
    status: u16,
    headers: BTreeMap<String, String>,
    chunked: bool,
    buf: String,
}

impl SseClient {
    fn connect(addr: SocketAddr, path: &str) -> Self {
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
            .unwrap_or_else(|e| panic!("SSE connect {addr}: {e}"));
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("set SSE read timeout");
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .expect("set SSE write timeout");
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {addr}\r\nAccept: text/event-stream\r\nAccept-Encoding: gzip\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).expect("write SSE request");
        stream.flush().expect("flush SSE request");

        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader
            .read_line(&mut status_line)
            .expect("read SSE status line");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .expect("SSE HTTP status code")
            .parse()
            .expect("numeric SSE status");

        let mut headers = BTreeMap::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).expect("read SSE header line");
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let chunked = headers
            .get("transfer-encoding")
            .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
        Self {
            reader,
            status,
            headers,
            chunked,
            buf: String::new(),
        }
    }

    fn read_chunk(&mut self) -> io::Result<Option<String>> {
        if !self.chunked {
            let mut line = String::new();
            let n = self.reader.read_line(&mut line)?;
            return Ok((n > 0).then_some(line));
        }
        let mut size_line = String::new();
        let n = self.reader.read_line(&mut size_line)?;
        if n == 0 {
            return Ok(None);
        }
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("bad SSE chunk size {size_line:?}: {e}"),
            )
        })?;
        if size == 0 {
            let mut trailer = String::new();
            let _ = self.reader.read_line(&mut trailer);
            return Ok(None);
        }
        let mut data = vec![0u8; size];
        self.reader.read_exact(&mut data)?;
        let mut crlf = [0u8; 2];
        self.reader.read_exact(&mut crlf)?;
        Ok(Some(String::from_utf8_lossy(&data).into_owned()))
    }

    fn next_event(&mut self) -> Option<(String, Value)> {
        loop {
            if let Some(idx) = self.buf.find("\n\n") {
                let frame = self.buf[..idx].to_string();
                self.buf.drain(..idx + 2);
                let mut event_name = "message".to_string();
                let mut data_lines = Vec::new();
                for line in frame.lines() {
                    if let Some(ev) = line.strip_prefix("event:") {
                        event_name = ev.trim().to_string();
                    } else if let Some(d) = line.strip_prefix("data:") {
                        data_lines.push(d.trim_start());
                    }
                }
                if !data_lines.is_empty() {
                    let payload: Value = serde_json::from_str(&data_lines.join("\n"))
                        .unwrap_or_else(|e| panic!("invalid SSE JSON frame {frame:?}: {e}"));
                    return Some((event_name, payload));
                }
                continue;
            }
            let chunk = self.read_chunk().expect("read SSE chunk")?;
            self.buf.push_str(&chunk.replace("\r\n", "\n"));
        }
    }

    fn wait_for_event(&mut self, expected: &str) -> Value {
        for _ in 0..16 {
            let (name, payload) = self
                .next_event()
                .unwrap_or_else(|| panic!("SSE stream ended before event '{expected}'"));
            if name == expected {
                return payload;
            }
        }
        panic!("did not observe SSE event '{expected}' within 16 frames");
    }
}

#[test]
fn companion_routes_sse_snapshot_clipboard_upstream_and_graceful_shutdown() {
    let (_tempdir, paths) = create_temp_workspace();
    let TestUiServer {
        rt,
        state,
        handle,
        addr,
    } = TestUiServer::start(paths.clone());
    assert!(probe_existing_ui_server(addr.port()));

    let fixture_spec = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let create_resp = http_request(
        addr,
        "POST",
        "/api/characters",
        Some(&json!({
            "slug": "shadow-comp",
            "display_name": "Shadow Companion",
            "from": fixture_spec.display().to_string(),
            "activate": true
        })),
    );
    assert_eq!(create_resp.status, 201, "body={}", create_resp.text());

    let create_leveling = http_request(
        addr,
        "POST",
        "/api/characters",
        Some(&json!({
            "slug": "sorc-leveling",
            "display_name": "Sorc Leveling",
            "class": "Sorceress",
            "current_level": 12,
            "current_milestone": "act1",
            "activate": false
        })),
    );
    assert_eq!(
        create_leveling.status,
        201,
        "body={}",
        create_leveling.text()
    );

    let bind_ign = http_request(
        addr,
        "PATCH",
        "/api/characters/sorc-leveling",
        Some(&json!({ "in_game_name": "SorcRunner" })),
    );
    assert_eq!(bind_ign.status, 200, "body={}", bind_ign.text());
    assert_eq!(bind_ign.json()["in_game_name"], "SorcRunner");

    let (hud_bridge, hud_log) = HudOverlayBridge::new_recording();
    state.companion.replace_hud_bridge(hud_bridge);

    let initial_comp = http_request(addr, "GET", "/api/companion", None);
    assert_eq!(initial_comp.status, 200);
    let comp_json = initial_comp.json();
    assert_eq!(comp_json["companion_mode"], false);
    assert_eq!(comp_json["watch_enabled"], false);
    assert_eq!(comp_json["auto_install_build"], false);
    assert_eq!(comp_json["client_log_enabled"], false);
    assert_eq!(comp_json["hud_overlay_enabled"], false);
    assert_eq!(comp_json["audio_cues_enabled"], false);
    assert_eq!(comp_json["hud_corner"], "top_right");
    assert!(comp_json["poe2_display"].is_object());
    assert!(comp_json["pending_share_code"].is_null());

    let mut sse = SseClient::connect(addr, "/api/events");
    assert_eq!(sse.status, 200);
    assert!(
        sse.headers
            .get("content-type")
            .is_some_and(|v| v.starts_with("text/event-stream"))
    );
    assert!(!sse.headers.contains_key("content-encoding"));

    let (init_ev, init_payload) = sse.next_event().expect("initial companion_state SSE frame");
    assert_eq!(init_ev, "companion_state");
    assert_eq!(init_payload["watch_enabled"], false);
    assert_eq!(init_payload["auto_install_build"], false);

    let fake_planner_dir = paths.root.join("fake_build_planner");
    fs::create_dir_all(&fake_planner_dir).expect("create fake_build_planner dir");
    fs::write(
        paths.root.join("poe2lab.toml"),
        format!(
            "[export]\nbuild_planner_dir = {:?}\n",
            fake_planner_dir.display().to_string()
        ),
    )
    .expect("write isolated poe2lab.toml");

    let toggled = http_request(
        addr,
        "POST",
        "/api/companion",
        Some(&json!({
            "watch_enabled": true,
            "auto_install_build": true,
            "client_log_enabled": true,
            "hud_overlay_enabled": true,
            "audio_cues_enabled": true,
            "hud_corner": "bottom_right"
        })),
    );
    assert_eq!(toggled.status, 200, "body={}", toggled.text());
    let toggled_json = toggled.json();
    assert_eq!(toggled_json["watch_enabled"], true);
    assert_eq!(toggled_json["auto_install_build"], true);
    assert_eq!(toggled_json["client_log_enabled"], true);
    assert_eq!(toggled_json["hud_overlay_enabled"], true);
    assert_eq!(toggled_json["audio_cues_enabled"], true);
    assert_eq!(toggled_json["hud_corner"], "bottom_right");

    let live_state_ev = sse.wait_for_event("companion_state");
    assert_eq!(live_state_ev["watch_enabled"], true);
    assert_eq!(live_state_ev["auto_install_build"], true);
    assert_eq!(live_state_ev["client_log_enabled"], true);
    assert_eq!(live_state_ev["hud_overlay_enabled"], true);
    assert_eq!(live_state_ev["audio_cues_enabled"], true);
    assert_eq!(live_state_ev["hud_corner"], "bottom_right");

    let hud_test = http_request(
        addr,
        "POST",
        "/api/companion/hud-test",
        Some(&json!({ "corner": "bottom_right" })),
    );
    assert_eq!(hud_test.status, 200, "body={}", hud_test.text());
    let hud_test_json = hud_test.json();
    assert_eq!(hud_test_json["ok"], true);
    assert_eq!(hud_test_json["dispatched"], true);
    assert_eq!(hud_test_json["corner"], "bottom_right");
    assert_eq!(hud_test_json["toast"]["kind"], "info");

    handle_client_log_event(
        &state,
        ClientLogEvent::ZoneEntered {
            timestamp: "2026/12/13 14:10:00".to_string(),
            area_id: "G2_3".to_string(),
            area_level: 28,
            inferred_milestone: Some("act2".to_string()),
        },
    );
    let zone_ev = sse.wait_for_event("zone_entered");
    assert_eq!(zone_ev["area_id"], "G2_3");
    assert_eq!(zone_ev["area_level"], 28);

    handle_client_log_event(
        &state,
        ClientLogEvent::SceneChanged {
            timestamp: "2026/12/13 14:10:01".to_string(),
            area_name: "Vastiri Outskirts".to_string(),
        },
    );
    let named_zone_ev = sse.wait_for_event("zone_entered");
    assert_eq!(named_zone_ev["area_id"], "G2_3");
    assert_eq!(named_zone_ev["area_name"], "Vastiri Outskirts");

    handle_client_log_event(
        &state,
        ClientLogEvent::LevelUp {
            timestamp: "2026/12/13 14:11:00".to_string(),
            character_name: "SorcRunner".to_string(),
            class_name: "Sorceress".to_string(),
            level: 24,
        },
    );
    let lvl_ev = sse.wait_for_event("level_up");
    assert_eq!(lvl_ev["slug"], "sorc-leveling");
    assert_eq!(lvl_ev["level"], 24);
    assert_eq!(lvl_ev["current_milestone"], "act2");
    assert_eq!(lvl_ev["milestone_updated"], true);
    let lvl_auto = sse.wait_for_event("build_auto_installed");
    assert_eq!(lvl_auto["slug"], "sorc-leveling");
    assert_eq!(lvl_auto["ok"], true);
    let reloaded_prof = load_character(&paths, "sorc-leveling").expect("reload sorc-leveling");
    assert_eq!(reloaded_prof.current_level, 24);
    assert_eq!(reloaded_prof.current_milestone, "act2");

    handle_client_log_event(
        &state,
        ClientLogEvent::PlayerSlain {
            timestamp: "2026/12/13 14:12:00".to_string(),
            character_name: "SorcRunner".to_string(),
        },
    );
    let slain_ev = sse.wait_for_event("player_slain");
    assert_eq!(slain_ev["slug"], "sorc-leveling");
    assert_eq!(slain_ev["area_id"], "G2_3");
    assert_eq!(slain_ev["area_name"], "Vastiri Outskirts");
    assert_eq!(slain_ev["area_level"], 28);
    assert_eq!(slain_ev["entry"]["auto_logged"], true);
    assert_eq!(slain_ev["entry"]["damage_type"], "unknown");
    assert_eq!(slain_ev["entry"]["source"], "Vastiri Outskirts (Lv 28)");
    assert!(
        !slain_ev["entry"]["implicated_floors"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let death_id = slain_ev["death_id"].as_str().expect("auto-logged death_id");

    let f8_shot = paths.root.join("screenshot-0001.png");
    fs::write(&f8_shot, common::MINIMAL_PNG).expect("write F8 screenshot");
    let captured = capture_screenshot_file_for_death(&paths, "sorc-leveling", death_id, &f8_shot)
        .expect("capture F8 screenshot");
    attach_captured_death_screenshot(&state, captured);
    let death_log = default_death_log_path(&paths, "sorc-leveling").expect("death log path");
    let deaths = read_death_entries(&death_log).expect("read deaths.jsonl");
    assert_eq!(deaths.len(), 1);
    assert_eq!(deaths[0].id.as_deref(), Some(death_id));
    assert_eq!(
        deaths[0].screenshot_file,
        Some(format!("{death_id}.png")),
        "the F8 screenshot must be linked from the logged death"
    );

    let loaded_fixture = load_buildspec_input(
        &fixture_spec.display().to_string(),
        Some("endgame"),
        Some(&paths),
    )
    .expect("load fixture spec");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones");
    let ms_ctx = milestones
        .get("endgame")
        .expect("endgame milestone")
        .to_milestone_context();
    let fixture_xml = buildspec_to_xml(&loaded_fixture.spec, &ms_ctx).expect("render XML");
    let real_share_code = encode_share_code(&fixture_xml).expect("encode share code");

    handle_clipboard_event(
        &state,
        CompanionClipboardEvent::Payload {
            source_app: Some("PathOfBuilding".to_string()),
            payload: ClipboardPayload::Pob2ShareCode {
                code: real_share_code.clone(),
                preview: ShareCodePreview {
                    class: loaded_fixture.spec.character.class.clone(),
                    ascendancy: Some(loaded_fixture.spec.character.ascendancy.clone()),
                    level: loaded_fixture.spec.character.level,
                    passive_count: loaded_fixture.spec.tree.nodes.len(),
                },
            },
        },
    );
    let share_ev = sse.wait_for_event("share_code_detected");
    assert_eq!(share_ev["code"], real_share_code);
    assert_eq!(share_ev["source_app"], "PathOfBuilding");
    let live_path = character_dir(&paths, "shadow-comp")
        .unwrap()
        .join("live.toml");
    assert!(!live_path.exists());

    let snap_resp = http_request(
        addr,
        "POST",
        "/api/characters/shadow-comp/snapshot-clipboard",
        Some(&json!({ "note": "confirmed from companion test" })),
    );
    assert_eq!(snap_resp.status, 200, "body={}", snap_resp.text());
    let snap_json = snap_resp.json();
    assert_eq!(snap_json["slug"], "shadow-comp");
    assert_eq!(snap_json["entry"]["note"], "confirmed from companion test");
    assert!(live_path.is_file());
    let after_snap_state = sse.wait_for_event("companion_state");
    assert!(after_snap_state["pending_share_code"].is_null());

    let helmet_raw = fs::read_to_string(fixture_path("items/rare_helmet_upgrade.txt"))
        .expect("read rare_helmet_upgrade.txt");
    handle_clipboard_event(
        &state,
        CompanionClipboardEvent::Payload {
            source_app: Some("PathOfExileSteam".to_string()),
            payload: ClipboardPayload::Poe2Item(helmet_raw),
        },
    );
    let loot_ev = sse.wait_for_event("loot_eval");
    assert_eq!(loot_ev["slug"], "shadow-comp");
    assert!(loot_ev["verdict"].is_string());

    let recorded_hud = hud_log.lock().unwrap();
    assert!(
        recorded_hud
            .iter()
            .any(|(t, o)| t.kind == HudToastKind::Info && o.corner == HudCorner::BottomRight),
        "expected HUD test preview toast"
    );
    assert!(
        recorded_hud
            .iter()
            .any(|(t, _)| t.kind == HudToastKind::ZoneQuest && t.chime == Some(HudChime::Quest)),
        "expected zone_quest milestone HUD toast"
    );
    assert!(
        recorded_hud
            .iter()
            .any(|(t, _)| t.kind == HudToastKind::LevelUp && t.chime == Some(HudChime::LevelUp)),
        "expected level_up HUD toast"
    );
    assert!(
        recorded_hud
            .iter()
            .any(|(t, _)| t.kind == HudToastKind::Death
                && t.subtitle
                    .as_deref()
                    .is_some_and(|s| s.contains("Vastiri Outskirts"))),
        "expected death HUD toast with area"
    );
    assert!(
        recorded_hud
            .iter()
            .any(|(t, _)| t.kind == HudToastKind::LootEval
                && t.metrics.iter().any(|m| m.starts_with("Survival (EHP) +"))),
        "expected loot_eval HUD toast with the helmet's EHP gain"
    );
    drop(recorded_hud);
    assert!(
        character_dir(&paths, "shadow-comp")
            .unwrap()
            .join("loot_evals.jsonl")
            .is_file()
    );

    let live_tree_save = http_request(
        addr,
        "POST",
        "/api/characters/shadow-comp/live/tree",
        Some(&json!({ "toggle_node": { "node_id": 16705, "allocated": false } })),
    );
    assert_eq!(live_tree_save.status, 200, "body={}", live_tree_save.text());
    let tree_ev = sse.wait_for_event("live_updated");
    assert_eq!(tree_ev["slug"], "shadow-comp");
    assert_eq!(tree_ev["kind"], "tree");

    let blocking_file = paths.root.join("not_a_directory");
    fs::write(&blocking_file, "file").expect("write blocking file");
    fs::write(
        paths.root.join("poe2lab.toml"),
        format!(
            "[export]\nbuild_planner_dir = {:?}\n",
            blocking_file.display().to_string()
        ),
    )
    .expect("update poe2lab.toml to trigger install error");
    handle_client_log_event(
        &state,
        ClientLogEvent::LevelUp {
            timestamp: "2026/12/13 14:20:00".to_string(),
            character_name: "SorcRunner".to_string(),
            class_name: "Sorceress".to_string(),
            level: 25,
        },
    );
    let fail_ev = sse.wait_for_event("build_auto_installed");
    assert_eq!(fail_ev["slug"], "sorc-leveling");
    assert_eq!(fail_ev["ok"], false);
    assert!(fail_ev["error"].as_str().is_some_and(|s| !s.is_empty()));

    let upstream_resp = http_request(addr, "GET", "/api/upstream/status", None);
    assert_eq!(upstream_resp.status, 200);
    let upstream_json = upstream_resp.json();
    assert_eq!(upstream_json["checking"], false);
    assert_eq!(upstream_json["applying"], false);
    assert_eq!(upstream_json["update_available"], false);
    assert!(
        !upstream_json["current_pob2_rev"]
            .as_str()
            .unwrap()
            .is_empty()
    );
    assert!(
        !upstream_json["current_skilltree_rev"]
            .as_str()
            .unwrap()
            .is_empty()
    );

    let shutdown_resp = http_request(addr, "POST", "/api/session/shutdown", Some(&json!({})));
    assert_eq!(shutdown_resp.status, 200, "body={}", shutdown_resp.text());
    assert_eq!(shutdown_resp.json()["shutting_down"], true);

    assert!(sse.next_event().is_none());

    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), handle.wait())
            .await
            .expect("server handle must terminate promptly after POST /api/session/shutdown")
            .expect("clean server exit");
    });

    assert!(!probe_existing_ui_server(addr.port()));

    shutdown_app_supervisor(state);
}

#[test]
fn ui_diagnostics_logs_api_errors_and_client_telemetry_end_to_end() {
    let (_dir, paths) = create_temp_workspace();
    let log_path = paths.root.join("app.jsonl");
    let store = Arc::new(LogStore::new("ui", Some(log_path.clone())));
    let state = Arc::new(
        AppState::initialize(paths, Duration::from_secs(30), Duration::from_secs(30))
            .expect("initialize AppState")
            .with_log_store(store),
    );
    let srv = TestUiServer::from_state(state);
    let addr = srv.addr;

    let missing = http_request(addr, "GET", "/api/characters/no-such-char/overview", None);
    assert_eq!(missing.status, 404);
    assert!(missing.headers.contains_key("x-request-id"));

    let ingest = http_request(
        addr,
        "POST",
        "/api/client-log",
        Some(&json!({
            "events": [
                {
                    "level": "error",
                    "kind": "window_error",
                    "message": "TypeError: canvas ctx null",
                    "url": "http://127.0.0.1:3737/tree-canvas.js",
                    "line": 42,
                    "col": 9,
                    "stack": "TypeError: canvas ctx null\n at render (tree-canvas.js:42:9)",
                    "page_session_id": "pg-test-1"
                },
                {
                    "level": "warn",
                    "kind": "sprite_error",
                    "message": "Tree sprite asset failed (skills): manifest missing",
                    "url": "/tree-assets/skills.json"
                }
            ]
        })),
    );
    assert_eq!(ingest.status, 202, "body={}", ingest.text());
    assert_eq!(ingest.json()["accepted"], 2);
    assert_eq!(ingest.json()["dropped"], 0);

    let logs_before_diag = http_request(addr, "GET", "/api/logs?level=warn", None);
    assert_eq!(logs_before_diag.status, 200);
    let logs_json = logs_before_diag.json();
    assert_eq!(logs_json["warn_count"], 2);
    assert_eq!(logs_json["error_count"], 1);
    assert_eq!(logs_json["client_error_count"], 2);
    let entries = logs_json["entries"].as_array().expect("entries array");
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0]["target"], "poe2lab::http");
    assert_eq!(entries[0]["fields"]["error_code"], "NOT_FOUND");
    assert_eq!(entries[1]["target"], "poe2lab::browser");
    assert_eq!(entries[1]["level"], "ERROR");
    assert_eq!(entries[2]["fields"]["kind"], "sprite_error");

    let first_seq = entries[0]["seq"].as_u64().expect("seq");
    let browser_after = http_request(
        addr,
        "GET",
        &format!("/api/logs?since_seq={first_seq}&target=browser&level=error"),
        None,
    );
    assert_eq!(browser_after.status, 200);
    let filtered = browser_after.json()["entries"]
        .as_array()
        .expect("filtered array")
        .clone();
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0]["message"], "TypeError: canvas ctx null");

    let diag = http_request(addr, "GET", "/api/diagnostics", None);
    assert_eq!(diag.status, 200);
    let diag_json = diag.json();
    assert_eq!(diag_json["ok"], true);
    assert_eq!(
        diag_json["logs"]["log_file"],
        log_path.display().to_string()
    );
    assert_eq!(diag_json["logs"]["error_count"], 1);
    assert_eq!(diag_json["logs"]["client_error_count"], 2);
    assert!(diag_json["worker"]["lock_busy"].is_boolean());

    let logs_after_polls = http_request(addr, "GET", "/api/logs?level=info", None);
    assert_eq!(
        logs_after_polls.json()["latest_seq"],
        logs_json["latest_seq"],
        "polling /api/logs and /api/diagnostics must not spam log entries"
    );

    let raw_jsonl = fs::read_to_string(&log_path).expect("read jsonl file");
    let file_lines: Vec<Value> = raw_jsonl
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid jsonl line"))
        .collect();
    assert_eq!(file_lines.len(), 3);

    srv.shutdown();
}

#[test]
fn audit_ui_geometry_base_ascendancy_id_variant_coverage_and_live_save_rejection() {
    let (_tempdir, paths) = create_temp_workspace();
    let graph = poe2lab::tree::PassiveGraph::load_from_workspace(&paths).expect("load graph");
    let db = poe2lab::db::IndexDb::open_readonly(&poe2lab::db::default_db_path(&paths))
        .expect("open db");
    let data_bytes = fs::read(paths.skilltree_dir().join("data.json")).expect("read data.json");
    let cache = poe2lab::ui::TreeGeometryCache::load_from_data_json_bytes(&data_bytes, &graph, &db)
        .expect("load geometry cache");
    let witch3b = cache
        .get_or_build(&graph, "Witch", Some("Witch3b"))
        .expect("build Witch3b geometry");
    assert_eq!(
        witch3b.base_ascendancy_id.as_deref(),
        Some("Witch3"),
        "Abyssal Lich (Witch3b) must expose base_ascendancy_id=Witch3 for ascendancy zoom"
    );
    let shadow_geom = cache
        .get_or_build(&graph, "Shadow", Some("Shadow2"))
        .expect("build Shadow2 geometry");
    let variant_node = shadow_geom
        .nodes
        .iter()
        .find(|n| !n.variant_effects.is_empty())
        .expect("expected variant node in Shadow geometry");
    assert!(
        variant_node
            .variant_effects
            .iter()
            .any(|v| v.coverage != "no_lines"),
        "variant options must carry PoB2 coverage metadata: {:?}",
        variant_node.variant_effects
    );
}

#[test]
fn audit_ui_overview_propagates_passive_coverage_and_guards_headline_spec_reuse() {
    let (_tempdir, paths) = create_temp_workspace();
    let fixture_spec = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let mut spec = BuildSpec::from_file(&fixture_spec).expect("load shadow spec");
    let amulet = spec
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Amulet"))
        .expect("shadow amulet");
    amulet.raw = "Rarity: RARE\nDusk Pendant\nSolar Amulet\nLevelReq: 30\nImplicits: 2\n{enchant}Allocates Zarokh's Gift\n+15 to Spirit\n+85 to maximum Life\n+25 to Spirit\n+18 to all Attributes\n+30% to Fire Resistance\n+28% to Cold Resistance\n".to_string();

    let seeded_path = paths.root.join("seeded_shadow.toml");
    fs::write(&seeded_path, spec.to_toml_string().expect("serialize")).expect("write seeded spec");
    create_character(
        &paths,
        CreateCharacterOptions {
            slug: "shadow-cov".to_string(),
            display_name: Some("Shadow Coverage".to_string()),
            class: None,
            ascendancy: None,
            league: None,
            current_level: None,
            current_milestone: None,
            guardrail_profile: None,
            from: Some(seeded_path.display().to_string()),
            tags: Vec::new(),
            notes: None,
            activate: true,
        },
    )
    .expect("create shadow-cov character");
    let live_spec_path = character_dir(&paths, "shadow-cov")
        .unwrap()
        .join("live.toml");
    fs::copy(&seeded_path, &live_spec_path).expect("seed live.toml with the Zarokh amulet build");

    let state = AppState::initialize(
        paths.clone(),
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("initialize AppState");

    let ov_clean = compute_overview_sync(&state, "shadow-cov", Some("endgame"))
        .expect("compute clean overview");
    assert!(
        ov_clean.tree_state.anointed.contains(&11184),
        "reused primary_eval must propagate PoB2-granted passive coverage (Zarokh's Gift 11184), got {:?}",
        ov_clean.tree_state.anointed
    );

    spec.config
        .insert("conditionEnemyShocked".to_string(), ConfigValue::Bool(true));
    spec.uptime_claims.push(UptimeClaim {
        var: "conditionEnemyShocked".to_string(),
        value: ConfigValue::Bool(true),
        source: ClaimSource {
            kind: "gem".to_string(),
            id: "Metadata/Items/Gem/SkillGemFireball".to_string(),
        },
        uptime: 0.25,
    });
    fs::write(
        &live_spec_path,
        spec.to_toml_string().expect("serialize burst spec"),
    )
    .expect("write burst live.toml");

    let ov_burst = compute_overview_sync(&state, "shadow-cov", Some("endgame"))
        .expect("compute burst overview");
    assert_eq!(
        ov_burst.spec.config.get("conditionEnemyShocked"),
        Some(&ConfigValue::Bool(true))
    );
    let audit = ov_burst.audit.as_ref().expect("overview audit report");
    let headline = audit.headline_metrics.as_ref().expect("headline_metrics");
    let burst = audit.burst_metrics.as_ref().expect("burst_metrics");
    assert!(
        burst.full_dps > headline.full_dps,
        "burst_metrics.full_dps ({}) must exceed stripped headline_metrics.full_dps ({})",
        burst.full_dps,
        headline.full_dps
    );
    assert!(
        (ov_burst.eval.headline.full_dps - burst.full_dps).abs() <= 1e-2,
        "overview.eval.headline.full_dps ({}) must reflect unstripped OverviewResponse.spec ({}) instead of reusing burst-stripped primary_eval ({})",
        ov_burst.eval.headline.full_dps,
        burst.full_dps,
        headline.full_dps
    );
    assert!(
        ov_burst.tree_state.anointed.contains(&11184),
        "overview tree_state.anointed must retain Zarokh's Gift 11184"
    );

    let res = state.resources();
    let db = common::open_db();
    let audit_out = {
        let mut sup = state.supervisor.lock().expect("supervisor lock");
        audit_spec_with_eval_and_context(
            &mut sup,
            AuditResources {
                paths: &paths,
                graph: &res.graph,
                db: &db,
                keys: &res.keys,
                milestones: &res.milestones,
                guardrails: &res.guardrails,
                starter_profiles: &res.starter_profiles,
            },
            live_spec_path.display().to_string(),
            InputFormat::BuildSpecToml,
            &spec,
            &AuditOptions {
                profile: Some("balanced".to_string()),
                milestone: Some("endgame".to_string()),
                ..AuditOptions::default()
            },
            AuditContext {
                upstream: Some(&res.upstream),
                export_index: Some(&res.export_index),
                skip_milestone_db_verify: true,
            },
        )
        .expect("direct audit_spec_with_eval_and_context")
    };
    assert_ne!(audit_out.headline_spec.as_ref(), Some(&spec));
    let primary_eval = audit_out.primary_eval.expect("primary_eval");
    assert!(
        primary_eval
            .coverage
            .passives
            .iter()
            .any(|p| p.node_id == 11184),
        "primary_eval.coverage.passives must propagate active load coverage even after Pass 2 reload: {:?}",
        primary_eval.coverage.passives
    );

    if let Ok(sup_mutex) = Arc::try_unwrap(state.supervisor)
        && let Ok(sup) = sup_mutex.into_inner()
    {
        sup.shutdown().expect("shutdown supervisor");
    }
}

#[test]
fn live_tree_toggle_prunes_attributes_other_on_deallocate_and_reassign() {
    let (_tempdir, paths) = create_temp_workspace();

    let fixture_spec = fixture_path("regress/shadow_infiltrator_endgame.toml");
    create_character(
        &paths,
        CreateCharacterOptions {
            slug: "shadow-other".to_string(),
            display_name: Some("Shadow Other Attrs".to_string()),
            class: None,
            ascendancy: None,
            league: None,
            current_level: None,
            current_milestone: None,
            guardrail_profile: None,
            from: Some(fixture_spec.display().to_string()),
            tags: Vec::new(),
            notes: None,
            activate: true,
        },
    )
    .expect("create shadow-other character");
    let saved_path = character_dir(&paths, "shadow-other")
        .unwrap()
        .join("live.toml");
    let srv = TestUiServer::start(paths.clone());

    for (node_id, stale, toggle) in [
        (
            16705,
            "Defences",
            json!({ "node_id": 16705, "allocated": false }),
        ),
        (
            4203,
            "Damage",
            json!({ "node_id": 4203, "allocated": true, "pool": "set0", "attribute": "str" }),
        ),
    ] {
        let mut spec = BuildSpec::from_file(&fixture_spec).expect("load shadow spec");
        spec.tree.attributes.str.retain(|&id| id != node_id);
        spec.tree.attributes.dex.retain(|&id| id != node_id);
        spec.tree
            .attributes
            .other
            .insert(node_id, stale.to_string());
        fs::write(&saved_path, spec.to_toml_string().expect("serialize"))
            .expect("seed live.toml with an attributes.other choice");
        let resp = http_request(
            srv.addr,
            "POST",
            "/api/characters/shadow-other/live/tree",
            Some(&json!({ "toggle_node": toggle })),
        );
        assert_eq!(resp.status, 200, "body={}", resp.text());
        let saved = BuildSpec::from_file(&saved_path).expect("reload saved live.toml");
        assert!(
            saved.tree.attributes.other.is_empty(),
            "toggling {node_id} must prune its attributes.other entry, got {:?}",
            saved.tree.attributes.other
        );
        let reassigned = node_id == 4203;
        assert_eq!(saved.tree.attributes.str.contains(&node_id), reassigned);
        assert!(!saved.tree.weapon_set_2.contains(&node_id));
        assert_eq!(saved.tree.nodes.contains(&node_id), reassigned);
    }

    srv.shutdown();
}

#[test]
fn companion_adopts_fresh_character_and_offers_to_track_unknown_ones() {
    let (_tempdir, paths) = create_temp_workspace();
    let srv = TestUiServer::start(paths.clone());
    let state = Arc::clone(&srv.state);
    let new_witch = |slug: &str, level: u8| {
        create_character(
            &paths,
            CreateCharacterOptions {
                slug: slug.to_string(),
                class: Some("Witch".to_string()),
                current_level: Some(level),
                activate: true,
                ..Default::default()
            },
        )
        .expect("create witch profile");
    };
    let level_up = |name: &str, level: u8| {
        handle_client_log_event(
            &state,
            ClientLogEvent::LevelUp {
                timestamp: "2026/12/18 15:01:00".to_string(),
                character_name: name.to_string(),
                class_name: "Witch".to_string(),
                level,
            },
        );
    };

    new_witch("fresh-witch", 1);
    handle_client_log_event(
        &state,
        ClientLogEvent::PlayerSlain {
            timestamp: "2026/12/18 15:00:00".to_string(),
            character_name: "Ashling".to_string(),
        },
    );
    let deaths = read_death_entries(&default_death_log_path(&paths, "fresh-witch").unwrap())
        .expect("read fresh-witch deaths");
    assert_eq!(
        deaths.len(),
        1,
        "a death before the first level-up belongs to the active unbound profile"
    );
    assert_eq!(
        load_character(&paths, "fresh-witch").unwrap().in_game_name,
        None
    );

    level_up("Ashling", 2);
    let adopted = load_character(&paths, "fresh-witch").unwrap();
    assert_eq!(adopted.in_game_name.as_deref(), Some("Ashling"));
    assert_eq!(adopted.current_level, 2);

    update_character(
        &paths,
        "fresh-witch",
        UpdateCharacterOptions {
            current_level: Some(30),
            ..Default::default()
        },
    )
    .expect("overstate fresh-witch level");
    level_up("Ashling", 3);
    assert_eq!(
        load_character(&paths, "fresh-witch").unwrap().current_level,
        3,
        "Client.txt is the truth for a bound character's level"
    );

    new_witch("old-witch", 40);
    handle_client_log_event(
        &state,
        ClientLogEvent::Connected {
            timestamp: "2026/12/18 15:02:00".to_string(),
            host: "wdc.login.pathofexile2.com".to_string(),
        },
    );
    level_up("Newcomer", 2);
    let old = load_character(&paths, "old-witch").unwrap();
    assert_eq!(old.in_game_name, None);
    assert_eq!(old.current_level, 40);
    let notice = state.companion.status_snapshot().last_error;
    assert!(
        notice
            .as_deref()
            .is_some_and(|m| m.contains("Newcomer") && m.contains("old-witch")),
        "an unmatched character must be surfaced, got {notice:?}"
    );
    let offer = state.companion.status_snapshot().pending_new_character;
    assert_eq!(
        offer.as_ref().map(|o| (o.character_name.as_str(), o.level)),
        Some(("Newcomer", 2))
    );

    let tracked = http_request(
        srv.addr,
        "POST",
        "/api/companion/new-character",
        Some(&json!({ "character_name": "newcomer" })),
    );
    assert_eq!(tracked.status, 201, "body={}", tracked.text());
    let slug = tracked.json()["slug"].as_str().unwrap().to_string();
    let profile = load_character(&paths, &slug).unwrap();
    assert_eq!(
        (
            profile.in_game_name.as_deref(),
            profile.class.as_str(),
            profile.current_level
        ),
        (Some("Newcomer"), "Witch", 2)
    );
    let chars = http_request(srv.addr, "GET", "/api/characters", None).json();
    assert_eq!(chars["active_slug"], slug.as_str());
    assert!(
        state
            .companion
            .status_snapshot()
            .pending_new_character
            .is_none()
    );
    level_up("Newcomer", 3);
    assert_eq!(load_character(&paths, &slug).unwrap().current_level, 3);

    handle_client_log_event(
        &state,
        ClientLogEvent::Connected {
            timestamp: "2026/12/18 15:03:00".to_string(),
            host: "wdc.login.pathofexile2.com".to_string(),
        },
    );
    level_up("Alt", 7);
    assert_eq!(
        state
            .companion
            .status_snapshot()
            .pending_new_character
            .map(|o| o.character_name),
        Some("Alt".to_string()),
        "an unknown character must be offered even while the active profile is bound"
    );
    let dismissed = http_request(
        srv.addr,
        "POST",
        "/api/companion",
        Some(&json!({ "dismiss_pending_new_character": true })),
    );
    assert_eq!(dismissed.status, 200, "body={}", dismissed.text());
    level_up("Alt", 8);
    assert!(
        state
            .companion
            .status_snapshot()
            .pending_new_character
            .is_none(),
        "a dismissed name is not offered again"
    );
    drop(state);
    srv.shutdown();
}

#[test]
fn companion_records_spirit_quest_from_achievement_and_closes_live_spirit_gap() {
    let (_tempdir, paths) = create_temp_workspace();
    let srv = TestUiServer::start(paths.clone());
    let state = Arc::clone(&srv.state);
    let slug = "spirit-ranger";
    create_character(
        &paths,
        CreateCharacterOptions {
            slug: slug.to_string(),
            class: Some("Ranger".to_string()),
            current_level: Some(15),
            current_milestone: Some("act1".to_string()),
            activate: true,
            ..Default::default()
        },
    )
    .expect("create ranger profile");

    let init = http_request(
        srv.addr,
        "POST",
        &format!("/api/characters/{slug}/live/init"),
        Some(&json!({ "mode": "fresh", "milestone": "act1" })),
    );
    assert_eq!(init.status, 200, "body={}", init.text());

    let add_wd = http_request(
        srv.addr,
        "POST",
        &format!("/api/characters/{slug}/live/skills"),
        Some(&json!({
            "milestone": "act1",
            "action": "add_group",
            "gem_id": "Metadata/Items/Gem/SkillGemWindDancer"
        })),
    );
    assert_eq!(add_wd.status, 200, "body={}", add_wd.text());

    let before = http_request(
        srv.addr,
        "GET",
        &format!("/api/characters/{slug}/overview"),
        None,
    );
    assert_eq!(before.status, 200, "body={}", before.text());
    let before_json = before.json();
    assert_eq!(
        before_json["eval"]["headline"]["spirit_unreserved"],
        json!(-30.0)
    );
    assert_eq!(
        before_json["live_spirit_gap"]["quests"][0]["quest_id"],
        json!("QuestFlagRewardPassiveSpiritDraught1Used")
    );
    assert_eq!(
        before_json["live_spirit_gap"]["quests"][0]["spirit"],
        json!(30)
    );
    let gap_groups = before_json["live_spirit_gap"]["groups"]
        .as_array()
        .expect("live_spirit_gap.groups array");
    assert_eq!(gap_groups.len(), 1);
    assert_eq!(gap_groups[0]["spirit_cost"], json!(30));

    handle_client_log_event(
        &state,
        ClientLogEvent::LevelUp {
            timestamp: "2026/12/19 19:27:00".to_string(),
            character_name: "Ptoelma".to_string(),
            class_name: "Ranger".to_string(),
            level: 15,
        },
    );
    let ach_line =
        "2026/12/19 19:27:54 124838812 d0ae25a7 [INFO Client 20628] Achivement stored: FRGemSkull1";
    let ach_event = parse_client_log_line(ach_line).expect("parse achievement line");
    assert_eq!(
        ach_event,
        ClientLogEvent::AchievementStored {
            timestamp: "2026/12/19 19:27:54".to_string(),
            achievement_id: "FRGemSkull1".to_string(),
        }
    );
    handle_client_log_event(&state, ach_event.clone());
    handle_client_log_event(&state, ach_event.clone());

    let profile = load_character(&paths, slug).expect("load ranger after achievement");
    assert_eq!(
        profile
            .quest_flags
            .get("QuestFlagRewardPassiveSpiritDraught1Used")
            .copied(),
        Some(true)
    );
    let live_path = character_dir(&paths, slug).unwrap().join("live.toml");
    let live_spec = BuildSpec::from_file(&live_path).expect("load live.toml");
    assert!(
        live_spec.tree.nodes.contains(&46213),
        "live.toml nodes should contain quest node 46213: {:?}",
        live_spec.tree.nodes
    );
    assert!(
        live_spec.skills.iter().any(|g| g.enabled
            && g.gems
                .iter()
                .any(|gem| gem.enabled && gem.id.contains("WindDancer"))),
        "Wind Dancer group must remain enabled: {:?}",
        live_spec.skills
    );

    let after = http_request(
        srv.addr,
        "GET",
        &format!("/api/characters/{slug}/overview"),
        None,
    );
    assert_eq!(after.status, 200, "body={}", after.text());
    let after_json = after.json();
    assert_eq!(
        after_json["eval"]["headline"]["spirit_unreserved"],
        json!(0.0)
    );
    assert!(
        after_json.get("live_spirit_gap").is_none(),
        "live_spirit_gap should be omitted once Spirit is non-negative: {after_json:?}"
    );

    let unclaim = http_request(
        srv.addr,
        "POST",
        &format!("/api/characters/{slug}/quests"),
        Some(&json!({
            "quest_id": "QuestFlagRewardPassiveSpiritDraught1Used",
            "claimed": false
        })),
    );
    assert_eq!(unclaim.status, 200, "body={}", unclaim.text());
    handle_client_log_event(&state, ach_event);
    let after_unclaim = load_character(&paths, slug).expect("load ranger after unclaim");
    assert_eq!(
        after_unclaim
            .quest_flags
            .get("QuestFlagRewardPassiveSpiritDraught1Used")
            .copied(),
        Some(false)
    );

    drop(state);
    srv.shutdown();
}

#[test]
fn companion_places_logged_attribute_picks_and_resyncs_after_refunds() {
    let (_tempdir, paths) = create_temp_workspace();
    let srv = TestUiServer::start(paths.clone());
    let state = Arc::clone(&srv.state);
    let slug = "attr-ranger";
    create_character(
        &paths,
        CreateCharacterOptions {
            slug: slug.to_string(),
            class: Some("Ranger".to_string()),
            current_level: Some(15),
            current_milestone: Some("act1".to_string()),
            activate: true,
            ..Default::default()
        },
    )
    .expect("create ranger profile");

    let init = http_request(
        srv.addr,
        "POST",
        &format!("/api/characters/{slug}/live/init"),
        Some(&json!({ "mode": "fresh", "milestone": "act1" })),
    );
    assert_eq!(init.status, 200, "body={}", init.text());

    handle_client_log_event(
        &state,
        ClientLogEvent::LevelUp {
            timestamp: "2026/12/19 09:27:00".to_string(),
            character_name: "Ptoelma".to_string(),
            class_name: "Ranger".to_string(),
            level: 15,
        },
    );

    let feed = |timestamp: &str, string_id: &str| {
        handle_client_log_event(
            &state,
            ClientLogEvent::PassiveAllocated {
                timestamp: timestamp.to_string(),
                string_id: string_id.to_string(),
                name: string_id.to_string(),
            },
        );
    };

    for (ts, sid) in [
        ("2026/12/19 09:27:13", "projectiles15"),
        ("2026/12/19 09:44:50", "projectiles22"),
        ("2026/12/19 10:06:07", "projectiles8"),
        ("2026/12/19 10:40:25", "projectiles14"),
        ("2026/12/19 11:54:17", "ranger_huntress_notable2"),
        ("2026/12/19 12:52:04", "projectiles16"),
        ("2026/12/19 14:13:53", "evasion11"),
        ("2026/12/19 14:56:22", "projectiles23"),
        ("2026/12/19 17:33:40", "dexterity25"),
        ("2026/12/19 17:59:38", "dexterity24_"),
        ("2026/12/19 19:00:03", "dexterity23_"),
        ("2026/12/19 19:00:08", "ranger_huntress_notable1"),
        ("2026/12/19 19:00:12", "dexterity31"),
        ("2026/12/19 19:16:08", "ranged1"),
        ("2026/12/19 19:47:20", "ranged2"),
        ("2026/12/19 20:00:38", "ranged4"),
        ("2026/12/19 20:00:38", "ranged31"),
        ("2026/12/19 20:14:22", "ranged3"),
    ] {
        feed(ts, sid);
    }

    let live_path = character_dir(&paths, slug).unwrap().join("live.toml");
    let expected_nodes = [
        50459u32, 56651, 35234, 6789, 4313, 28992, 22795, 13828, 42781, 1140, 15507, 48401, 35987,
        10909, 33053, 4844, 58013, 50795, 17726,
    ];
    let live_after_18 = BuildSpec::from_file(&live_path).expect("load live.toml after 18");
    let mut got_nodes = live_after_18.tree.nodes.clone();
    got_nodes.sort_unstable();
    let mut want_nodes = expected_nodes.to_vec();
    want_nodes.sort_unstable();
    assert_eq!(got_nodes, want_nodes, "expected all 18 passives plus start");
    assert_eq!(
        live_after_18.tree.attributes.dex,
        vec![1140, 15507, 48401, 10909]
    );

    let ov1 = http_request(
        srv.addr,
        "GET",
        &format!("/api/characters/{slug}/overview"),
        None,
    );
    assert_eq!(ov1.status, 200, "body={}", ov1.text());
    let ov1_json = ov1.json();
    let unconf1 = ov1_json["unconfirmed_attributes"]
        .as_array()
        .expect("unconfirmed_attributes array");
    assert_eq!(
        unconf1
            .iter()
            .map(|e| (e["node_id"].as_u64(), e["current"].as_str()))
            .collect::<Vec<_>>(),
        vec![
            (Some(1140), Some("dex")),
            (Some(15507), Some("dex")),
            (Some(48401), Some("dex")),
            (Some(10909), Some("dex")),
        ]
    );

    let confirm = http_request(
        srv.addr,
        "POST",
        &format!("/api/characters/{slug}/live/attributes"),
        Some(&json!({ "choices": [{ "node_id": 1140, "attribute": "str" }] })),
    );
    assert_eq!(confirm.status, 200, "body={}", confirm.text());
    let live_after_confirm = BuildSpec::from_file(&live_path).expect("load live.toml confirm");
    assert_eq!(live_after_confirm.tree.attributes.str, vec![1140]);
    let unconf2 = confirm.json()["unconfirmed_attributes"]
        .as_array()
        .expect("unconfirmed_attributes after confirm")
        .clone();
    assert_eq!(
        unconf2
            .iter()
            .map(|e| e["node_id"].as_u64())
            .collect::<Vec<_>>(),
        vec![Some(15507), Some(48401), Some(10909)]
    );

    feed("2026/12/19 20:30:00", "dexterity25");
    let live_after_retake = BuildSpec::from_file(&live_path).expect("load live.toml retake");
    assert_eq!(live_after_retake.tree.nodes.len(), expected_nodes.len());
    assert_eq!(live_after_retake.tree.attributes.str, vec![1140]);
    let ov_retake = http_request(
        srv.addr,
        "GET",
        &format!("/api/characters/{slug}/overview"),
        None,
    )
    .json();
    let unconf3 = ov_retake["unconfirmed_attributes"]
        .as_array()
        .expect("unconfirmed_attributes after retake");
    assert_eq!(unconf3.len(), 4);
    assert!(
        unconf3
            .iter()
            .any(|e| e["node_id"] == json!(1140) && e["current"] == json!("str"))
    );

    feed("2026/12/19 20:31:00", "dexterity15");
    let live_after_over = BuildSpec::from_file(&live_path).expect("load live.toml over budget");
    assert!(!live_after_over.tree.nodes.contains(&16460));
    let ov_over = http_request(
        srv.addr,
        "GET",
        &format!("/api/characters/{slug}/overview"),
        None,
    )
    .json();
    assert_eq!(
        ov_over["live_tree_out_of_sync"]["passives"][0]["node_id"],
        json!(16460)
    );
    assert_eq!(
        ov_over["live_tree_out_of_sync"]["passives"][0]["reason"],
        json!("over_budget")
    );

    let fix = http_request(
        srv.addr,
        "POST",
        &format!("/api/characters/{slug}/live/tree"),
        Some(&json!({ "toggle_node": { "node_id": 42781, "allocated": false } })),
    );
    assert_eq!(fix.status, 200, "body={}", fix.text());
    let live_after_fix = BuildSpec::from_file(&live_path).expect("load live.toml after fix");
    assert!(live_after_fix.tree.nodes.contains(&16460));
    assert!(!live_after_fix.tree.nodes.contains(&42781));
    let fix_json = fix.json();
    assert!(
        fix_json.get("live_tree_out_of_sync").is_none(),
        "live_tree_out_of_sync should clear after retry: {fix_json:?}"
    );
    assert!(
        fix_json["unconfirmed_attributes"]
            .as_array()
            .expect("unconfirmed_attributes after fix")
            .iter()
            .any(|e| e["node_id"] == json!(16460))
    );

    drop(state);
    srv.shutdown();
}

#[test]
fn companion_restart_keeps_ascendancy_taken_since_the_last_level_up() {
    let (_tempdir, paths) = create_temp_workspace();
    let srv = TestUiServer::start(paths.clone());
    let slug = "fresh-pathfinder";
    create_character(
        &paths,
        CreateCharacterOptions {
            slug: slug.to_string(),
            class: Some("Ranger".to_string()),
            current_level: Some(24),
            current_milestone: Some("act2".to_string()),
            activate: true,
            ..Default::default()
        },
    )
    .expect("create ranger profile");
    let init = http_request(
        srv.addr,
        "POST",
        &format!("/api/characters/{slug}/live/init"),
        Some(&json!({ "mode": "fresh", "milestone": "act2" })),
    );
    assert_eq!(init.status, 200, "body={}", init.text());

    let mut events = vec![ClientLogEvent::LevelUp {
        timestamp: "2026/12/23 16:55:12".to_string(),
        character_name: "Ptoelma".to_string(),
        class_name: "Ranger".to_string(),
        level: 24,
    }];
    for (timestamp, string_id) in [
        ("2026/12/23 17:10:25", "AscendancyRanger3Small5"),
        ("2026/12/23 17:10:26", "AscendancyRanger3Notable5"),
    ] {
        events.push(ClientLogEvent::PassiveAllocated {
            timestamp: timestamp.to_string(),
            string_id: string_id.to_string(),
            name: string_id.to_string(),
        });
    }
    for event in &events {
        handle_client_log_event(&srv.state, event.clone());
    }

    let live_path = character_dir(&paths, slug).unwrap().join("live.toml");
    let recorded = BuildSpec::from_file(&live_path).expect("load ascended live.toml");
    assert_eq!(recorded.character.ascendancy, "Ranger3");
    assert!(recorded.tree.nodes.contains(&39292) && recorded.tree.nodes.contains(&40));

    let mut already_cleared = recorded.clone();
    already_cleared.character.ascendancy.clear();
    for sheet in [recorded, already_cleared] {
        fs::write(&live_path, sheet.to_toml_string().expect("serialize live"))
            .expect("write live.toml");
        poe2lab::ui::catch_up_character_from_recent_state(
            &srv.state,
            &poe2lab::copilot::ClientLogRecentState {
                events: events.clone(),
                ..Default::default()
            },
        );
        let live = BuildSpec::from_file(&live_path).expect("reload live.toml");
        assert_eq!(live.character.ascendancy, "Ranger3");
        let overview = http_request(
            srv.addr,
            "GET",
            &format!("/api/characters/{slug}/overview?milestone=act2"),
            None,
        );
        assert_eq!(overview.status, 200, "body={}", overview.text());
    }

    srv.shutdown();
}

#[test]
fn live_tree_resync_keeps_socketed_jewels() {
    let (_tempdir, paths) = create_temp_workspace();
    let srv = TestUiServer::start(paths.clone());
    let slug = "jewel-ranger";
    create_character(
        &paths,
        CreateCharacterOptions {
            slug: slug.to_string(),
            class: Some("Ranger".to_string()),
            current_level: Some(15),
            current_milestone: Some("act1".to_string()),
            activate: true,
            ..Default::default()
        },
    )
    .expect("create ranger profile");

    let init = http_request(
        srv.addr,
        "POST",
        &format!("/api/characters/{slug}/live/init"),
        Some(&json!({ "mode": "fresh", "milestone": "act1" })),
    );
    assert_eq!(init.status, 200, "body={}", init.text());

    let socket_id = 60735u32;
    let live_path = character_dir(&paths, slug).unwrap().join("live.toml");
    let mut socket_spec = BuildSpec::from_file(&live_path).expect("load fresh live.toml");
    socket_spec.tree.nodes = vec![
        50459, 13828, 1140, 15507, 48401, 61312, 21280, 30047, 18882, 29941, 28268, 61104,
        socket_id,
    ];
    socket_spec.tree.attributes.dex = vec![1140, 15507, 48401, 61312, 21280, 30047, 18882];
    fs::write(
        &live_path,
        socket_spec.to_toml_string().expect("serialize live.toml"),
    )
    .expect("seed live.toml with a path to the jewel socket");

    let es_armour = fs::read_to_string(
        paths
            .root
            .join("tests/fixtures/real_gameplay/items/02_rare_body_armour_with_runes.txt"),
    )
    .expect("read body armour fixture");
    let equip_armour = http_request(
        srv.addr,
        "POST",
        &format!("/api/characters/{slug}/live/equip"),
        Some(&json!({ "raw_text": es_armour, "slot": "Body Armour", "milestone": "act1" })),
    );
    assert_eq!(equip_armour.status, 200, "body={}", equip_armour.text());
    let es_before = equip_armour.json()["overview"]["eval"]["raw_outputs"]["EnergyShield"]
        .as_f64()
        .expect("EnergyShield before jewel");

    let jewel_raw = fs::read_to_string(
        paths
            .root
            .join("tests/fixtures/real_gameplay/items/07_rare_sapphire_jewel.txt"),
    )
    .expect("read sapphire jewel fixture");
    let equip_jewel = http_request(
        srv.addr,
        "POST",
        &format!("/api/characters/{slug}/live/equip"),
        Some(&json!({
            "raw_text": jewel_raw,
            "slot": format!("Jewel {socket_id}"),
            "milestone": "act1"
        })),
    );
    assert_eq!(equip_jewel.status, 200, "body={}", equip_jewel.text());
    let es_with_jewel = equip_jewel.json()["overview"]["eval"]["raw_outputs"]["EnergyShield"]
        .as_f64()
        .expect("EnergyShield with jewel");
    assert!(
        es_with_jewel > es_before,
        "expected jewel 14% increased maximum Energy Shield to raise EnergyShield: {es_with_jewel} <= {es_before}"
    );

    let live_path = character_dir(&paths, slug).unwrap().join("live.toml");
    let live_after_equip = BuildSpec::from_file(&live_path).expect("load live.toml after equip");
    let live_jewel_key = live_after_equip
        .tree
        .jewels
        .get(&socket_id)
        .expect("live jewel socket entry")
        .clone();
    let live_item_count = live_after_equip.items.len();

    let ms_ctx = MilestoneContext::for_milestone("act1").expect("act1 milestone context");
    let other_jewel_raw = fs::read_to_string(
        paths
            .root
            .join("tests/fixtures/real_gameplay/items/08_rare_timelost_sapphire_jewel.txt"),
    )
    .expect("read foreign jewel fixture");
    let mut code_spec = live_after_equip.clone();
    code_spec.items.retain(|it| it.key != live_jewel_key);
    code_spec.items.push(ItemSpec {
        key: "foreign_jewel_key".to_string(),
        slot: None,
        raw: other_jewel_raw.to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
        mod_ranges: BTreeMap::new(),
    });
    code_spec
        .tree
        .jewels
        .insert(socket_id, "foreign_jewel_key".to_string());
    let code_xml = buildspec_to_xml(&code_spec, &ms_ctx).expect("render resync xml with jewel");
    let code_with_jewel = encode_share_code(&code_xml).expect("encode resync share code");

    let resync = http_request(
        srv.addr,
        "POST",
        &format!("/api/characters/{slug}/live/tree-resync"),
        Some(&json!({ "code": code_with_jewel, "milestone": "act1" })),
    );
    assert_eq!(resync.status, 200, "body={}", resync.text());
    let resync_json = resync.json();
    let live_after_resync = BuildSpec::from_file(&live_path).expect("load live.toml after resync");
    assert_eq!(
        live_after_resync.tree.jewels.get(&socket_id),
        Some(&live_jewel_key)
    );
    assert_eq!(live_after_resync.items.len(), live_item_count);
    let es_after_resync = resync_json["eval"]["raw_outputs"]["EnergyShield"]
        .as_f64()
        .expect("EnergyShield after resync");
    assert!(
        (es_after_resync - es_with_jewel).abs() < 1e-6,
        "expected EnergyShield {es_with_jewel} after resync, got {es_after_resync}"
    );

    let mut refund_spec = live_after_resync.clone();
    refund_spec.tree.nodes.retain(|&id| id != socket_id);
    refund_spec.tree.jewels.remove(&socket_id);
    let refund_xml =
        buildspec_to_xml(&refund_spec, &ms_ctx).expect("render resync xml without socket");
    let code_without_socket = encode_share_code(&refund_xml).expect("encode refund share code");

    let resync_refund = http_request(
        srv.addr,
        "POST",
        &format!("/api/characters/{slug}/live/tree-resync"),
        Some(&json!({ "code": code_without_socket, "milestone": "act1" })),
    );
    assert_eq!(resync_refund.status, 200, "body={}", resync_refund.text());
    let refund_json = resync_refund.json();
    let live_after_refund = BuildSpec::from_file(&live_path).expect("load live.toml after refund");
    assert!(
        live_after_refund.tree.jewels.is_empty(),
        "unallocated jewel socket must be pruned, got {:?}",
        live_after_refund.tree.jewels
    );
    assert_eq!(live_after_refund.items.len(), live_item_count);
    let es_after_refund = refund_json["eval"]["raw_outputs"]["EnergyShield"]
        .as_f64()
        .expect("EnergyShield after refund");
    assert!(
        (es_after_refund - es_before).abs() < 1e-6,
        "expected EnergyShield {es_before} after refunding socket, got {es_after_refund}"
    );

    srv.shutdown();
}

const STUB_LUAJIT_REV: &str = "2460b3ff93a1c955de3d62cfc825de7d68dc272e";
const STUB_LUAUTF8_REV: &str = "1bb70d45208d4033dcc75efee968be70534dd3ab";

fn run_git_cmd(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("git {args:?} failed: {e}"));
    assert!(
        out.status.success(),
        "git {args:?} failed in {}:\nstdout={}\nstderr={}",
        cwd.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn render_stub_vendor_lock(
    pob2_repo: &str,
    pob2_rev: &str,
    tree_repo: &str,
    tree_rev: &str,
) -> String {
    format!(
        "[pob2]\nrepo = \"{pob2_repo}\"\nbranch = \"main\"\nrev = \"{pob2_rev}\"\n\n\
         [skilltree]\nrepo = \"{tree_repo}\"\nbranch = \"main\"\nrev = \"{tree_rev}\"\n\n\
         [luajit]\nrepo = \"https://example.invalid/luajit.git\"\nrev = \"{STUB_LUAJIT_REV}\"\n\n\
         [luautf8]\nrepo = \"https://example.invalid/luautf8.git\"\nrev = \"{STUB_LUAUTF8_REV}\"\n"
    )
}

fn seed_stub_upgrade_repo(
    tmp_root: &Path,
    remote_dir: &Path,
    seed_dir: &Path,
    scripts: &[&str],
    lock_body: &str,
) {
    let root_ws = Path::new(env!("CARGO_MANIFEST_DIR"));
    run_git_cmd(
        tmp_root,
        &[
            "init",
            "--bare",
            "-q",
            "-b",
            "main",
            remote_dir.to_str().unwrap(),
        ],
    );
    for sub in ["scripts", "lua", "overlays", "src/db"] {
        fs::create_dir_all(seed_dir.join(sub)).expect("mkdir seed subdir");
    }
    for script in scripts {
        fs::copy(
            root_ws.join("scripts").join(script),
            seed_dir.join("scripts").join(script),
        )
        .expect("copy script");
    }
    fs::write(
        seed_dir.join("Cargo.toml"),
        "[package]\nname = \"stub\"\nversion = \"0.1.0\"\n",
    )
    .expect("write stub Cargo.toml");
    fs::write(
        seed_dir.join("src/db/schema.rs"),
        "pub const SCHEMA_VERSION: &str = \"2\";\n",
    )
    .expect("write stub schema.rs");
    fs::write(seed_dir.join("lua/dump_gamedata.lua"), "return { v = 1 }\n")
        .expect("write stub dump_gamedata.lua");
    fs::write(seed_dir.join("overlays/patch_1_0.toml"), "version = 1\n")
        .expect("write stub overlay");
    fs::write(seed_dir.join("vendor.lock"), lock_body).expect("write vendor.lock");
    run_git_cmd(seed_dir, &["init", "-q", "-b", "main"]);
    run_git_cmd(seed_dir, &["add", "."]);
    run_git_cmd(seed_dir, &["commit", "-q", "-m", "seed"]);
    run_git_cmd(
        seed_dir,
        &["remote", "add", "origin", remote_dir.to_str().unwrap()],
    );
    run_git_cmd(seed_dir, &["push", "-q", "-u", "origin", "main"]);
}

fn install_stub_runtime_and_poe2lab(repo_dir: &Path, ui_launch_marker: Option<&Path>) {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(repo_dir.join(".runtime/bin")).expect("mkdir runtime bin");
    fs::create_dir_all(repo_dir.join(".runtime/lib")).expect("mkdir runtime lib");
    fs::write(
        repo_dir.join(".runtime/bin/luajit"),
        "#!/usr/bin/env bash\nexit 0\n",
    )
    .expect("write stub luajit");
    fs::set_permissions(
        repo_dir.join(".runtime/bin/luajit"),
        fs::Permissions::from_mode(0o755),
    )
    .expect("chmod stub luajit");
    fs::write(repo_dir.join(".runtime/lib/lua-utf8.so"), b"stub").expect("write stub luautf8");
    fs::write(
        repo_dir.join(".runtime/manifest.json"),
        format!("{{\n  \"luajit_rev\": \"{STUB_LUAJIT_REV}\",\n  \"luautf8_rev\": \"{STUB_LUAUTF8_REV}\"\n}}\n"),
    )
    .expect("write runtime manifest");

    let ui_case = ui_launch_marker.map_or_else(String::new, |m| {
        format!(
            "        ui) printf '%s\\n' \"$*\" > \"{}\"; exit 0 ;;\n",
            m.display()
        )
    });
    let stub_bin = repo_dir.join("target/debug/poe2lab");
    fs::create_dir_all(stub_bin.parent().unwrap()).expect("mkdir target/debug");
    let stub_script = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
root=""
while (($#)); do
    case "$1" in
        --root) root="$2"; shift 2 ;;
        doctor) [[ ! -e "$root/vendor/PathOfBuilding-PoE2/BROKEN" ]]; exit ;;
        ingest)
            python3 - "$root" <<'PY'
import hashlib, sqlite3, sys, time, tomllib
from pathlib import Path
root = Path(sys.argv[1])
lock = tomllib.loads((root / "vendor.lock").read_text(encoding="utf-8"))
db_path = root / "data" / "poe2.db"
db_path.parent.mkdir(parents=True, exist_ok=True)
db_path.unlink(missing_ok=True)
conn = sqlite3.connect(db_path)
conn.execute("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
conn.execute("CREATE TABLE coverage (kind TEXT, status TEXT)")
conn.executemany("INSERT INTO meta (key, value) VALUES (?, ?)", [
    ("schema_version", "2"),
    ("pob2_rev", lock["pob2"]["rev"]),
    ("skilltree_rev", lock["skilltree"]["rev"]),
    ("luajit_rev", lock["luajit"]["rev"]),
    ("luautf8_rev", lock["luautf8"]["rev"]),
    ("overlay_sha256", hashlib.sha256((root / "overlays/patch_1_0.toml").read_bytes()).hexdigest()),
    ("data_json_sha256", hashlib.sha256((root / "vendor/poe2-skilltree-export/data.json").read_bytes()).hexdigest()),
    ("ingested_at", str(time.time_ns())),
])
conn.commit()
conn.close()
PY
            echo '{{"ok":true}}'
            exit 0
            ;;
{ui_case}        *) shift ;;
    esac
done
"#
    );
    fs::write(&stub_bin, stub_script).expect("write stub poe2lab");
    fs::set_permissions(&stub_bin, fs::Permissions::from_mode(0o755)).expect("chmod stub poe2lab");
}

#[test]
fn upgrade_and_launcher_scripts_auto_pull_detect_staleness_and_reuse_or_restart_companion() {
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;

    let tmp = tempfile::tempdir().expect("create tempdir");
    let remote_dir = tmp.path().join("remote.git");
    let seed_dir = tmp.path().join("seed");
    let repo_dir = tmp.path().join("repo");
    let run_git = run_git_cmd;

    let init_dummy_vendor = |dir: &Path, extra_file: Option<(&str, &str)>| -> String {
        fs::create_dir_all(dir).expect("mkdir vendor");
        run_git(dir, &["init", "-q", "-b", "main"]);
        let (name, body) = extra_file.unwrap_or(("README.txt", "stub\n"));
        fs::write(dir.join(name), body).expect("write vendor file");
        run_git(dir, &["add", "."]);
        run_git(dir, &["commit", "-q", "-m", "init"]);
        run_git(dir, &["rev-parse", "HEAD"])
    };

    let pob2_dir = repo_dir.join("vendor/PathOfBuilding-PoE2");
    let tree_dir = repo_dir.join("vendor/poe2-skilltree-export");
    let pob2_rev = init_dummy_vendor(&pob2_dir, None);
    let tree_rev = init_dummy_vendor(&tree_dir, Some(("data.json", "{\"nodes\":{}}\n")));
    let lock_body = render_stub_vendor_lock(
        &format!("file://{}", pob2_dir.display()),
        &pob2_rev,
        &format!("file://{}", tree_dir.display()),
        &tree_rev,
    );
    seed_stub_upgrade_repo(
        tmp.path(),
        &remote_dir,
        &seed_dir,
        &["upgrade.sh", "play-companion.sh"],
        &lock_body,
    );

    let repo_vendor_backup = tmp.path().join("vendor_backup");
    fs::rename(repo_dir.join("vendor"), &repo_vendor_backup).expect("stash dummy vendor");
    fs::remove_dir_all(&repo_dir).expect("remove empty repo_dir before clone");
    run_git(
        tmp.path(),
        &[
            "clone",
            "-q",
            remote_dir.to_str().unwrap(),
            repo_dir.to_str().unwrap(),
        ],
    );
    fs::rename(&repo_vendor_backup, repo_dir.join("vendor")).expect("restore dummy vendor");

    let launch_marker = tmp.path().join("stub_ui_launch.txt");
    install_stub_runtime_and_poe2lab(&repo_dir, Some(&launch_marker));

    let status_file = tmp.path().join("upgrade-status.env");
    let parse_status = |path: &Path| -> BTreeMap<String, String> {
        fs::read_to_string(path)
            .expect("read status file")
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };

    let check1 = Command::new("bash")
        .arg(repo_dir.join("scripts/upgrade.sh"))
        .arg("--check-only")
        .output()
        .expect("run upgrade --check-only");
    assert_eq!(check1.status.code(), Some(2), "missing db must be stale");

    let run1 = Command::new("bash")
        .arg(repo_dir.join("scripts/upgrade.sh"))
        .args(["--status-file", status_file.to_str().unwrap()])
        .output()
        .expect("run initial upgrade");
    assert!(
        run1.status.success(),
        "initial upgrade failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run1.stdout),
        String::from_utf8_lossy(&run1.stderr)
    );
    let st1 = parse_status(&status_file);
    assert_eq!(st1.get("ANY_UPDATED").map(String::as_str), Some("1"));
    assert_eq!(st1.get("DB_UPDATED").map(String::as_str), Some("1"));
    assert_eq!(st1.get("REPO_UPDATED").map(String::as_str), Some("0"));

    let check2 = Command::new("bash")
        .arg(repo_dir.join("scripts/upgrade.sh"))
        .arg("--check-only")
        .output()
        .expect("run clean check-only");
    assert_eq!(
        check2.status.code(),
        Some(0),
        "fresh checkout must pass --check-only:\n{}",
        String::from_utf8_lossy(&check2.stdout)
    );

    fs::write(seed_dir.join("lua/dump_gamedata.lua"), "return { v = 2 }\n")
        .expect("update dump_gamedata.lua in seed");
    run_git(&seed_dir, &["add", "lua/dump_gamedata.lua"]);
    run_git(&seed_dir, &["commit", "-q", "-m", "bump ingest script"]);
    run_git(&seed_dir, &["push", "-q", "origin", "main"]);

    let run2 = Command::new("bash")
        .arg(repo_dir.join("scripts/upgrade.sh"))
        .args(["--status-file", status_file.to_str().unwrap()])
        .output()
        .expect("run upgrade after remote push");
    assert!(
        run2.status.success(),
        "upgrade after push failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run2.stdout),
        String::from_utf8_lossy(&run2.stderr)
    );
    let st2 = parse_status(&status_file);
    assert_eq!(st2.get("REPO_UPDATED").map(String::as_str), Some("1"));
    assert_eq!(st2.get("DB_UPDATED").map(String::as_str), Some("1"));

    fs::write(repo_dir.join("overlays/patch_1_0.toml"), "version = 2\n")
        .expect("dirty local overlay");
    let run3 = Command::new("bash")
        .arg(repo_dir.join("scripts/upgrade.sh"))
        .args(["--status-file", status_file.to_str().unwrap()])
        .output()
        .expect("run upgrade with dirty overlay");
    assert!(run3.status.success(), "dirty overlay upgrade must succeed");
    assert!(
        String::from_utf8_lossy(&run3.stdout).contains("skipping git pull"),
        "dirty working tree must skip git pull cleanly"
    );
    let st3 = parse_status(&status_file);
    assert_eq!(st3.get("DB_UPDATED").map(String::as_str), Some("1"));
    run_git(&repo_dir, &["checkout", "--", "overlays/patch_1_0.toml"]);
    let restore_run = Command::new("bash")
        .arg(repo_dir.join("scripts/upgrade.sh"))
        .output()
        .expect("re-ingest after restoring overlay");
    assert!(restore_run.status.success());

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock companion listener");
    listener
        .set_nonblocking(true)
        .expect("set mock listener nonblocking");
    let mock_port = listener.local_addr().unwrap().port();
    let shutdown_called = Arc::new(AtomicBool::new(false));
    let stop_server = Arc::new(AtomicBool::new(false));
    let shutdown_flag = Arc::clone(&shutdown_called);
    let stop_flag = Arc::clone(&stop_server);
    let health_body =
        format!("{{\"ok\":true,\"pob2_rev\":\"{pob2_rev}\",\"skilltree_rev\":\"{tree_rev}\"}}");
    let server_thread = thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                    let mut buf = [0u8; 2048];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first = req.lines().next().unwrap_or("");
                    let body = if first.starts_with("GET /api/companion") {
                        "{\"companion_mode\":true}".to_string()
                    } else if first.starts_with("GET /api/health") {
                        health_body.clone()
                    } else if first.starts_with("POST /api/session/shutdown") {
                        shutdown_flag.store(true, Ordering::Relaxed);
                        stop_flag.store(true, Ordering::Relaxed);
                        "{\"shutting_down\":true}".to_string()
                    } else {
                        "{}".to_string()
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(15));
                }
                Err(_) => break,
            }
        }
    });

    let play_reuse = Command::new("bash")
        .arg(repo_dir.join("scripts/play-companion.sh"))
        .args(["--no-open", "--port", &mock_port.to_string()])
        .output()
        .expect("run play-companion when already up to date");
    assert!(
        play_reuse.status.success(),
        "play-companion reuse failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&play_reuse.stdout),
        String::from_utf8_lossy(&play_reuse.stderr)
    );
    assert!(
        !shutdown_called.load(Ordering::Relaxed),
        "up-to-date running companion must be reused without shutdown"
    );
    assert!(
        !launch_marker.exists(),
        "up-to-date running companion must not spawn a second server"
    );

    fs::write(seed_dir.join("lua/dump_gamedata.lua"), "return { v = 3 }\n")
        .expect("push update to trigger companion restart");
    run_git(&seed_dir, &["add", "lua/dump_gamedata.lua"]);
    run_git(&seed_dir, &["commit", "-q", "-m", "trigger restart"]);
    run_git(&seed_dir, &["push", "-q", "origin", "main"]);

    let play_restart = Command::new("bash")
        .arg(repo_dir.join("scripts/play-companion.sh"))
        .args(["--no-open", "--port", &mock_port.to_string()])
        .output()
        .expect("run play-companion with remote update");
    stop_server.store(true, Ordering::Relaxed);
    let _ = server_thread.join();

    assert!(
        play_restart.status.success(),
        "play-companion restart failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&play_restart.stdout),
        String::from_utf8_lossy(&play_restart.stderr)
    );
    assert!(
        shutdown_called.load(Ordering::Relaxed),
        "updated checkout must gracefully shut down running companion before relaunching"
    );
    let launched_args = fs::read_to_string(&launch_marker).expect("stub poe2lab ui must launch");
    assert!(
        launched_args.contains("--companion")
            && launched_args.contains(&format!("--port {mock_port}")),
        "unexpected launch args: {launched_args}"
    );
}

#[test]
fn upgrade_script_reconciles_ui_applied_vendor_lock_without_blocking_repo_pulls() {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let remote_dir = tmp.path().join("remote.git");
    let seed_dir = tmp.path().join("seed");
    let repo_dir = tmp.path().join("repo");
    let pob2_origin = tmp.path().join("pob2-origin");
    let tree_origin = tmp.path().join("tree-origin");
    let run_git = run_git_cmd;

    let commit_file = |dir: &Path, file: &str, body: &str, msg: &str| -> String {
        fs::write(dir.join(file), body).expect("write commit file");
        run_git(dir, &["add", file]);
        run_git(dir, &["commit", "-q", "-m", msg]);
        run_git(dir, &["rev-parse", "HEAD"])
    };

    fs::create_dir_all(&pob2_origin).expect("mkdir pob2 origin");
    run_git(&pob2_origin, &["init", "-q", "-b", "main"]);
    let rev1 = commit_file(&pob2_origin, "ver.txt", "1\n", "pob2 r1");
    let rev2 = commit_file(&pob2_origin, "ver.txt", "2\n", "pob2 r2");
    let rev3 = commit_file(&pob2_origin, "ver.txt", "3\n", "pob2 r3");
    let rev4 = commit_file(&pob2_origin, "ver.txt", "4\n", "pob2 r4");
    let rev5 = commit_file(&pob2_origin, "ver.txt", "5\n", "pob2 r5");
    let rev6 = commit_file(&pob2_origin, "ver.txt", "6\n", "pob2 r6");
    let rev7 = commit_file(&pob2_origin, "ver.txt", "7\n", "pob2 r7");
    let rev8 = commit_file(&pob2_origin, "ver.txt", "8\n", "pob2 r8");

    fs::create_dir_all(&tree_origin).expect("mkdir tree origin");
    run_git(&tree_origin, &["init", "-q", "-b", "main"]);
    let tree_rev = commit_file(&tree_origin, "data.json", "{\"nodes\":{}}\n", "tree r1");

    let tree_url = format!("file://{}", tree_origin.display());
    let render_lock = |pob2_repo: &str, pob2_rev: &str| -> String {
        render_stub_vendor_lock(pob2_repo, pob2_rev, &tree_url, &tree_rev)
    };
    let pob2_url = format!("file://{}", pob2_origin.display());
    seed_stub_upgrade_repo(
        tmp.path(),
        &remote_dir,
        &seed_dir,
        &["upgrade.sh", "sync-upstream.sh"],
        &render_lock(&pob2_url, &rev1),
    );

    run_git(
        tmp.path(),
        &[
            "clone",
            "-q",
            remote_dir.to_str().unwrap(),
            repo_dir.to_str().unwrap(),
        ],
    );
    let pob2_dir = repo_dir.join("vendor/PathOfBuilding-PoE2");
    let tree_dir = repo_dir.join("vendor/poe2-skilltree-export");
    fs::create_dir_all(repo_dir.join("vendor")).expect("mkdir vendor");
    run_git(
        tmp.path(),
        &[
            "clone",
            "-q",
            pob2_origin.to_str().unwrap(),
            pob2_dir.to_str().unwrap(),
        ],
    );
    run_git(&pob2_dir, &["checkout", "-q", "--detach", &rev1]);
    run_git(
        tmp.path(),
        &[
            "clone",
            "-q",
            tree_origin.to_str().unwrap(),
            tree_dir.to_str().unwrap(),
        ],
    );
    run_git(&tree_dir, &["checkout", "-q", "--detach", &tree_rev]);

    install_stub_runtime_and_poe2lab(&repo_dir, None);

    let status_file = tmp.path().join("upgrade-status.env");
    let run_upgrade = || -> (std::process::Output, BTreeMap<String, String>) {
        let out = Command::new("bash")
            .arg(repo_dir.join("scripts/upgrade.sh"))
            .args(["--status-file", status_file.to_str().unwrap()])
            .output()
            .expect("run upgrade.sh");
        assert!(
            out.status.success(),
            "upgrade.sh failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let st = fs::read_to_string(&status_file)
            .expect("read status file")
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        (out, st)
    };
    let make_pins = |pob2_rev: &str| poe2lab::eval::UpstreamPins {
        pob2_rev: pob2_rev.to_string(),
        skilltree_rev: tree_rev.clone(),
        luajit_rev: STUB_LUAJIT_REV.to_string(),
        luautf8_rev: STUB_LUAUTF8_REV.to_string(),
    };
    let marker_path = repo_dir.join(".git/poe2-verify/upstream-applied-lock.json");

    let (_, st0) = run_upgrade();
    assert_eq!(st0.get("DB_UPDATED").map(String::as_str), Some("1"));

    fs::write(repo_dir.join("vendor.lock"), render_lock(&pob2_url, &rev2))
        .expect("simulate UI upstream apply to rev2");
    run_git(&pob2_dir, &["checkout", "-q", "--detach", &rev2]);
    poe2lab::ui::upstream::record_applied_vendor_lock(&repo_dir, &make_pins(&rev2));
    assert!(
        marker_path.exists(),
        "record_applied_vendor_lock must write upstream-applied-lock.json when vendor.lock is dirty"
    );

    commit_file(
        &seed_dir,
        "lua/dump_gamedata.lua",
        "return { v = 2 }\n",
        "non-lock remote update 1",
    );
    run_git(&seed_dir, &["push", "-q", "origin", "main"]);

    let (_, st1) = run_upgrade();
    assert_eq!(
        st1.get("REPO_UPDATED").map(String::as_str),
        Some("1"),
        "UI-applied dirty vendor.lock must not block pulling non-lock remote commits"
    );
    assert_eq!(
        fs::read_to_string(repo_dir.join("lua/dump_gamedata.lua")).unwrap(),
        "return { v = 2 }\n"
    );
    assert!(
        fs::read_to_string(repo_dir.join("vendor.lock"))
            .unwrap()
            .contains(&rev2),
        "local UI-applied vendor.lock bump must be preserved when remote did not touch vendor.lock"
    );

    fs::remove_file(&marker_path).expect("remove marker to simulate pre-fix dirty checkout");
    commit_file(
        &seed_dir,
        "lua/dump_gamedata.lua",
        "return { v = 3 }\n",
        "non-lock remote update 2",
    );
    run_git(&seed_dir, &["push", "-q", "origin", "main"]);
    let (_, st2) = run_upgrade();
    assert_eq!(
        st2.get("REPO_UPDATED").map(String::as_str),
        Some("1"),
        "already-dirty vendor.lock without marker must still pull non-lock commits"
    );
    assert!(
        fs::read_to_string(repo_dir.join("vendor.lock"))
            .unwrap()
            .contains(&rev2)
    );

    poe2lab::ui::upstream::record_applied_vendor_lock(&repo_dir, &make_pins(&rev2));
    commit_file(
        &seed_dir,
        "vendor.lock",
        &render_lock(&pob2_url, &rev2),
        "remote catches up to rev2",
    );
    run_git(&seed_dir, &["push", "-q", "origin", "main"]);
    let (_, st3) = run_upgrade();
    assert_eq!(st3.get("REPO_UPDATED").map(String::as_str), Some("1"));
    assert_eq!(
        run_git(&repo_dir, &["diff", "--name-only"]),
        "",
        "matching remote vendor.lock must leave working tree clean"
    );
    assert!(
        !marker_path.exists(),
        "marker must be cleared once remote matches local vendor.lock"
    );

    fs::write(repo_dir.join("vendor.lock"), render_lock(&pob2_url, &rev4))
        .expect("simulate UI upstream apply ahead to rev4");
    run_git(&pob2_dir, &["checkout", "-q", "--detach", &rev4]);
    poe2lab::ui::upstream::record_applied_vendor_lock(&repo_dir, &make_pins(&rev4));
    commit_file(
        &seed_dir,
        "vendor.lock",
        &render_lock(&pob2_url, &rev3),
        "remote bumps only to rev3",
    );
    run_git(&seed_dir, &["push", "-q", "origin", "main"]);
    let (_, st4) = run_upgrade();
    assert_eq!(st4.get("REPO_UPDATED").map(String::as_str), Some("1"));
    assert!(
        fs::read_to_string(repo_dir.join("vendor.lock"))
            .unwrap()
            .contains(&rev4),
        "strictly newer UI-applied rev4 must be preserved over older remote rev3"
    );
    assert!(marker_path.exists());

    commit_file(
        &seed_dir,
        "vendor.lock",
        &render_lock(&pob2_url, &rev5),
        "remote overtakes local to rev5",
    );
    run_git(&seed_dir, &["push", "-q", "origin", "main"]);
    let (_, st5) = run_upgrade();
    assert_eq!(st5.get("REPO_UPDATED").map(String::as_str), Some("1"));
    assert_eq!(st5.get("VENDOR_UPDATED").map(String::as_str), Some("1"));
    assert_eq!(run_git(&repo_dir, &["diff", "--name-only"]), "");
    assert_eq!(run_git(&pob2_dir, &["rev-parse", "HEAD"]), rev5);
    assert!(!marker_path.exists());

    fs::remove_dir_all(&pob2_dir).expect("replace pob2 with shallow clone");
    run_git(
        tmp.path(),
        &[
            "clone",
            "--depth",
            "1",
            "-q",
            &pob2_url,
            pob2_dir.to_str().unwrap(),
        ],
    );
    run_git(&pob2_dir, &["fetch", "--depth", "1", "-q", "origin", &rev6]);
    run_git(&pob2_dir, &["checkout", "-q", "--detach", &rev6]);
    fs::write(repo_dir.join("vendor.lock"), render_lock(&pob2_url, &rev6))
        .expect("simulate pre-fix dirty vendor.lock on shallow vendor clone");
    commit_file(
        &seed_dir,
        "vendor.lock",
        &render_lock(&pob2_url, &rev7),
        "remote bumps to rev7",
    );
    run_git(&seed_dir, &["push", "-q", "origin", "main"]);
    let (_, st_shallow) = run_upgrade();
    assert_eq!(
        st_shallow.get("REPO_UPDATED").map(String::as_str),
        Some("1"),
        "pre-fix dirty vendor.lock on shallow --depth 1 vendor clone must still reconcile"
    );
    assert_eq!(run_git(&repo_dir, &["diff", "--name-only"]), "");
    assert_eq!(run_git(&pob2_dir, &["rev-parse", "HEAD"]), rev7);

    let custom_lock = render_lock("https://custom.invalid/fork.git", &rev7);
    fs::write(repo_dir.join("vendor.lock"), &custom_lock).expect("manual custom repo edit");
    commit_file(
        &seed_dir,
        "vendor.lock",
        &render_lock(&pob2_url, &rev8),
        "remote bumps to rev8",
    );
    run_git(&seed_dir, &["push", "-q", "origin", "main"]);
    let (out6, st6) = run_upgrade();
    assert_eq!(st6.get("REPO_UPDATED").map(String::as_str), Some("0"));
    assert!(
        String::from_utf8_lossy(&out6.stdout)
            .contains("local vendor.lock conflicts with remote vendor.lock update"),
        "conflicting manual vendor.lock edit must refuse clobbering:\n{}",
        String::from_utf8_lossy(&out6.stdout)
    );
    assert_eq!(
        fs::read_to_string(repo_dir.join("vendor.lock")).unwrap(),
        custom_lock
    );
}

#[test]
fn launcher_applies_latest_pob2_and_still_launches_when_upstream_is_broken_or_unreachable() {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let remote_dir = tmp.path().join("remote.git");
    let seed_dir = tmp.path().join("seed");
    let repo_dir = tmp.path().join("repo");
    let pob2_origin = tmp.path().join("pob2-origin");
    let tree_origin = tmp.path().join("tree-origin");

    let commit_file = |dir: &Path, file: &str| -> String {
        fs::write(dir.join(file), "stub\n").expect("write commit file");
        run_git_cmd(dir, &["add", file]);
        run_git_cmd(dir, &["commit", "-q", "-m", file]);
        run_git_cmd(dir, &["rev-parse", "HEAD"])
    };
    for origin in [&pob2_origin, &tree_origin] {
        fs::create_dir_all(origin).expect("mkdir origin");
        run_git_cmd(origin, &["init", "-q", "-b", "main"]);
    }
    let pinned_rev = commit_file(&pob2_origin, "v1.txt");
    let tree_rev = commit_file(&tree_origin, "data.json");
    seed_stub_upgrade_repo(
        tmp.path(),
        &remote_dir,
        &seed_dir,
        &[
            "upgrade.sh",
            "play-companion.sh",
            "bump-upstream.sh",
            "sync-upstream.sh",
        ],
        &render_stub_vendor_lock(
            &format!("file://{}", pob2_origin.display()),
            &pinned_rev,
            &format!("file://{}", tree_origin.display()),
            &tree_rev,
        ),
    );
    run_git_cmd(
        tmp.path(),
        &[
            "clone",
            "-q",
            remote_dir.to_str().unwrap(),
            repo_dir.to_str().unwrap(),
        ],
    );
    let launch_marker = tmp.path().join("stub_ui_launch.txt");
    install_stub_runtime_and_poe2lab(&repo_dir, Some(&launch_marker));
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("reserve free port")
        .port()
        .to_string();

    let assert_launches_on = |expected_rev: &str, case: &str| {
        let _ = fs::remove_file(&launch_marker);
        let out = Command::new("bash")
            .arg(repo_dir.join("scripts/play-companion.sh"))
            .args(["--no-open", "--port", &port])
            .output()
            .expect("run play-companion");
        let log = format!(
            "{case}:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{log}");
        assert!(launch_marker.exists(), "app must launch; {log}");
        assert!(
            fs::read_to_string(repo_dir.join("vendor.lock"))
                .unwrap()
                .contains(expected_rev),
            "vendor.lock must pin {expected_rev}; {log}"
        );
        assert_eq!(
            run_git_cmd(
                &repo_dir.join("vendor/PathOfBuilding-PoE2"),
                &["rev-parse", "HEAD"]
            ),
            expected_rev,
            "{log}"
        );
    };

    let good_rev = commit_file(&pob2_origin, "v2.txt");
    assert_launches_on(&good_rev, "newer upstream");

    commit_file(&pob2_origin, "BROKEN");
    assert_launches_on(&good_rev, "upstream that fails qualification");

    fs::rename(&pob2_origin, tmp.path().join("pob2-offline")).expect("take upstream offline");
    assert_launches_on(&good_rev, "unreachable upstream");
}

#[test]
fn overview_tree_progression_orders_levels_quests_ws_ascendancy_and_live_sync() {
    let (_tmp, paths) = create_temp_workspace();
    let fixture = fixture_path("regress/shadow_infiltrator_endgame.toml");
    create_character(
        &paths,
        CreateCharacterOptions {
            slug: "shadow-prog".to_string(),
            display_name: Some("Shadow Prog".to_string()),
            class: None,
            ascendancy: None,
            league: None,
            current_level: Some(92),
            current_milestone: Some("endgame".to_string()),
            guardrail_profile: Some("balanced".to_string()),
            from: Some(fixture.display().to_string()),
            tags: vec![],
            notes: None,
            activate: true,
        },
    )
    .expect("create character");

    let state = AppState::initialize(
        paths.clone(),
        Duration::from_secs(30),
        Duration::from_secs(60),
    )
    .expect("initialize AppState");
    let ov = compute_overview_sync(&state, "shadow-prog", Some("endgame"))
        .expect("compute planned overview");
    let tp = &ov.tree_progression;

    assert!(tp.has_live_spec);
    assert_eq!(tp.live_allocated_count, 0);
    assert_eq!(tp.total_points, 90);
    assert_eq!(tp.total_ascendancy_points, 8);
    assert!(
        tp.steps.len() >= 98,
        "expected >= 98 steps (86 set0 + 4 ws1 + 4 ws2 + 8 asc), got {}",
        tp.steps.len()
    );
    assert_eq!(tp.steps[0].estimated_level, 2);
    assert_eq!(tp.steps[0].source_label, "Lv 2");
    assert_eq!(tp.steps[0].short_badge, "L2");
    assert!(
        tp.steps.iter().any(|s| s.source_kind == "quest"
            && s.quest_banner
                .as_deref()
                .is_some_and(|b| b.contains("Act 1") && b.contains("+4 WS pts"))),
        "expected ground-truth Act 1 campaign weapon-set quest +4 banner"
    );
    assert!(
        tp.steps.iter().any(
            |s| s.pool == "ws1" && s.paired_with.as_deref().is_some_and(|p| p.contains("WS2:"))
        ),
        "expected paired WS1/WS2 weapon-set progression steps"
    );
    assert!(
        tp.steps
            .iter()
            .any(|s| s.pool == "asc" && s.source_label.starts_with("Trial 1")),
        "expected Ascendancy Trial 1 steps"
    );
    assert!(
        tp.steps.iter().any(|s| s.attribute_choice.is_some()),
        "expected resolved STR/DEX/INT attribute choices on travel nodes"
    );
    assert!(
        tp.steps.iter().any(|s| s.variant_name.is_some()),
        "expected resolved variant choice on The Grand Heist"
    );
    assert!(
        tp.steps.iter().any(|s| s.jewel_name.is_some()),
        "expected resolved socketed jewel label on jewel socket"
    );
    assert!(
        tp.acts.iter().any(|a| a.milestone == "act1")
            && tp.acts.iter().any(|a| a.milestone == "act2"),
        "expected staged acts summary"
    );

    let act1_spec = ov
        .staged_milestones
        .iter()
        .find(|s| s.milestone == "act1")
        .expect("act1 stage");
    let mut live_spec = ov.spec.clone();
    live_spec.character.level = 16;
    live_spec.tree.nodes = act1_spec.set0.clone();
    live_spec.tree.attributes.str = act1_spec.attributes.str.clone();
    live_spec.tree.attributes.dex = act1_spec.attributes.dex.clone();
    live_spec.tree.attributes.int = act1_spec.attributes.int.clone();
    let live_path = character_dir(&paths, "shadow-prog")
        .unwrap()
        .join("live.toml");
    fs::write(&live_path, live_spec.to_toml_string().unwrap()).expect("write live.toml");

    let ov_live = compute_overview_sync(&state, "shadow-prog", Some("act1"))
        .expect("compute overview with live.toml");
    assert!(ov_live.tree_progression.has_live_spec);
    assert_eq!(
        ov_live.tree_progression.live_allocated_count,
        act1_spec.set0.len()
    );
    let next_idx = ov_live
        .tree_progression
        .next_step_index
        .expect("expected next unallocated step after act1 live.toml");
    assert_eq!(next_idx, act1_spec.set0.len() + 1);
}

#[test]
fn ui_e2e_quest_tracker_and_filter_export_routes() {
    let (_tmp, paths) = create_temp_workspace();
    let fixture_spec = fixture_path("regress/shadow_infiltrator_endgame.toml");
    create_character(
        &paths,
        CreateCharacterOptions {
            slug: "shadow-s4".to_string(),
            display_name: Some("Shadow S4".to_string()),
            class: Some("Shadow".to_string()),
            ascendancy: Some("Infiltrator".to_string()),
            league: Some("Standard".to_string()),
            current_level: Some(16),
            current_milestone: Some("act1".to_string()),
            guardrail_profile: Some("balanced".to_string()),
            from: Some(fixture_spec.display().to_string()),
            activate: true,
            ..Default::default()
        },
    )
    .expect("create shadow-s4");

    let srv = TestUiServer::start_with_timeouts(paths.clone(), 90, 60);
    let addr = srv.addr;

    let ov_before = http_request(
        addr,
        "GET",
        "/api/characters/shadow-s4/overview?milestone=act1",
        None,
    );
    assert_eq!(ov_before.status, 200, "body={}", ov_before.text());
    let before_json = ov_before.json();
    let total_quests = before_json["quest_tracker"]["total_count"]
        .as_u64()
        .expect("quest_tracker.total_count");
    assert!(total_quests >= 25);
    let cold_before = before_json["eval"]["headline"]["cold_res"]
        .as_f64()
        .expect("cold_res before");

    let unclaim_resp = http_request(
        addr,
        "POST",
        "/api/characters/shadow-s4/quests",
        Some(&json!({
            "quest_id": "QuestFlagRewardPassiveCroneDropUsed",
            "claimed": false
        })),
    );
    assert_eq!(unclaim_resp.status, 200, "body={}", unclaim_resp.text());
    let ov_unclaimed = http_request(
        addr,
        "GET",
        "/api/characters/shadow-s4/overview?milestone=act1",
        None,
    )
    .json();
    let cold_unclaimed = ov_unclaimed["eval"]["headline"]["cold_res"]
        .as_f64()
        .expect("cold_res unclaimed");

    let claim_resp = http_request(
        addr,
        "POST",
        "/api/characters/shadow-s4/quests",
        Some(&json!({
            "quest_id": "QuestFlagRewardPassiveCroneDropUsed",
            "claimed": true
        })),
    );
    assert_eq!(claim_resp.status, 200, "body={}", claim_resp.text());
    let ov_claimed = http_request(
        addr,
        "GET",
        "/api/characters/shadow-s4/overview?milestone=act1",
        None,
    )
    .json();
    let cold_claimed = ov_claimed["eval"]["headline"]["cold_res"]
        .as_f64()
        .expect("cold_res claimed");
    assert!(
        (cold_claimed - cold_unclaimed - 10.0).abs() < 0.01,
        "expected Beira +10% Cold Resist via real PoB2 (before={cold_before}, unclaimed={cold_unclaimed}, claimed={cold_claimed})"
    );

    let filter_resp = http_request(
        addr,
        "POST",
        "/api/characters/shadow-s4/export-filter",
        Some(&json!({ "install": false, "milestone": "act1", "strictness": "relaxed" })),
    );
    assert_eq!(filter_resp.status, 200, "body={}", filter_resp.text());
    let filter_json = filter_resp.json();
    assert_eq!(filter_json["filename"], "poe2lab_shadow-s4.filter");
    assert!(filter_json["rule_blocks_count"].as_u64().unwrap_or(0) >= 5);
    assert_eq!(filter_json["strictness"], "relaxed");
    assert_eq!(filter_json["measured"], true);
    assert!(
        filter_json["legend"]
            .as_array()
            .is_some_and(|rules| rules.iter().all(|r| r["hidden"] == false))
    );
    assert!(
        filter_json["filter_text"]
            .as_str()
            .is_some_and(|s| s.contains("Show"))
    );

    srv.shutdown();
}

#[test]
fn live_character_state_engine_and_companion_scan_gear_e2e() {
    let (_tempdir, paths) = create_temp_workspace();

    let spec_fixture = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let created = create_character(
        &paths,
        CreateCharacterOptions {
            slug: "live-e2e".to_string(),
            display_name: Some("Live E2E".to_string()),
            class: None,
            ascendancy: None,
            league: Some("Standard".to_string()),
            current_level: Some(9),
            current_milestone: Some("act1".to_string()),
            guardrail_profile: Some("balanced".to_string()),
            from: Some(spec_fixture.display().to_string()),
            tags: Vec::new(),
            notes: None,
            activate: true,
        },
    )
    .expect("create character");

    let char_dir = character_dir(&paths, &created.slug).expect("char dir");
    let planned_before = fs::read_to_string(char_dir.join("spec.toml")).expect("read spec.toml");
    fs::write(char_dir.join("spec.act1.toml"), "[character]\nlevel = 16\n")
        .expect("write spec.act1.toml");

    let srv = TestUiServer::start(paths.clone());
    let addr = srv.addr;

    let ring_raw_1 = "Item Class: Rings\nRarity: Magic\nSapphire Ring\n--------\nRequirements:\nLevel: 8\n--------\n+22% to Cold Resistance (implicit)\n--------\n+18 to maximum Life\n";
    let ring_raw_2 = "Item Class: Rings\nRarity: Magic\nRuby Ring\n--------\nRequirements:\nLevel: 8\n--------\n+22% to Fire Resistance (implicit)\n--------\n+16 to maximum Life\n";

    let pre_eval = http_request(
        addr,
        "POST",
        "/api/characters/live-e2e/item-eval",
        Some(&json!({ "raw_text": ring_raw_1 })),
    );
    assert_eq!(pre_eval.status, 200, "body={}", pre_eval.text());
    let pre_json = pre_eval.json();
    assert_eq!(pre_json["report"]["baseline_source"], "live");
    assert_eq!(pre_json["report"]["baseline_level"], 9);
    assert_eq!(pre_json["record"]["baseline_source"], "live");
    assert_eq!(pre_json["record"]["baseline_level"], 9);
    let first_live = BuildSpec::from_file(&char_dir.join("live.toml"))
        .expect("item-eval must start a fresh live.toml");
    assert_eq!(first_live.character.level, 9);
    assert!(first_live.items.is_empty());

    let init_planned = http_request(
        addr,
        "POST",
        "/api/characters/live-e2e/live/init",
        Some(&json!({ "mode": "from_planned", "milestone": "act1" })),
    );
    assert_eq!(init_planned.status, 200, "body={}", init_planned.text());
    let init_planned_json = init_planned.json();
    assert_eq!(init_planned_json["spec"]["character"]["level"], 9);

    let init_fresh = http_request(
        addr,
        "POST",
        "/api/characters/live-e2e/live/init",
        Some(&json!({ "mode": "fresh", "milestone": "act1" })),
    );
    assert_eq!(init_fresh.status, 200, "body={}", init_fresh.text());
    let init_fresh_json = init_fresh.json();
    assert_eq!(init_fresh_json["spec"]["character"]["level"], 9);
    assert_eq!(
        init_fresh_json["spec"]["items"].as_array().map(Vec::len),
        Some(0)
    );

    let live_ov = http_request(
        addr,
        "GET",
        "/api/characters/live-e2e/overview?milestone=act1",
        None,
    );
    assert_eq!(live_ov.status, 200, "body={}", live_ov.text());
    assert_eq!(
        live_ov.json()["spec"]["character"]["level"],
        9,
        "live.toml must never inherit spec.act1.toml level 16"
    );

    let eq1 = http_request(
        addr,
        "POST",
        "/api/characters/live-e2e/live/equip",
        Some(&json!({ "raw_text": ring_raw_1, "milestone": "act1" })),
    );
    assert_eq!(eq1.status, 200, "body={}", eq1.text());
    assert_eq!(eq1.json()["slot"], "Ring 1");

    let eq2 = http_request(
        addr,
        "POST",
        "/api/characters/live-e2e/live/equip",
        Some(&json!({ "raw_text": ring_raw_2, "milestone": "act1" })),
    );
    assert_eq!(eq2.status, 200, "body={}", eq2.text());
    assert_eq!(eq2.json()["slot"], "Ring 2");

    let uneq = http_request(
        addr,
        "POST",
        "/api/characters/live-e2e/live/equip",
        Some(&json!({ "slot": "Ring 2", "unequip": true, "milestone": "act1" })),
    );
    assert_eq!(uneq.status, 200, "body={}", uneq.text());
    assert_eq!(
        uneq.json()["overview"]["spec"]["items"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );

    let edit_slot = |slot: &str, item: Option<&str>| {
        let resp = http_request(
            addr,
            "POST",
            "/api/characters/live-e2e/live/equip",
            Some(&json!({
                "slot": slot,
                "raw_text": item.map(|i| format!("Rarity: Normal\n{i}\n--------\nItem Level: 10\n")),
                "unequip": item.is_none(),
                "milestone": "act1",
            })),
        );
        assert_eq!(resp.status, 200, "{slot} {item:?} body={}", resp.text());
        let spec = BuildSpec::from_file(&char_dir.join("live.toml")).expect("load live.toml");
        let worn: Vec<String> = spec
            .items
            .iter()
            .filter_map(|it| it.slot.clone().filter(|s| s.starts_with("Weapon")))
            .collect();
        (worn, resp.json()["replaced_item"].clone())
    };
    edit_slot("Weapon 1", Some("Crude Bow"));
    edit_slot("Weapon 2", Some("Broadhead Quiver"));
    let (worn, removed) = edit_slot("Weapon 1", None);
    assert!(
        worn.is_empty(),
        "a quiver cannot stay without its bow: {worn:?}"
    );
    assert_eq!(removed, "Crude Bow + Broadhead Quiver");
    edit_slot("Weapon 1", Some("Wooden Club"));
    edit_slot("Weapon 2", Some("Splintered Tower Shield"));
    let (worn, removed) = edit_slot("Weapon 1", None);
    assert_eq!(
        worn,
        ["Weapon 2"],
        "a shield stays when the main hand is emptied"
    );
    assert_eq!(removed, "Wooden Club");
    let (worn, removed) = edit_slot("Weapon 1", Some("Crude Bow"));
    assert_eq!(worn, ["Weapon 1"], "a shield cannot stay beside a bow");
    assert_eq!(removed, "Splintered Tower Shield");
    edit_slot("Weapon 1", None);

    let planned_ov =
        compute_overview_sync(&srv.state, "live-e2e", Some("act1")).expect("planned overview");
    let first_step = planned_ov
        .tree_progression
        .steps
        .first()
        .expect("at least one progression step");
    let legal_toggle = http_request(
        addr,
        "POST",
        "/api/characters/live-e2e/live/tree",
        Some(&json!({
            "milestone": "act1",
            "toggle_node": {
                "node_id": first_step.node_id,
                "allocated": true,
                "pool": "set0",
                "attribute": first_step.attribute_choice,
            }
        })),
    );
    assert_eq!(legal_toggle.status, 200, "body={}", legal_toggle.text());
    assert!(
        legal_toggle.json()["tree_state"]["set0"]
            .as_array()
            .expect("set0")
            .iter()
            .any(|v| v.as_u64() == Some(u64::from(first_step.node_id)))
    );

    let far_node = planned_ov
        .tree_progression
        .steps
        .last()
        .expect("last step")
        .node_id;
    if far_node != first_step.node_id {
        let illegal_toggle = http_request(
            addr,
            "POST",
            "/api/characters/live-e2e/live/tree",
            Some(&json!({
                "milestone": "act1",
                "toggle_node": { "node_id": far_node, "allocated": true, "pool": "set0" }
            })),
        );
        assert_eq!(illegal_toggle.status, 422, "body={}", illegal_toggle.text());
    }

    let add_skill = http_request(
        addr,
        "POST",
        "/api/characters/live-e2e/live/skills",
        Some(&json!({
            "milestone": "act1",
            "action": "add_group",
            "gem_id": "Lightning Arrow",
            "level": 3,
        })),
    );
    assert_eq!(add_skill.status, 200, "body={}", add_skill.text());
    assert_eq!(
        add_skill.json()["spec"]["skills"].as_array().map(Vec::len),
        Some(1)
    );

    let bump_skill = http_request(
        addr,
        "POST",
        "/api/characters/live-e2e/live/skills",
        Some(&json!({
            "milestone": "act1",
            "action": "set_gem_level",
            "group_index": 1,
            "gem_index": 1,
            "level": 4,
        })),
    );
    assert_eq!(bump_skill.status, 200, "body={}", bump_skill.text());
    assert_eq!(
        bump_skill.json()["spec"]["skills"][0]["gems"][0]["level"],
        4
    );

    let live_sup = http_request(
        addr,
        "POST",
        "/api/characters/live-e2e/supports",
        Some(&json!({ "group_index": 1, "top": 3 })),
    );
    assert_eq!(live_sup.status, 200, "body={}", live_sup.text());
    assert!(
        live_sup.json()["input"]
            .as_str()
            .is_some_and(|s| s.ends_with("live.toml"))
    );

    let live_sens = http_request(
        addr,
        "POST",
        "/api/characters/live-e2e/sensitivity",
        Some(&json!({})),
    );
    assert_eq!(live_sens.status, 200, "body={}", live_sens.text());
    assert!(
        live_sens.json()["input"]
            .as_str()
            .is_some_and(|s| s.ends_with("live.toml"))
    );

    let post_eval = http_request(
        addr,
        "POST",
        "/api/characters/live-e2e/item-eval",
        Some(&json!({ "raw_text": ring_raw_2 })),
    );
    assert_eq!(post_eval.status, 200, "body={}", post_eval.text());
    assert_eq!(post_eval.json()["report"]["baseline_source"], "live");
    assert_eq!(post_eval.json()["report"]["baseline_level"], 9);

    fs::write(char_dir.join("latest_audit.json"), "{\"bogus\":true}")
        .expect("write dummy planned audit cache");
    handle_client_log_event(
        &srv.state,
        ClientLogEvent::PlayerSlain {
            timestamp: "2026/12/19 14:50:00".to_string(),
            character_name: "ShadowRunner".to_string(),
        },
    );
    let deaths = read_death_entries(&default_death_log_path(&paths, "live-e2e").unwrap())
        .expect("read live-e2e deaths");
    assert_eq!(deaths.len(), 1);
    assert_eq!(deaths[0].baseline_source.as_deref(), Some("live"));
    assert_eq!(deaths[0].baseline_level, Some(9));

    let mut sse_rx = srv.state.companion.subscribe_events();
    let mut copy_in_game = |payload: ClipboardPayload| -> Vec<String> {
        while sse_rx.try_recv().is_ok() {}
        handle_clipboard_event(
            &srv.state,
            CompanionClipboardEvent::Payload {
                source_app: Some("PathOfExileSteam".to_string()),
                payload,
            },
        );
        std::iter::from_fn(|| sse_rx.try_recv().ok())
            .map(|ev| ev.event)
            .collect()
    };
    let found_ring = ClipboardPayload::Poe2Item(ring_raw_2.to_string());
    let live_before = fs::read_to_string(char_dir.join("live.toml")).expect("read live.toml");
    assert_eq!(copy_in_game(found_ring.clone()), ["loot_eval"]);
    assert_eq!(
        fs::read_to_string(char_dir.join("live.toml")).expect("reread live.toml"),
        live_before,
        "judging a drop must not change worn gear"
    );
    assert_eq!(
        copy_in_game(found_ring.clone()),
        ["live_updated"],
        "copying the judged item again saves it as worn"
    );
    assert!(
        copy_in_game(found_ring).is_empty(),
        "an item already worn is neither judged nor saved again"
    );

    let worn_gem = ClipboardPayload::Gem(
        "Item Class: Skill Gems\nRarity: Gem\nLightning Arrow\n--------\nLevel: 6\nQuality: +5%\n"
            .to_string(),
    );
    copy_in_game(worn_gem.clone());
    copy_in_game(worn_gem);
    let gem_live = BuildSpec::from_file(&char_dir.join("live.toml")).expect("read live.toml");
    let worn_gem = &gem_live.skills[0].gems[0];
    assert_eq!((worn_gem.level, worn_gem.quality), (6, 5));

    let mut scan_worn_rings = |rings: [&str; 2]| {
        for ring in rings {
            let item = ClipboardPayload::Poe2Item(format!(
                "Item Class: Rings\nRarity: Normal\n{ring}\n--------\nItem Level: 10\n"
            ));
            copy_in_game(item.clone());
            copy_in_game(item);
        }
        let live = BuildSpec::from_file(&char_dir.join("live.toml")).expect("read live.toml");
        let mut saved: Vec<String> = live
            .items
            .iter()
            .filter(|it| it.slot.as_deref().is_some_and(|s| s.starts_with("Ring ")))
            .filter_map(|it| it.raw.lines().nth(2).map(str::to_string))
            .collect();
        saved.sort();
        assert_eq!(
            saved, rings,
            "scanning both worn rings must replace the old ones"
        );
    };
    scan_worn_rings(["Iron Ring", "Topaz Ring"]);
    scan_worn_rings(["Emerald Ring", "Iron Ring"]);

    handle_client_log_event(
        &srv.state,
        ClientLogEvent::LevelUp {
            timestamp: "2026/12/19 15:00:00".to_string(),
            character_name: "ShadowRunner".to_string(),
            class_name: "Infiltrator".to_string(),
            level: 10,
        },
    );
    let updated_prof = load_character(&paths, "live-e2e").expect("reload profile");
    assert_eq!(updated_prof.current_level, 10);
    assert_eq!(updated_prof.ascendancy.as_deref(), Some("Shadow2"));
    let updated_live = BuildSpec::from_file(&char_dir.join("live.toml")).expect("reload live.toml");
    assert_eq!(updated_live.character.level, 10);
    assert_eq!(updated_live.character.ascendancy, "Shadow2");

    poe2lab::ui::catch_up_character_from_recent_state(
        &srv.state,
        &poe2lab::copilot::ClientLogRecentState {
            events: vec![
                ClientLogEvent::ZoneEntered {
                    timestamp: "2026/12/19 15:05:00".to_string(),
                    area_id: "G2_3".to_string(),
                    area_level: 18,
                    inferred_milestone: None,
                },
                ClientLogEvent::LevelUp {
                    timestamp: "2026/12/19 15:06:00".to_string(),
                    character_name: "ShadowRunner".to_string(),
                    class_name: "Infiltrator".to_string(),
                    level: 18,
                },
            ],
            ..Default::default()
        },
    );
    let caught_up_prof = load_character(&paths, "live-e2e").expect("reload caught up profile");
    assert_eq!(caught_up_prof.current_level, 18);
    assert_eq!(caught_up_prof.current_milestone, "act2");
    let caught_up_live =
        BuildSpec::from_file(&char_dir.join("live.toml")).expect("reload live.toml");
    assert_eq!(caught_up_live.character.level, 18);

    let level_up_unascended = |level: u8| {
        handle_client_log_event(
            &srv.state,
            ClientLogEvent::LevelUp {
                timestamp: format!("2026/12/19 15:{level}:00"),
                character_name: "ShadowRunner".to_string(),
                class_name: "Shadow".to_string(),
                level,
            },
        );
    };
    level_up_unascended(19);
    let reset = http_request(
        addr,
        "POST",
        "/api/characters/live-e2e/live/init",
        Some(&json!({ "mode": "from_planned", "milestone": "act2" })),
    );
    assert_eq!(reset.status, 200, "body={}", reset.text());
    level_up_unascended(20);
    let unascended = http_request(
        addr,
        "GET",
        "/api/characters/live-e2e/overview?milestone=act2",
        None,
    );
    assert_eq!(
        unascended.status,
        200,
        "a reset before the first trial must not add the plan's ascendancy passives: {}",
        unascended.text()
    );

    let planned_after = fs::read_to_string(char_dir.join("spec.toml")).expect("read spec.toml");
    assert_eq!(
        planned_before, planned_after,
        "live mutations must never modify spec.toml"
    );

    srv.shutdown();
}

#[test]
fn ui_e2e_smart_clipboard_intelligence_routes_and_companion_sse() {
    let (_tmp, paths) = create_temp_workspace();
    let fixture_spec = fixture_path("regress/shadow_infiltrator_endgame.toml");
    create_character(
        &paths,
        CreateCharacterOptions {
            slug: "shadow-clip".to_string(),
            display_name: Some("Shadow Clip".to_string()),
            class: Some("Shadow".to_string()),
            ascendancy: Some("Infiltrator".to_string()),
            league: Some("Standard".to_string()),
            current_level: Some(92),
            current_milestone: Some("endgame".to_string()),
            guardrail_profile: Some("balanced".to_string()),
            from: Some(fixture_spec.display().to_string()),
            activate: true,
            ..Default::default()
        },
    )
    .expect("create shadow-clip");
    let clip_dir = character_dir(&paths, "shadow-clip").unwrap();
    fs::copy(clip_dir.join("spec.toml"), clip_dir.join("live.toml"))
        .expect("seed live.toml with the endgame build");

    let srv = TestUiServer::start(paths.clone());
    let (state, addr) = (Arc::clone(&srv.state), srv.addr);

    let mut sse_rx = srv.state.companion.subscribe_events();

    let waystone_raw = "\
Item Class: Waystones
Rarity: Rare
Grim Vault
Waystone (Tier 15)
--------
Waystone Tier: 15
--------
-11% maximum Player Resistances
Monster Damage Penetrates 25% Elemental Resistances
";
    let tablet_raw = "\
Item Class: Tablet
Rarity: Magic
Breach Precursor Tablet
--------
6 Maps in Range contain a Breach (implicit)
--------
15% increased Quantity of Items found in your Maps
";

    handle_clipboard_event(
        &srv.state,
        CompanionClipboardEvent::Payload {
            source_app: Some("PathOfExileSteam".to_string()),
            payload: ClipboardPayload::Waystone(waystone_raw.to_string()),
        },
    );
    handle_clipboard_event(
        &srv.state,
        CompanionClipboardEvent::Payload {
            source_app: Some("PathOfExileSteam".to_string()),
            payload: ClipboardPayload::PrecursorTablet(tablet_raw.to_string()),
        },
    );

    let mut insight_kinds = Vec::new();
    while let Ok(ev) = sse_rx.try_recv() {
        if ev.event == "clipboard_insight" {
            let parsed: Value = serde_json::from_str(&ev.data).expect("insight SSE JSON");
            insight_kinds.push(parsed["kind"].as_str().unwrap_or("").to_string());
        }
    }
    assert!(
        insight_kinds.iter().any(|k| k == "waystone"),
        "expected waystone SSE event, got {insight_kinds:?}"
    );
    assert!(
        insight_kinds.iter().any(|k| k == "precursor_tablet"),
        "expected precursor_tablet SSE event, got {insight_kinds:?}"
    );

    let comp_status = http_request(addr, "GET", "/api/companion", None);
    assert_eq!(comp_status.status, 200, "body={}", comp_status.text());
    let comp_json = comp_status.json();
    assert!(
        comp_json["last_error"].is_null(),
        "Waystone/Tablet clipboard events must never pollute last_error: {comp_json}"
    );

    let ws_resp = http_request(
        addr,
        "POST",
        "/api/characters/shadow-clip/clipboard-inspect",
        Some(&json!({ "raw_text": waystone_raw })),
    );
    assert_eq!(ws_resp.status, 200, "body={}", ws_resp.text());
    let ws_json = ws_resp.json();
    assert_eq!(ws_json["result_kind"], "insight");
    assert_eq!(ws_json["insight"]["kind"], "waystone");
    assert_eq!(ws_json["insight"]["severity"], "danger");

    let tab_resp = http_request(
        addr,
        "POST",
        "/api/characters/shadow-clip/clipboard-inspect",
        Some(&json!({ "raw_text": tablet_raw })),
    );
    assert_eq!(tab_resp.status, 200, "body={}", tab_resp.text());
    let tab_json = tab_resp.json();
    assert_eq!(tab_json["result_kind"], "insight");
    assert_eq!(tab_json["insight"]["kind"], "precursor_tablet");

    let gem_raw = "Item Class: Skill Gems\nRarity: Gem\nFireball\n--------\nLevel: 20\nQuality: +20% (augmented)\n";
    let gem_resp = http_request(
        addr,
        "POST",
        "/api/characters/shadow-clip/clipboard-inspect",
        Some(&json!({ "raw_text": gem_raw })),
    );
    assert_eq!(gem_resp.status, 200, "body={}", gem_resp.text());
    assert_eq!(gem_resp.json()["insight"]["kind"], "gem");

    let uncut_raw =
        "Item Class: Uncut Support Gems\nRarity: Currency\nUncut Support Gem\n--------\nTier: 2\n";
    let uncut_resp = http_request(
        addr,
        "POST",
        "/api/characters/shadow-clip/clipboard-inspect",
        Some(&json!({ "raw_text": uncut_raw })),
    );
    assert_eq!(uncut_resp.status, 200, "body={}", uncut_resp.text());
    assert_eq!(uncut_resp.json()["insight"]["kind"], "uncut_gem");

    let rune_raw = "Item Class: Socketable\nRarity: Currency\nDesert Rune\n--------\nRequires: Level 15\n--------\nWand: Gain 14% of Damage as Extra Fire Damage\nArmour: +14% to Fire Resistance\n";
    let rune_resp = http_request(
        addr,
        "POST",
        "/api/characters/shadow-clip/clipboard-inspect",
        Some(&json!({ "raw_text": rune_raw })),
    );
    assert_eq!(rune_resp.status, 200, "body={}", rune_resp.text());
    let rune_json = rune_resp.json();
    assert_eq!(rune_json["result_kind"], "insight");
    assert_eq!(rune_json["insight"]["kind"], "socketable");
    assert!(
        rune_json["insight"]["detail"]["slot_simulations"]
            .as_array()
            .is_some_and(|arr| !arr.is_empty())
    );

    let helm_raw = fs::read_to_string(fixture_path("items/rare_helmet_upgrade.txt")).unwrap();
    let gear_resp = http_request(
        addr,
        "POST",
        "/api/characters/shadow-clip/clipboard-inspect",
        Some(&json!({ "raw_text": helm_raw })),
    );
    assert_eq!(gear_resp.status, 200, "body={}", gear_resp.text());
    assert_eq!(gear_resp.json()["result_kind"], "item");

    let noise_resp = http_request(
        addr,
        "POST",
        "/api/characters/shadow-clip/clipboard-inspect",
        Some(&json!({ "raw_text": "hello world not an item" })),
    );
    assert_eq!(noise_resp.status, 400, "body={}", noise_resp.text());

    let out_html = _tmp.path().join("offline_clipboard_insights.html");
    export_standalone_html(&state, &out_html, Some("shadow-clip"))
        .expect("export standalone offline HTML");
    let html = fs::read_to_string(&out_html).expect("read exported HTML");
    assert!(html.contains("panels/clipboard_insights.js"));
    let script_marker = "<script>\n(function () {";
    let start = html
        .find(script_marker)
        .expect("bundled inline IIFE script start");
    let script_body = &html[start + "<script>\n".len()..];
    let end = script_body
        .find("\n    </script>")
        .expect("bundled inline IIFE script end");
    let js_path = _tmp.path().join("bundled_insights_check.js");
    fs::write(&js_path, &script_body[..end]).expect("write bundled js");
    let node_check = Command::new("node")
        .arg("--check")
        .arg(&js_path)
        .output()
        .expect("run node --check on bundled HTML JS");
    assert!(
        node_check.status.success(),
        "bundled offline JS failed node --check: {}",
        String::from_utf8_lossy(&node_check.stderr)
    );

    srv.shutdown();
}

#[test]
fn skill_roadmap_optional_skills_adapt_to_build_archetype_and_report_honest_coverage() {
    let paths = poe2lab::config::WorkspacePaths::discover(None).expect("discover workspace");
    let res = poe2lab::ui::LoadedGameResources::load(&paths).expect("load game resources");
    let dir = tempfile::TempDir::new().expect("tempdir");

    let poison_bow = BuildSpec::from_toml_str(
        r#"
[meta]
slug = "poison-bow-opt"
milestone = "act6"

[character]
class = "Ranger"
level = 16
main_socket_group = 1

[[skills]]
role = "clear_primary"
sets = [1]
full_dps = true
gems = [
  { id = "Metadata/Items/Gem/SkillGemPoisonBurstArrow", level = 5 },
  { id = "Metadata/Items/Gems/SupportGemBrutality" },
]

[[skills]]
role = "aura_reservation"
sets = [1]
gems = [
  { id = "Metadata/Items/Gem/SkillGemAttrition", level = 4 },
]

[[items]]
key = "bow"
slot = "Weapon 1"
raw = """
Rarity: MAGIC
Recurve Bow
"""
"#,
    )
    .expect("parse poison bow spec");

    let ctx = poe2lab::ui::skill_roadmap::BuildOptionContext {
        str_val: 17.0,
        dex_val: 45.0,
        int_val: 29.0,
        spirit_total: 30.0,
        spirit_unreserved: 0.0,
        evasion: 180.0,
        armour: 0.0,
        energy_shield: 45.0,
    };
    let view = poe2lab::ui::skill_roadmap::build_skill_roadmap_sync(
        dir.path(),
        &poison_bow,
        "act1",
        16,
        &res,
        Some(&ctx),
        None,
    )
    .expect("build poison bow roadmap");

    let act1 = view
        .optional_acts
        .iter()
        .find(|a| a.milestone == "act1")
        .expect("act1 optional skills");
    let act1_names: Vec<&str> = act1.options.iter().map(|o| o.name.as_str()).collect();
    assert!(act1_names.contains(&"Vine Arrow"), "got {act1_names:?}");
    assert!(act1_names.contains(&"Escape Shot"), "got {act1_names:?}");
    assert!(act1_names.contains(&"Barrage"), "got {act1_names:?}");
    assert!(!act1_names.contains(&"Poisonburst Arrow"));
    assert!(!act1_names.contains(&"Attrition"));
    assert!(!act1_names.contains(&"Lightning Arrow"));
    assert!(!act1_names.contains(&"Fireball"));
    assert!(!act1_names.contains(&"Earthquake"));

    let vine = act1
        .options
        .iter()
        .find(|o| o.name == "Vine Arrow")
        .unwrap();
    assert_eq!(vine.tier, 3);
    assert!(!vine.pob_verified);
    assert!(vine.unparsed_count > 0);

    let act2 = view
        .optional_acts
        .iter()
        .find(|a| a.milestone == "act2")
        .expect("act2 optional skills");
    let act2_names: Vec<&str> = act2.options.iter().map(|o| o.name.as_str()).collect();
    assert!(act2_names.contains(&"Gas Arrow"), "got {act2_names:?}");
    assert!(
        act2_names.contains(&"Herald of Plague"),
        "got {act2_names:?}"
    );
    assert!(act2_names.contains(&"Despair"), "got {act2_names:?}");
    let despair = act2.options.iter().find(|o| o.name == "Despair").unwrap();
    assert!(despair.pob_verified);
    assert_eq!(despair.unparsed_count, 0);

    let act3_view = poe2lab::ui::skill_roadmap::build_skill_roadmap_sync(
        dir.path(),
        &poison_bow,
        "act3",
        40,
        &res,
        Some(&ctx),
        None,
    )
    .expect("build act3 roadmap");
    let act3 = act3_view
        .optional_acts
        .iter()
        .find(|a| a.milestone == "act3")
        .expect("act3 fallback optional skills");
    assert!(act3.from_earlier);
    assert!(!act3.options.is_empty());

    let fire_spell = BuildSpec::from_toml_str(
        r#"
[meta]
slug = "fire-sorc-opt"
milestone = "act2"

[character]
class = "Sorceress"
level = 16
main_socket_group = 1

[[skills]]
role = "clear_primary"
sets = [1]
full_dps = true
gems = [
  { id = "Metadata/Items/Gem/SkillGemFireball", level = 5 },
]

[[items]]
key = "staff"
slot = "Weapon 1"
raw = """
Rarity: MAGIC
Pyrophyte Staff
"""
"#,
    )
    .expect("parse fire spell spec");
    let spell_view = poe2lab::ui::skill_roadmap::build_skill_roadmap_sync(
        dir.path(),
        &fire_spell,
        "act1",
        16,
        &res,
        None,
        None,
    )
    .expect("build fire spell roadmap");
    let spell_act1: Vec<&str> = spell_view
        .optional_acts
        .iter()
        .find(|a| a.milestone == "act1")
        .expect("spell act1")
        .options
        .iter()
        .map(|o| o.name.as_str())
        .collect();
    assert!(!spell_act1.contains(&"Herald of Ash"), "got {spell_act1:?}");
    assert!(
        !spell_act1.contains(&"Vaulting Impact"),
        "got {spell_act1:?}"
    );
    assert!(!spell_act1.contains(&"Vine Arrow"), "got {spell_act1:?}");
    assert!(
        spell_act1.contains(&"Frost Bomb") || spell_act1.contains(&"Raging Spirits"),
        "got {spell_act1:?}"
    );
}

#[test]
fn skill_roadmap_steps_follow_staged_supports_and_act_spirit() {
    let gems = |role: &str, ids: &[&str]| {
        let list: Vec<String> = ids
            .iter()
            .map(|id| format!("{{ id = \"Metadata/Items/{id}\", level = 1 }}"))
            .collect();
        format!(
            "[[skills]]\nrole = \"{role}\"\nsets = [1]\ngems = [{}]\n",
            list.join(", ")
        )
    };
    const POISONBURST: &str = "Gem/SkillGemPoisonBurstArrow";
    const ESCALATING_POISON: &str = "Gems/SupportGemComorbidity";
    let wind_dancer = gems("spirit_buff", &["Gem/SkillGemWindDancer"]);
    let plan = [
        "[meta]\nmilestone = \"early-maps\"\n[character]\nclass = \"Ranger\"\nlevel = 78\n[tree]\nnodes = [46213, 14354]\n"
            .to_string(),
        gems(
            "clear_primary",
            &[
                POISONBURST,
                "Gems/SupportGemBurstingPlague",
                "Gems/SupportGemBrutalityTwo",
                "Gem/SupportGemHeft",
                ESCALATING_POISON,
            ],
        ),
        gems("herald", &["Gem/SkillGemHeraldOfPlague"]),
        wind_dancer.clone(),
    ]
    .concat();
    let act1 = gems(
        "clear_primary",
        &[POISONBURST, "Gems/SupportGemBrutality", ESCALATING_POISON],
    ) + &wind_dancer;
    let live = "[character]\nclass = \"Ranger\"\nlevel = 60\n".to_string()
        + &gems(
            "clear_primary",
            &[
                POISONBURST,
                "Gems/SupportGemBurstingPlague",
                "Gems/SupportGemBrutalityTwo",
                "Gem/SupportGemHeft",
            ],
        );
    let dir = tempfile::TempDir::new().expect("tempdir");
    for (file, body) in [
        ("spec.toml", &plan),
        ("spec.act1.toml", &act1),
        ("live.toml", &live),
    ] {
        fs::write(dir.path().join(file), body).expect("write spec");
    }

    let paths = poe2lab::config::WorkspacePaths::discover(None).expect("discover workspace");
    let res = poe2lab::ui::LoadedGameResources::load(&paths).expect("load game resources");
    let view = poe2lab::ui::skill_roadmap::build_skill_roadmap_sync(
        dir.path(),
        &BuildSpec::from_toml_str(&live).expect("parse live spec"),
        "act5",
        60,
        &res,
        None,
        Some(&mut *common::lock_supervisor()),
    )
    .expect("build roadmap");

    let steps: Vec<(&str, &str, bool)> = view
        .acts
        .iter()
        .flat_map(|act| {
            act.steps
                .iter()
                .map(|s| (act.milestone.as_str(), s.main.as_str(), s.live_done))
        })
        .collect();
    assert_eq!(
        steps,
        vec![
            ("act1", "Poisonburst Arrow", true),
            ("act1", "Wind Dancer", false),
            ("act2", "Escalating Poison → Bursting Plague", true),
            ("act2", "Brutality I → Brutality II", true),
            ("act2", "Wind Dancer → Herald of Plague", false),
            ("act3", "Poisonburst Arrow + Escalating Poison", true),
            ("act3", "Wind Dancer", false),
            ("act5", "Escalating Poison → Heft", true),
            ("early-maps", "Poisonburst Arrow + Escalating Poison", false),
        ]
    );

    let next_changes: Vec<(&str, &str, String)> = view
        .loadouts
        .iter()
        .flat_map(|act| act.skills.iter().map(|s| (act.milestone.as_str(), s)))
        .filter_map(|(act, s)| {
            let next = s.next_change.as_ref()?;
            Some((
                act,
                s.name.as_str(),
                format!("{} {}", next.label, next.text),
            ))
        })
        .filter(|(act, ..)| ["act1", "act4"].contains(act))
        .collect();
    assert_eq!(
        next_changes,
        vec![
            (
                "act1",
                "Poisonburst Arrow",
                "Act 2 Escalating Poison → Bursting Plague, Brutality I → Brutality II".to_string()
            ),
            (
                "act1",
                "Wind Dancer",
                "Act 2 swap to Herald of Plague".to_string()
            ),
            (
                "act4",
                "Poisonburst Arrow",
                "Act 5 Escalating Poison → Heft".to_string()
            ),
        ]
    );
    let act1_filled: Vec<(&str, Option<&str>)> = view.loadouts[0].skills[0]
        .supports
        .iter()
        .map(|s| {
            (
                s.name.as_str(),
                s.filled_by.as_ref().map(|g| g.name.as_str()),
            )
        })
        .collect();
    assert_eq!(
        act1_filled,
        vec![
            ("Brutality I", Some("Brutality II")),
            ("Escalating Poison", Some("Bursting Plague")),
        ],
        "an act already passed counts the gems that replaced its own"
    );
}

#[test]
fn skill_card_ticks_change_one_live_gem_at_a_time() {
    let group = |role: &str, skill: &str, level: u32, supports: &[&str]| {
        let gems: String = supports
            .iter()
            .map(|id| format!(", {{ id = \"Metadata/Items/Gems/{id}\" }}"))
            .collect();
        format!(
            "[[skills]]\nrole = \"{role}\"\nsets = [1]\ngems = [{{ id = \"Metadata/Items/Gem/{skill}\", level = {level} }}{gems}]\n"
        )
    };
    let poisonburst = |level, supports: &[&str]| {
        group("clear_primary", "SkillGemPoisonBurstArrow", level, supports)
    };
    let wind_dancer = group("spirit_buff", "SkillGemWindDancer", 4, &[]);
    let plan = "[meta]\nmilestone = \"act2\"\n[character]\nclass = \"Ranger\"\nlevel = 32\n"
        .to_string()
        + &poisonburst(9, &["SupportGemBurstingPlague", "SupportGemBrutalityTwo"])
        + &group(
            "boss",
            "SkillGemSnipe",
            9,
            &["SupportGemBrutalityTwo", "SupportGemConcentratedEffect"],
        )
        + &group("spirit_buff", "SkillGemHeraldOfPlague", 9, &[]);
    let act1 = poisonburst(5, &["SupportGemBrutality", "SupportGemComorbidity"]) + &wind_dancer;
    let mut live = BuildSpec::from_toml_str(
        &("[character]\nclass = \"Ranger\"\nlevel = 23\n".to_string()
            + &poisonburst(5, &["SupportGemBrutality", "SupportGemMartialTempo"])
            + &wind_dancer),
    )
    .expect("parse live spec");
    let planned = BuildSpec::from_toml_str(&plan).expect("parse plan");

    let dir = tempfile::TempDir::new().expect("tempdir");
    fs::write(dir.path().join("spec.toml"), &plan).expect("write plan");
    fs::write(dir.path().join("spec.act1.toml"), &act1).expect("write act1");
    let paths = poe2lab::config::WorkspacePaths::discover(None).expect("discover workspace");
    let res = poe2lab::ui::LoadedGameResources::load(&paths).expect("load game resources");
    let act2_skills = |live: &BuildSpec| {
        fs::write(
            dir.path().join("live.toml"),
            live.to_toml_string().expect("render live"),
        )
        .expect("write live");
        poe2lab::ui::skill_roadmap::build_skill_roadmap_sync(
            dir.path(),
            live,
            "act2",
            23,
            &res,
            None,
            None,
        )
        .expect("build roadmap")
        .loadouts
        .into_iter()
        .find(|l| l.milestone == "act2")
        .expect("act2 loadout")
        .skills
    };

    let before = act2_skills(&live);
    let names: Vec<&str> = before.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["Poisonburst Arrow", "Snipe", "Herald of Plague"]
    );
    assert!(before.iter().all(|s| !s.live_done));
    let replaced: Vec<Option<&str>> = before[0]
        .supports
        .iter()
        .map(|s| s.replaces.as_ref().map(|g| g.name.as_str()))
        .collect();
    assert_eq!(replaced, vec![Some("Rapid Attacks I"), Some("Brutality I")]);

    let db =
        poe2lab::db::IndexDb::open_readonly(&paths.root.join("data/poe2.db")).expect("open index");
    for step_id in [
        &before[0].supports[0].step_id,
        &before[1].supports[0].step_id,
        &before[2].step_id,
    ] {
        poe2lab::character::apply_live_skill_action(
            &mut live,
            Some(&planned),
            res.milestones.get("act2").expect("act2 profile"),
            &db,
            poe2lab::character::LiveSkillAction::ApplyRoadmapStep {
                step_id: step_id.clone(),
                completed: true,
                milestone: None,
            },
        )
        .expect("tick a gem");
    }

    let after: Vec<(String, u32, Vec<bool>)> = act2_skills(&live)
        .into_iter()
        .map(|s| {
            let level = live
                .skills
                .iter()
                .find(|g| g.gems[0].id == s.gem_id)
                .map_or(0, |g| g.gems[0].level);
            (
                s.name,
                level,
                s.supports.iter().map(|sup| sup.live_done).collect(),
            )
        })
        .collect();
    assert_eq!(
        after,
        vec![
            ("Poisonburst Arrow".to_string(), 5, vec![true, false]),
            ("Snipe".to_string(), 9, vec![true, false]),
            ("Herald of Plague".to_string(), 9, vec![]),
        ],
        "a tick adds its own gem, plus the skill it sits in"
    );
    assert_eq!(
        live.skills.len(),
        3,
        "Herald of Plague takes Wind Dancer's place"
    );
}

#[test]
fn skill_roadmap_opens_basic_attack_sockets_by_character_level() {
    let plan = BuildSpec::from_toml_str(
        r#"
[meta]
milestone = "early-maps"

[character]
class = "Ranger"
level = 78

[[skills]]
role = "utility"
sets = [1]
gems = [
  { id = "Metadata/Items/Gem/SkillGemPlayerDefaultBow", level = 18 },
  { id = "Metadata/Items/Gems/SupportGemBrutality" },
  { id = "Metadata/Items/Gems/SupportGemMartialTempo" },
  { id = "Metadata/Items/Gems/SupportGemChain" },
  { id = "Metadata/Items/Gems/SupportGemDeceleration" },
]

[[skills]]
role = "boss"
sets = [1]
gems = [
  { id = "Metadata/Items/Gem/SkillGemSnipe", level = 18 },
  { id = "Metadata/Items/Gems/SupportGemBrutality" },
  { id = "Metadata/Items/Gems/SupportGemMartialTempo" },
  { id = "Metadata/Items/Gems/SupportGemChain" },
]
"#,
    )
    .expect("parse plan");
    let paths = poe2lab::config::WorkspacePaths::discover(None).expect("discover workspace");
    let res = poe2lab::ui::LoadedGameResources::load(&paths).expect("load game resources");
    let dir = tempfile::TempDir::new().expect("tempdir");
    let view = poe2lab::ui::skill_roadmap::build_skill_roadmap_sync(
        dir.path(),
        &plan,
        "act1",
        16,
        &res,
        None,
        None,
    )
    .expect("build roadmap");

    let links: Vec<(&str, &str, &str)> = view
        .acts
        .iter()
        .flat_map(|act| act.steps.iter())
        .filter(|s| s.kind.ends_with("-Link"))
        .map(|s| (s.kind.as_str(), s.main.as_str(), s.meta.as_str()))
        .collect();
    assert_eq!(
        links,
        vec![
            ("3-Link", "Bow Shot + Chain I", "Opens at Lv 40 · T1"),
            ("3-Link", "Snipe + Chain I", "Lesser Jeweller · T1"),
            (
                "4-Link",
                "Bow Shot + Heavy Projectiles I",
                "Opens at Lv 65 · T1"
            ),
        ]
    );
    assert_eq!(view.jeweller_order, vec!["Snipe 3L"]);
    let bow = view.rank_order.iter().find(|r| r.name == "Bow Shot");
    assert_eq!(bow.map(|r| r.note.as_str()), Some("Levels with you"));
}

#[test]
fn live_flasks_and_charms_stay_off_until_the_player_claims_uptime() {
    const BELT: &str = "Item Class: Belts\nRarity: Normal\nLinen Belt\n--------\nItem Level: 8\n--------\nHas 1 Charm Slot (implicit)\n";
    const MANA_FLASK: &str = "Item Class: Mana Flasks\nRarity: Normal\nGreater Mana Flask\n--------\nRecovers 90 Mana over 2.50 Seconds\nConsumes 10 of 70 Charges on use\nCurrently has 70 Charges\n--------\nRequires: Level 10\n--------\nItem Level: 10\n";
    const CHARM: &str = "Item Class: Charms\nRarity: Magic\nSapphire Charm of the Wide\n--------\nLasts 4 Seconds\nConsumes 20 of 50 (augmented) Charges on use\nCurrently has 50 Charges\n+25% to Cold Resistance\n--------\nRequires: Level 5\n--------\nItem Level: 7\n--------\n{ Implicit Modifier }\nUsed when you take Cold damage from a Hit\n--------\n{ Suffix Modifier \"of the Wide\" (Tier: 6) }\n26(23-30)% increased maximum Charges\n";
    const NORMAL_CHARM: &str = "Item Class: Charms\nRarity: Normal\nSapphire Charm\n--------\nLasts 4 Seconds\nConsumes 20 of 40 Charges on use\nCurrently has 40 Charges\n+25% to Cold Resistance\n--------\nRequires: Level 5\n--------\nItem Level: 7\n--------\n{ Implicit Modifier }\nUsed when you take Cold damage from a Hit\n";

    let (_tempdir, paths) = create_temp_workspace();
    create_character(
        &paths,
        CreateCharacterOptions {
            slug: "uptime-e2e".to_string(),
            display_name: Some("Uptime E2E".to_string()),
            class: Some("Ranger".to_string()),
            current_level: Some(15),
            current_milestone: Some("act1".to_string()),
            guardrail_profile: Some("balanced".to_string()),
            activate: true,
            ..Default::default()
        },
    )
    .expect("create uptime-e2e");

    let live_path = character_dir(&paths, "uptime-e2e")
        .expect("char dir")
        .join("live.toml");
    let srv = TestUiServer::start(paths.clone());
    let addr = srv.addr;

    let init = http_request(
        addr,
        "POST",
        "/api/characters/uptime-e2e/live/init",
        Some(&json!({ "mode": "fresh", "milestone": "act1" })),
    );
    assert_eq!(init.status, 200, "body={}", init.text());

    for body in [
        json!({ "raw_text": BELT, "milestone": "act1" }),
        json!({ "raw_text": MANA_FLASK, "slot": "Flask 2", "milestone": "act1" }),
        json!({ "raw_text": CHARM, "slot": "Charm 1", "milestone": "act1" }),
    ] {
        let eq = http_request(
            addr,
            "POST",
            "/api/characters/uptime-e2e/live/equip",
            Some(&body),
        );
        assert_eq!(eq.status, 200, "body={}", eq.text());
    }

    let spec_after_equip = BuildSpec::from_file(&live_path).expect("load live.toml after equip");
    let slot_active = |spec: &BuildSpec, slot: &str| {
        spec.items
            .iter()
            .find(|it| it.slot.as_deref() == Some(slot))
            .unwrap_or_else(|| panic!("missing item in {slot}"))
            .active
    };
    assert!(
        !slot_active(&spec_after_equip, "Flask 2"),
        "Flask 2 must be off after equip"
    );
    assert!(
        !slot_active(&spec_after_equip, "Charm 1"),
        "Charm 1 must be off after equip"
    );
    assert!(
        spec_after_equip.uptime_claims.is_empty(),
        "uptime_claims must be empty after equip, got {:?}",
        spec_after_equip.uptime_claims
    );

    let ov_off = http_request(
        addr,
        "GET",
        "/api/characters/uptime-e2e/overview?milestone=act1",
        None,
    );
    assert_eq!(ov_off.status, 200, "body={}", ov_off.text());
    let ov_off_json = ov_off.json();
    assert!(
        !ov_off_json["audit"]["findings"]
            .as_array()
            .expect("findings")
            .iter()
            .any(|f| f["code"] == "UNCLAIMED_FLASK_OR_CHARM_TOGGLE"),
        "off-by-default equip must not trigger UNCLAIMED_FLASK_OR_CHARM_TOGGLE"
    );
    let cold_off = ov_off_json["eval"]["raw_outputs"]["ColdResist"]
        .as_f64()
        .expect("ColdResist off");
    let ehp_off = ov_off_json["eval"]["headline"]["total_ehp"]
        .as_f64()
        .expect("total_ehp off");

    let eval_resp = http_request(
        addr,
        "POST",
        "/api/characters/uptime-e2e/item-eval",
        Some(&json!({ "raw_text": CHARM })),
    );
    assert_eq!(eval_resp.status, 200, "body={}", eval_resp.text());
    let eval_json = eval_resp.json();
    assert_eq!(eval_json["report"]["resolved_slot"], "Charm 1");
    let cold_delta = eval_json["report"]["weapon_sets"][0]["resists"]["cold"]["delta"]
        .as_f64()
        .expect("cold delta");
    assert!(
        cold_delta.abs() < 1e-6,
        "worn charm item-eval must report 0 cold delta, got {cold_delta}"
    );

    let live_before_reject = fs::read_to_string(&live_path).expect("read live.toml before reject");
    let reject = http_request(
        addr,
        "POST",
        "/api/characters/uptime-e2e/live/uptime",
        Some(&json!({ "slot": "Charm 1", "uptime": 0.5, "milestone": "act1" })),
    );
    assert_eq!(reject.status, 400, "body={}", reject.text());
    assert_eq!(
        fs::read_to_string(&live_path).expect("read live.toml after reject"),
        live_before_reject,
        "rejected uptime must leave live.toml unchanged"
    );

    let claim = http_request(
        addr,
        "POST",
        "/api/characters/uptime-e2e/live/uptime",
        Some(&json!({ "slot": "Charm 1", "uptime": 0.8, "milestone": "act1" })),
    );
    assert_eq!(claim.status, 200, "body={}", claim.text());
    let claim_json = claim.json();
    let expected_claim = vec![UptimeClaim {
        var: "Charm 1".to_string(),
        value: ConfigValue::Bool(true),
        source: ClaimSource {
            kind: "charm".to_string(),
            id: "live_charm_1".to_string(),
        },
        uptime: 0.8,
    }];
    let spec_claimed = BuildSpec::from_file(&live_path).expect("load live.toml after claim");
    assert!(slot_active(&spec_claimed, "Charm 1"));
    assert_eq!(spec_claimed.uptime_claims, expected_claim);
    let cold_on = claim_json["eval"]["raw_outputs"]["ColdResist"]
        .as_f64()
        .expect("ColdResist on");
    let ehp_on = claim_json["eval"]["headline"]["total_ehp"]
        .as_f64()
        .expect("total_ehp on");
    assert!(
        (cold_on - (cold_off + 25.0)).abs() < 1e-6,
        "expected ColdResist {cold_off} + 25, got {cold_on}"
    );
    assert!(ehp_on > ehp_off, "expected ehp {ehp_on} > {ehp_off}");
    assert!(
        !claim_json["audit"]["findings"]
            .as_array()
            .expect("findings")
            .iter()
            .any(|f| f["pass"] == 2 && f["severity"] == "error"),
        "claimed charm must have no pass 2 error findings"
    );

    let recopy = http_request(
        addr,
        "POST",
        "/api/characters/uptime-e2e/live/equip",
        Some(&json!({ "raw_text": CHARM, "slot": "Charm 1", "milestone": "act1" })),
    );
    assert_eq!(recopy.status, 200, "body={}", recopy.text());
    let spec_recopy = BuildSpec::from_file(&live_path).expect("load live.toml after recopy");
    assert!(slot_active(&spec_recopy, "Charm 1"));
    assert_eq!(spec_recopy.uptime_claims, expected_claim);

    let replace = http_request(
        addr,
        "POST",
        "/api/characters/uptime-e2e/live/equip",
        Some(&json!({ "raw_text": NORMAL_CHARM, "slot": "Charm 1", "milestone": "act1" })),
    );
    assert_eq!(replace.status, 200, "body={}", replace.text());
    let spec_replaced = BuildSpec::from_file(&live_path).expect("load live.toml after replace");
    assert!(!slot_active(&spec_replaced, "Charm 1"));
    assert!(spec_replaced.uptime_claims.is_empty());

    let re_claim = http_request(
        addr,
        "POST",
        "/api/characters/uptime-e2e/live/uptime",
        Some(&json!({ "slot": "Charm 1", "uptime": 0.9, "milestone": "act1" })),
    );
    assert_eq!(re_claim.status, 200, "body={}", re_claim.text());
    let unequip = http_request(
        addr,
        "POST",
        "/api/characters/uptime-e2e/live/equip",
        Some(&json!({ "slot": "Charm 1", "unequip": true, "milestone": "act1" })),
    );
    assert_eq!(unequip.status, 200, "body={}", unequip.text());
    let spec_unequipped = BuildSpec::from_file(&live_path).expect("load live.toml after unequip");
    assert!(spec_unequipped.uptime_claims.is_empty());
    assert!(
        !unequip.json()["overview"]["audit"]["findings"]
            .as_array()
            .expect("findings")
            .iter()
            .any(|f| f["code"] == "INVALID_CLAIM_SOURCE"),
        "unequipping claimed charm must not leave INVALID_CLAIM_SOURCE"
    );

    srv.shutdown();
}
