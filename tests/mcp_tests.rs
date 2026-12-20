mod common;

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::time::{Duration, Instant};

use common::{ensure_default_index_db, poe2lab_cmd, workspace_paths};
use poe2lab::config::WorkspacePaths;
use poe2lab::mcp::{
    ERR_INVALID_PARAMS, ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND, ERR_PARSE_ERROR, McpServer,
    McpServerConfig, TOOL_NAMES,
};
use serde_json::{Value as JsonValue, json};
use tempfile::tempdir;

fn fixture_str(rel: &str) -> String {
    common::fixture_path(rel).display().to_string()
}

fn run_cli_json(args: &[&str], allow_nonzero: bool) -> JsonValue {
    common::run_cli_json_with_env(&workspace_paths().root, args, &[], allow_nonzero)
}

/// Live stdio JSON-RPC client connected to a spawned `poe2lab mcp` child process.
struct StdioMcpClient {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl StdioMcpClient {
    fn spawn() -> Self {
        let paths = workspace_paths();
        let mut child = poe2lab_cmd()
            .arg("--root")
            .arg(&paths.root)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn `poe2lab mcp`");
        let stdin = child.stdin.take().expect("mcp stdin piped");
        let stdout = BufReader::new(child.stdout.take().expect("mcp stdout piped"));
        Self {
            child,
            stdin: Some(stdin),
            stdout,
            next_id: 1,
        }
    }

    fn send_raw_line(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{line}").expect("write line to mcp stdin");
        stdin.flush().expect("flush mcp stdin");
    }

    fn read_response(&mut self) -> JsonValue {
        let mut line = String::new();
        let n = self
            .stdout
            .read_line(&mut line)
            .expect("read line from mcp stdout");
        assert!(n > 0, "unexpected EOF waiting for MCP response");
        serde_json::from_str(line.trim()).unwrap_or_else(|e| {
            panic!("invalid JSON-RPC response from `poe2lab mcp` ({e}): {line:?}")
        })
    }

    fn request(&mut self, method: &str, params: JsonValue) -> JsonValue {
        let id = self.next_id;
        self.next_id += 1;
        let frame = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        self.send_raw_line(&serde_json::to_string(&frame).unwrap());
        let resp = self.read_response();
        assert_eq!(resp["jsonrpc"], "2.0");
        assert_eq!(resp["id"], id);
        resp
    }

    fn notify(&mut self, method: &str, params: JsonValue) {
        let frame = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.send_raw_line(&serde_json::to_string(&frame).unwrap());
    }

    fn initialize(&mut self, protocol_version: &str) -> JsonValue {
        let resp = self.request(
            "initialize",
            json!({
                "protocolVersion": protocol_version,
                "capabilities": {},
                "clientInfo": { "name": "mcp-test-client", "version": "1.0.0" }
            }),
        );
        assert!(
            resp.get("error").is_none(),
            "initialize returned error: {resp}"
        );
        self.notify("notifications/initialized", json!({}));
        resp["result"].clone()
    }

    fn call_tool_json(&mut self, name: &str, arguments: JsonValue) -> JsonValue {
        let resp = self.request(
            "tools/call",
            json!({
                "name": name,
                "arguments": arguments,
            }),
        );
        assert!(
            resp.get("error").is_none(),
            "tools/call '{name}' returned JSON-RPC error: {resp}"
        );
        let result = &resp["result"];
        assert_eq!(
            result["isError"],
            json!(false),
            "tools/call '{name}' returned isError=true: {result}"
        );

        let content = result["content"]
            .as_array()
            .expect("CallToolResult.content array");
        assert_eq!(
            content.len(),
            1,
            "expected 1 text content block for '{name}'"
        );
        assert_eq!(content[0]["type"], "text");
        let text = content[0]["text"]
            .as_str()
            .expect("CallToolResult.content[0].text string");
        let parsed: JsonValue = serde_json::from_str(text).unwrap_or_else(|e| {
            panic!("tool '{name}' text content was not valid JSON ({e}): {text}")
        });

        assert_eq!(
            result["structuredContent"], parsed,
            "structuredContent must match parsed content[0].text for '{name}'"
        );
        parsed
    }

    fn close_and_wait(mut self) -> std::process::ExitStatus {
        self.stdin.take();
        self.child.wait().expect("wait for `poe2lab mcp` exit")
    }
}

impl Drop for StdioMcpClient {
    fn drop(&mut self) {
        self.stdin.take();
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Removes ephemeral runtime fields (wall-clock timings, worker RSS, monotonic `state_id`)
/// when asserting deterministic semantic & numerical JSON parity between MCP and CLI `--json`.
fn strip_ephemeral_fields(val: &mut JsonValue, keys: &[&str]) {
    let Some(obj) = val.as_object_mut() else {
        return;
    };
    for &key in keys {
        obj.remove(key);
    }
}

fn strip_nested_field(val: &mut JsonValue, path: &[&str]) {
    if path.is_empty() {
        return;
    }
    let mut cur = val;
    for &seg in &path[..path.len() - 1] {
        let Some(next) = cur.get_mut(seg) else {
            return;
        };
        cur = next;
    }
    if let Some(obj) = cur.as_object_mut() {
        obj.remove(path[path.len() - 1]);
    }
}

fn normalize_export_paths(val: &mut JsonValue, root_dir: &Path) {
    let prefix = root_dir.display().to_string();
    fn replace_in_value(v: &mut JsonValue, prefix: &str) {
        match v {
            JsonValue::String(s) => {
                if s.starts_with(prefix) {
                    *s = s.replacen(prefix, "<OUT_DIR>", 1);
                }
            }
            JsonValue::Array(arr) => {
                for item in arr {
                    replace_in_value(item, prefix);
                }
            }
            JsonValue::Object(map) => {
                for (_, child) in map.iter_mut() {
                    replace_in_value(child, prefix);
                }
            }
            _ => {}
        }
    }
    replace_in_value(val, &prefix);
}

#[test]
fn mcp_stdio_handshake_tools_list_and_error_handling() {
    ensure_default_index_db();
    let mut client = StdioMcpClient::spawn();

    let init = client.initialize("2025-06-18");
    assert_eq!(init["protocolVersion"], "2025-06-18");
    assert_eq!(init["serverInfo"]["name"], "poe2lab");
    assert_eq!(init["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(init["capabilities"]["tools"]["listChanged"], false);

    let ping = client.request("ping", json!({}));
    assert!(ping.get("error").is_none());
    assert_eq!(ping["result"], json!({}));

    let list_resp = client.request("tools/list", json!({}));
    assert!(list_resp.get("error").is_none());
    let tools = list_resp["result"]["tools"]
        .as_array()
        .expect("tools array");
    let listed_names: Vec<&str> = tools
        .iter()
        .map(|t| t["name"].as_str().expect("tool name"))
        .collect();
    assert_eq!(listed_names, TOOL_NAMES);
    assert_eq!(listed_names.len(), 20);
    assert_eq!(
        listed_names.iter().copied().collect::<BTreeSet<_>>().len(),
        20,
        "all 20 tool names must be unique"
    );

    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        assert!(
            !tool["description"].as_str().unwrap_or("").is_empty(),
            "tool '{name}' must have a description"
        );
        let schema = &tool["inputSchema"];
        assert_eq!(
            schema["type"], "object",
            "tool '{name}' inputSchema must be a JSON object schema"
        );
        assert_eq!(
            schema["additionalProperties"], false,
            "tool '{name}' inputSchema must set additionalProperties=false"
        );
        assert!(
            schema["properties"].is_object(),
            "tool '{name}' inputSchema must define properties"
        );
    }

    let node_tool = tools
        .iter()
        .find(|t| t["name"] == "node")
        .expect("node tool");
    assert_eq!(
        node_tool["inputSchema"]["properties"]["id_or_name"]["type"],
        json!(["string", "integer"])
    );
    for tool_name in ["check_tree", "audit", "export", "solve_tree", "optimize"] {
        let t = tools
            .iter()
            .find(|t| t["name"] == tool_name)
            .unwrap_or_else(|| panic!("missing tool '{tool_name}'"));
        assert_eq!(
            t["inputSchema"]["properties"]["strict_ws_pool"]["default"],
            json!(false),
            "tool '{tool_name}' must advertise strict_ws_pool default=false"
        );
    }
    for tool_name in ["solve_tree", "optimize"] {
        let t = tools.iter().find(|t| t["name"] == tool_name).unwrap();
        assert_eq!(
            t["inputSchema"]["properties"]["max_bundle_cost"]["minimum"],
            json!(0)
        );
        assert_eq!(
            t["inputSchema"]["properties"]["max_candidates"]["minimum"],
            json!(0)
        );
    }
    let opt_tool = tools.iter().find(|t| t["name"] == "optimize").unwrap();
    assert_eq!(
        opt_tool["inputSchema"]["properties"]["ws_max_rounds"]["minimum"],
        json!(0)
    );
    assert_eq!(
        opt_tool["inputSchema"]["properties"]["ws_max_branch_size"]["minimum"],
        json!(0)
    );
    assert_eq!(
        opt_tool["inputSchema"]["properties"]["anoint_top"]["minimum"],
        json!(0)
    );
    let sup_tool = tools.iter().find(|t| t["name"] == "supports").unwrap();
    assert_eq!(
        sup_tool["inputSchema"]["properties"]["level"]["minimum"],
        json!(0)
    );

    client.send_raw_line("{not valid json");
    let parse_err = client.read_response();
    assert_eq!(parse_err["error"]["code"], ERR_PARSE_ERROR);

    client.send_raw_line(r#"{"jsonrpc":"1.0","id":"bad-ver","method":"ping"}"#);
    let inv_req = client.read_response();
    assert_eq!(inv_req["id"], "bad-ver");
    assert_eq!(inv_req["error"]["code"], ERR_INVALID_REQUEST);

    let unknown_method = client.request("nonexistent/method", json!({}));
    assert_eq!(unknown_method["error"]["code"], ERR_METHOD_NOT_FOUND);

    let unknown_tool = client.request(
        "tools/call",
        json!({ "name": "does_not_exist", "arguments": {} }),
    );
    assert_eq!(unknown_tool["error"]["code"], ERR_INVALID_PARAMS);

    let bad_args = client.request(
        "tools/call",
        json!({ "name": "query", "arguments": { "text": "Fireball", "unknown_flag": true } }),
    );
    assert_eq!(bad_args["error"]["code"], ERR_INVALID_PARAMS);

    let bad_item_eval = client.request(
        "tools/call",
        json!({ "name": "item_eval", "arguments": { "build": "x.toml", "item": "-" } }),
    );
    assert_eq!(bad_item_eval["error"]["code"], ERR_INVALID_PARAMS);

    for tool_name in ["solve_tree", "optimize"] {
        for bad_noise in [-5.0, -0.01, 0.2501, 1.0] {
            let bad_noise_resp = client.request(
                "tools/call",
                json!({
                    "name": tool_name,
                    "arguments": { "spec": "x.toml", "exploration_noise": bad_noise }
                }),
            );
            assert_eq!(
                bad_noise_resp["error"]["code"], ERR_INVALID_PARAMS,
                "{tool_name} exploration_noise={bad_noise} must return ERR_INVALID_PARAMS"
            );
        }
    }

    for bad_sup in [
        json!({ "spec": "x.toml", "group": 0 }),
        json!({ "spec": "x.toml", "replace_gem": 0 }),
        json!({ "spec": "x.toml", "weapon_set": 0 }),
    ] {
        let resp = client.request(
            "tools/call",
            json!({ "name": "supports", "arguments": bad_sup }),
        );
        assert_eq!(resp["error"]["code"], ERR_INVALID_PARAMS);
    }

    let bad_death = client.request(
        "tools/call",
        json!({
            "name": "death_log",
            "arguments": {
                "build": "x.toml",
                "damage_type": "confetti",
                "kind": "hit",
                "source": "Boss"
            }
        }),
    );
    assert_eq!(bad_death["error"]["code"], ERR_INVALID_PARAMS);

    let bad_death_source = client.request(
        "tools/call",
        json!({
            "name": "death_log",
            "arguments": {
                "build": "x.toml",
                "damage_type": "physical",
                "kind": "hit",
                "source": "   "
            }
        }),
    );
    assert_eq!(bad_death_source["error"]["code"], ERR_INVALID_PARAMS);

    let bad_radar = client.request(
        "tools/call",
        json!({ "name": "radar", "arguments": { "timeout_secs": 0 } }),
    );
    assert_eq!(bad_radar["error"]["code"], ERR_INVALID_PARAMS);

    let missing_spec = client.request(
        "tools/call",
        json!({ "name": "check_tree", "arguments": { "spec": "/nonexistent/path/missing.toml" } }),
    );
    assert!(missing_spec.get("error").is_none());
    assert_eq!(missing_spec["result"]["isError"], true);
    let err_text = missing_spec["result"]["content"][0]["text"]
        .as_str()
        .expect("error message text");
    assert!(!err_text.is_empty());

    let ping_after = client.request("ping", json!({}));
    assert_eq!(ping_after["result"], json!({}));
    let status = client.close_and_wait();
    assert!(
        status.success(),
        "`poe2lab mcp` should exit 0 on EOF, got {status}"
    );
}

#[test]
fn mcp_non_pob_tools_match_cli_json() {
    ensure_default_index_db();
    let mut client = StdioMcpClient::spawn();
    let init = client.initialize("2024-11-05");
    assert_eq!(init["protocolVersion"], "2024-11-05");

    let shadow_fixture = fixture_str("regress/shadow_infiltrator_endgame.toml");

    let mcp_query = client.call_tool_json(
        "query",
        json!({ "text": "Fireball", "kind": "gem", "limit": 5, "detail": "full" }),
    );
    let cli_query = run_cli_json(
        &["query", "Fireball", "--kind", "gem", "--limit", "5"],
        false,
    );
    assert_eq!(mcp_query, cli_query, "MCP `query` must match CLI `--json`");

    let mcp_query_headline = client.call_tool_json(
        "query",
        json!({ "text": "Fireball", "kind": "gem", "limit": 5 }),
    );
    let cli_query_headline = run_cli_json(
        &[
            "query", "Fireball", "--kind", "gem", "--limit", "5", "--detail", "headline",
        ],
        false,
    );
    assert_eq!(
        mcp_query_headline, cli_query_headline,
        "MCP `query` headline must match CLI `--json --detail headline`"
    );

    let mcp_node_str =
        client.call_tool_json("node", json!({ "id_or_name": "50042", "class": "Duelist" }));
    let mcp_node_int =
        client.call_tool_json("node", json!({ "id_or_name": 50042, "class": "Duelist" }));
    let cli_node = run_cli_json(&["node", "50042", "--class", "Duelist"], false);
    assert_eq!(
        mcp_node_str, cli_node,
        "MCP `node` (string ID) must match CLI `--json`"
    );
    assert_eq!(
        mcp_node_int, cli_node,
        "MCP `node` (int ID) must match CLI `--json`"
    );

    let mcp_node_spec = client.call_tool_json(
        "node",
        json!({ "id_or_name": 31950, "spec": shadow_fixture }),
    );
    let cli_node_spec = run_cli_json(&["node", "31950", "--spec", &shadow_fixture], false);
    assert_eq!(
        mcp_node_spec, cli_node_spec,
        "MCP `node` (with spec) must match CLI `--json`"
    );
    assert_eq!(mcp_node_spec["provenance"]["status"], "no_provenance");

    let mcp_tree = client.call_tool_json("check_tree", json!({ "spec": shadow_fixture }));
    let cli_tree = run_cli_json(&["check-tree", &shadow_fixture], false);
    assert_eq!(
        mcp_tree, cli_tree,
        "MCP `check_tree` must match CLI `--json`"
    );
    assert_eq!(mcp_tree["legal"], true);
    assert_eq!(mcp_tree["budget"]["strict_ws_pool"], false);

    let mcp_syn = client.call_tool_json(
        "synergy",
        json!({ "mechanic": "bleed", "limit": 5, "detail": "full" }),
    );
    let cli_syn = run_cli_json(&["synergy", "--mechanic", "bleed", "--limit", "5"], false);
    assert_eq!(mcp_syn, cli_syn, "MCP `synergy` must match CLI `--json`");

    let mcp_syn_headline =
        client.call_tool_json("synergy", json!({ "mechanic": "bleed", "limit": 5 }));
    let cli_syn_headline = run_cli_json(
        &[
            "synergy",
            "--mechanic",
            "bleed",
            "--limit",
            "5",
            "--detail",
            "headline",
        ],
        false,
    );
    assert_eq!(
        mcp_syn_headline, cli_syn_headline,
        "MCP `synergy` headline must match CLI `--json --detail headline`"
    );

    let mcp_radar_off = client.call_tool_json(
        "radar",
        json!({ "offline": true, "skill": "Fireball", "unique": "Alpha's Howl" }),
    );
    let cli_radar_off = run_cli_json(
        &[
            "radar",
            "--offline",
            "--skill",
            "Fireball",
            "--unique",
            "Alpha's Howl",
        ],
        false,
    );
    assert_eq!(
        mcp_radar_off, cli_radar_off,
        "MCP `radar --offline` must match CLI `--json`"
    );
    assert_eq!(mcp_radar_off["status"], "offline");
    assert_eq!(mcp_radar_off["local_matches"]["db_available"], true);

    let snap_dir = tempdir().expect("radar snapshot tempdir");
    let snap_path = snap_dir.path().join("radar_snap.json");
    fs::write(
        &snap_path,
        serde_json::to_string_pretty(&json!({
            "build_index_state": {
                "leagueBuilds": [{
                    "leagueName": "Conquerors of Wraeclast",
                    "leagueUrl": "conquerors",
                    "total": 1000,
                    "hardcore": false,
                    "frozen": false,
                    "statistics": [
                        { "class": "Shadow", "percentage": 14.5, "trend": 1.2 },
                        { "class": "Infiltrator", "percentage": 3.1, "trend": 0.4 }
                    ]
                }]
            },
            "exchange_overviews": {
                "Currency": {
                    "core": {
                        "primary": "divine",
                        "secondary": "exalted",
                        "rates": { "exalted": 120.0, "chaos": 40.0 },
                        "items": []
                    },
                    "lines": [
                        { "id": "exalted", "primaryValue": 0.008333, "volumePrimaryValue": 5000.0 }
                    ],
                    "items": [
                        { "id": "exalted", "name": "Exalted Orb", "category": "Currency" }
                    ]
                }
            }
        }))
        .unwrap(),
    )
    .expect("write snapshot");
    let snap_str = snap_path.display().to_string();
    let mcp_radar_snap = client.call_tool_json(
        "radar",
        json!({ "snapshot": snap_str, "skill": "Infiltrator" }),
    );
    let cli_radar_snap = run_cli_json(
        &["radar", "--snapshot", &snap_str, "--skill", "Infiltrator"],
        false,
    );
    assert_eq!(
        mcp_radar_snap, cli_radar_snap,
        "MCP `radar --snapshot` must match CLI `--json`"
    );
    assert_eq!(mcp_radar_snap["status"], "snapshot");

    let death_dir = tempdir().expect("death log tempdir");
    let mcp_log_path = death_dir.path().join("mcp_deaths.jsonl");
    let cli_log_path = death_dir.path().join("cli_deaths.jsonl");
    let mut mcp_death_noeval = client.call_tool_json(
        "death_log",
        json!({
            "build": shadow_fixture,
            "damage_type": "chaos",
            "kind": "hit",
            "source": "Boss Chaos Slam",
            "area_mods": ["-12% maximum resistances"],
            "notes": "MCP test note",
            "no_eval": true,
            "log_file": mcp_log_path.display().to_string(),
        }),
    );
    let mut cli_death_noeval = run_cli_json(
        &[
            "death-log",
            "--build",
            &shadow_fixture,
            "--damage-type",
            "chaos",
            "--kind",
            "hit",
            "--source",
            "Boss Chaos Slam",
            "--area-mods",
            "-12% maximum resistances",
            "--notes",
            "MCP test note",
            "--no-eval",
            "--log-file",
            &cli_log_path.display().to_string(),
        ],
        false,
    );
    assert!(mcp_log_path.is_file());
    assert!(
        mcp_death_noeval["entry"]["id"]
            .as_str()
            .is_some_and(|s| s.starts_with("death-"))
    );
    assert!(
        cli_death_noeval["entry"]["id"]
            .as_str()
            .is_some_and(|s| s.starts_with("death-"))
    );
    strip_ephemeral_fields(&mut mcp_death_noeval, &["log_path"]);
    strip_ephemeral_fields(&mut cli_death_noeval, &["log_path"]);
    strip_nested_field(&mut mcp_death_noeval, &["entry", "timestamp_utc"]);
    strip_nested_field(&mut cli_death_noeval, &["entry", "timestamp_utc"]);
    strip_nested_field(&mut mcp_death_noeval, &["entry", "id"]);
    strip_nested_field(&mut cli_death_noeval, &["entry", "id"]);
    assert_eq!(
        mcp_death_noeval, cli_death_noeval,
        "MCP `death_log` (no_eval) must match CLI `--json`"
    );

    let mcp_export_dir = tempdir().expect("mcp export tempdir");
    let cli_export_dir = tempdir().expect("cli export tempdir");
    let mut mcp_export = client.call_tool_json(
        "export",
        json!({
            "spec": shadow_fixture,
            "out": mcp_export_dir.path().display().to_string(),
            "milestones": ["endgame"],
        }),
    );
    let mut cli_export = run_cli_json(
        &[
            "export",
            &shadow_fixture,
            "--out",
            &cli_export_dir.path().display().to_string(),
            "--milestone",
            "endgame",
        ],
        false,
    );
    let mcp_build_path = PathBuf::from(
        mcp_export["staged_files"][0]["path"]
            .as_str()
            .expect("mcp staged file path"),
    );
    let cli_build_path = PathBuf::from(
        cli_export["staged_files"][0]["path"]
            .as_str()
            .expect("cli staged file path"),
    );
    assert_eq!(
        fs::read_to_string(&mcp_build_path).expect("read mcp .build"),
        fs::read_to_string(&cli_build_path).expect("read cli .build"),
        "emitted .build file contents must be byte-identical"
    );
    normalize_export_paths(&mut mcp_export, mcp_export_dir.path());
    normalize_export_paths(&mut cli_export, cli_export_dir.path());
    assert_eq!(
        mcp_export, cli_export,
        "MCP `export` must match CLI `--json`"
    );

    let mut mcp_doc = client.call_tool_json("doctor", json!({}));
    let mut cli_doc = run_cli_json(&["doctor"], false);
    assert_eq!(mcp_doc["healthy"], true);
    assert_eq!(cli_doc["healthy"], true);
    strip_nested_field(&mut mcp_doc, &["worker", "boot_info", "boot_ms"]);
    strip_nested_field(&mut mcp_doc, &["worker", "boot_info", "rss_mb"]);
    strip_nested_field(&mut cli_doc, &["worker", "boot_info", "boot_ms"]);
    strip_nested_field(&mut cli_doc, &["worker", "boot_info", "rss_mb"]);
    assert_eq!(mcp_doc, cli_doc, "MCP `doctor` must match CLI `--json`");

    let status = client.close_and_wait();
    assert!(status.success());
}

#[test]
fn mcp_pob_tools_match_cli_json_and_reuse_single_supervisor() {
    ensure_default_index_db();
    let mut client = StdioMcpClient::spawn();
    client.initialize("2025-06-18");

    let shadow_fixture = fixture_str("regress/shadow_infiltrator_endgame.toml");
    let duelist_fixture = fixture_str("regress/duelist_maa_triset.toml");
    let helmet_fixture = fixture_str("items/rare_helmet_upgrade.txt");

    let mut mcp_eval_1 = client.call_tool_json(
        "eval",
        json!({ "input": shadow_fixture, "weapon_set": 1, "detail": "full" }),
    );
    let state_id_1 = mcp_eval_1["state_id"].as_u64().expect("state_id_1");
    assert_eq!(
        state_id_1, 1,
        "first PoB2 load on fresh persistent worker gets state_id=1"
    );

    let mut cli_eval_1 = run_cli_json(&["eval", &shadow_fixture, "--weapon-set", "1"], false);
    strip_ephemeral_fields(&mut mcp_eval_1, &["timings_ms", "state_id"]);
    strip_ephemeral_fields(&mut cli_eval_1, &["timings_ms", "state_id"]);
    assert_eq!(
        mcp_eval_1, cli_eval_1,
        "MCP `eval` (Shadow) must match CLI `--json`"
    );

    let mut mcp_eval_headline =
        client.call_tool_json("eval", json!({ "input": shadow_fixture, "weapon_set": 1 }));
    let mut cli_eval_headline = run_cli_json(
        &[
            "eval",
            &shadow_fixture,
            "--weapon-set",
            "1",
            "--detail",
            "headline",
        ],
        false,
    );
    strip_ephemeral_fields(&mut mcp_eval_headline, &["state_id"]);
    strip_ephemeral_fields(&mut cli_eval_headline, &["state_id"]);
    assert_eq!(
        mcp_eval_headline, cli_eval_headline,
        "MCP `eval` headline (Shadow) must match CLI `--json --detail headline`"
    );

    let t_warm = Instant::now();
    let mcp_eval_2 = client.call_tool_json(
        "eval",
        json!({ "input": duelist_fixture, "weapon_set": 1, "detail": "full" }),
    );
    let warm_ms = t_warm.elapsed().as_millis();
    let state_id_2 = mcp_eval_2["state_id"].as_u64().expect("state_id_2");
    assert_eq!(
        state_id_2,
        state_id_1 + 1,
        "second eval must reuse persistent worker (expected state_id={}, got {}; warm_ms={warm_ms})",
        state_id_1 + 1,
        state_id_2
    );
    assert_eq!(mcp_eval_2["character"]["class_name"], "Duelist");
    assert!(
        mcp_eval_2["outputs"]["Life"]
            .as_f64()
            .is_some_and(|v| v > 0.0),
        "Duelist eval must report positive Life: {mcp_eval_2}"
    );
    assert!(
        mcp_eval_2["outputs"]["FullDPS"]
            .as_f64()
            .is_some_and(|v| v > 0.0),
        "Duelist eval must report positive FullDPS: {mcp_eval_2}"
    );

    let mcp_item = client.call_tool_json(
        "item_eval",
        json!({ "build": shadow_fixture, "item": helmet_fixture }),
    );
    let cli_item = run_cli_json(
        &[
            "item-eval",
            "--build",
            &shadow_fixture,
            "--item",
            &helmet_fixture,
        ],
        false,
    );
    assert_eq!(
        mcp_item, cli_item,
        "MCP `item_eval` (file) must match CLI `--json`"
    );

    let raw_helmet = fs::read_to_string(&helmet_fixture).expect("read helmet fixture");
    let mut mcp_item_inline = client.call_tool_json(
        "item_eval",
        json!({ "build": shadow_fixture, "item_text": raw_helmet }),
    );
    assert_eq!(mcp_item_inline["item_source"], json!({ "kind": "inline" }));
    mcp_item_inline["item_source"] = mcp_item["item_source"].clone();
    assert_eq!(
        mcp_item_inline, mcp_item,
        "MCP `item_eval` with `item_text` must match `item` file deltas"
    );

    let mut mcp_sens = client.call_tool_json(
        "sensitivity",
        json!({ "spec": shadow_fixture, "sort": "offence", "detail": "full" }),
    );
    let mut cli_sens = run_cli_json(
        &["sensitivity", &shadow_fixture, "--sort", "offence"],
        false,
    );
    strip_ephemeral_fields(&mut mcp_sens, &["duration_ms"]);
    strip_ephemeral_fields(&mut cli_sens, &["duration_ms"]);
    assert_eq!(
        mcp_sens, cli_sens,
        "MCP `sensitivity` must match CLI `--json`"
    );

    let mcp_sens_headline = client.call_tool_json(
        "sensitivity",
        json!({ "spec": shadow_fixture, "sort": "offence" }),
    );
    let cli_sens_headline = run_cli_json(
        &[
            "sensitivity",
            &shadow_fixture,
            "--sort",
            "offence",
            "--detail",
            "headline",
        ],
        false,
    );
    assert_eq!(
        mcp_sens_headline, cli_sens_headline,
        "MCP `sensitivity` headline must match CLI `--json --detail headline`"
    );

    let candidate_supports = [
        "Metadata/Items/Gems/SupportGemElementalFocus",
        "Metadata/Items/Gem/SupportGemConsideredCasting",
        "Metadata/Items/Gems/SupportGemAcceleration",
    ];
    let mut mcp_sup = client.call_tool_json(
        "supports",
        json!({
            "spec": shadow_fixture,
            "group": 1,
            "candidate_supports": candidate_supports,
            "detail": "full",
        }),
    );
    let mut cli_sup = run_cli_json(
        &[
            "supports",
            &shadow_fixture,
            "--group",
            "1",
            "--support",
            candidate_supports[0],
            "--support",
            candidate_supports[1],
            "--support",
            candidate_supports[2],
        ],
        false,
    );
    strip_ephemeral_fields(&mut mcp_sup, &["duration_ms"]);
    strip_ephemeral_fields(&mut cli_sup, &["duration_ms"]);
    assert_eq!(mcp_sup, cli_sup, "MCP `supports` must match CLI `--json`");

    let mcp_sup_headline = client.call_tool_json(
        "supports",
        json!({
            "spec": shadow_fixture,
            "group": 1,
            "candidate_supports": candidate_supports,
        }),
    );
    let cli_sup_headline = run_cli_json(
        &[
            "supports",
            &shadow_fixture,
            "--group",
            "1",
            "--support",
            candidate_supports[0],
            "--support",
            candidate_supports[1],
            "--support",
            candidate_supports[2],
            "--detail",
            "headline",
        ],
        false,
    );
    assert_eq!(
        mcp_sup_headline, cli_sup_headline,
        "MCP `supports` headline must match CLI `--json --detail headline`"
    );

    let mut mcp_what_if = client.call_tool_json(
        "what_if",
        json!({ "spec": shadow_fixture, "patches": [{ "remove": [31950] }] }),
    );
    let mut cli_what_if = run_cli_json(&["what-if", &shadow_fixture, "--remove", "31950"], false);
    strip_ephemeral_fields(&mut mcp_what_if, &["timings_ms"]);
    strip_ephemeral_fields(&mut cli_what_if, &["timings_ms"]);
    assert_eq!(
        mcp_what_if, cli_what_if,
        "MCP `what_if` must match CLI `--json`"
    );

    let mcp_audit_headline = client.call_tool_json("audit", json!({ "spec": shadow_fixture }));
    let cli_audit_headline =
        run_cli_json(&["audit", &shadow_fixture, "--detail", "headline"], true);
    assert_eq!(
        mcp_audit_headline, cli_audit_headline,
        "MCP `audit` headline must match CLI `--json --detail headline`"
    );

    let mcp_audit =
        client.call_tool_json("audit", json!({ "spec": shadow_fixture, "detail": "full" }));
    assert_eq!(
        mcp_audit["tree_legality"]["budget"]["strict_ws_pool"],
        false
    );
    let cli_audit_default = run_cli_json(&["audit", &shadow_fixture], true);
    assert_eq!(
        mcp_audit, cli_audit_default,
        "MCP `audit` (default strict_ws_pool=false) must match CLI default `--json`"
    );
    let cli_audit_no_strict =
        run_cli_json(&["audit", &shadow_fixture, "--no-strict-ws-pool"], true);
    assert_eq!(
        mcp_audit, cli_audit_no_strict,
        "MCP `audit` (default strict_ws_pool=false) must match CLI `--no-strict-ws-pool --json`"
    );

    let mcp_audit_strict = client.call_tool_json(
        "audit",
        json!({ "spec": shadow_fixture, "strict_ws_pool": true, "detail": "full" }),
    );
    assert_eq!(
        mcp_audit_strict["tree_legality"]["budget"]["strict_ws_pool"],
        true
    );
    let cli_audit_strict = run_cli_json(&["audit", &shadow_fixture, "--strict-ws-pool"], true);
    assert_eq!(
        mcp_audit_strict, cli_audit_strict,
        "MCP `audit` (strict_ws_pool=true) must match CLI `--strict-ws-pool --json`"
    );
    assert_eq!(mcp_audit_strict["milestone"], mcp_audit["milestone"]);

    let live_death_dir = tempdir().expect("live death log tempdir");
    let mcp_live_log = live_death_dir.path().join("mcp_live_deaths.jsonl");
    let cli_live_log = live_death_dir.path().join("cli_live_deaths.jsonl");
    let mut mcp_death_live = client.call_tool_json(
        "death_log",
        json!({
            "build": shadow_fixture,
            "damage_type": "physical",
            "kind": "hit",
            "source": "Boss Slam",
            "slug": "mcp-live-death-parity-test",
            "log_file": mcp_live_log.display().to_string(),
        }),
    );
    let mut cli_death_live = run_cli_json(
        &[
            "death-log",
            "--build",
            &shadow_fixture,
            "--damage-type",
            "physical",
            "--kind",
            "hit",
            "--source",
            "Boss Slam",
            "--slug",
            "mcp-live-death-parity-test",
            "--log-file",
            &cli_live_log.display().to_string(),
        ],
        false,
    );
    assert_eq!(mcp_death_live["entry"]["audit_source"], "live_pass4");
    assert!(
        mcp_death_live["entry"]["id"]
            .as_str()
            .is_some_and(|s| s.starts_with("death-"))
    );
    assert!(
        cli_death_live["entry"]["id"]
            .as_str()
            .is_some_and(|s| s.starts_with("death-"))
    );
    strip_ephemeral_fields(&mut mcp_death_live, &["log_path"]);
    strip_ephemeral_fields(&mut cli_death_live, &["log_path"]);
    strip_nested_field(&mut mcp_death_live, &["entry", "timestamp_utc"]);
    strip_nested_field(&mut cli_death_live, &["entry", "timestamp_utc"]);
    strip_nested_field(&mut mcp_death_live, &["entry", "id"]);
    strip_nested_field(&mut cli_death_live, &["entry", "id"]);
    assert_eq!(
        mcp_death_live, cli_death_live,
        "MCP `death_log` (live Pass 4) must match CLI `--json`"
    );

    let mut mcp_solve = client.call_tool_json(
        "solve_tree",
        json!({
            "spec": shadow_fixture,
            "backbone_only": true,
            "allow_unverified": true,
            "seed": 7,
            "detail": "full",
        }),
    );
    let mut cli_solve = run_cli_json(
        &[
            "solve-tree",
            &shadow_fixture,
            "--backbone-only",
            "--allow-unverified",
            "--seed",
            "7",
        ],
        true,
    );
    strip_ephemeral_fields(&mut mcp_solve, &["timings_ms"]);
    strip_ephemeral_fields(&mut cli_solve, &["timings_ms"]);
    strip_nested_field(&mut mcp_solve, &["ascendancy", "duration_ms"]);
    strip_nested_field(&mut cli_solve, &["ascendancy", "duration_ms"]);
    strip_nested_field(&mut mcp_solve, &["provenance", "run", "created_at"]);
    strip_nested_field(&mut cli_solve, &["provenance", "run", "created_at"]);
    assert_eq!(
        mcp_solve, cli_solve,
        "MCP `solve_tree` must match CLI `--json`"
    );

    let mut mcp_solve_headline = client.call_tool_json(
        "solve_tree",
        json!({
            "spec": shadow_fixture,
            "backbone_only": true,
            "allow_unverified": true,
            "seed": 7,
        }),
    );
    let mut cli_solve_headline = run_cli_json(
        &[
            "solve-tree",
            &shadow_fixture,
            "--backbone-only",
            "--allow-unverified",
            "--seed",
            "7",
            "--detail",
            "headline",
        ],
        true,
    );
    strip_ephemeral_fields(&mut mcp_solve_headline, &["duration_ms"]);
    strip_ephemeral_fields(&mut cli_solve_headline, &["duration_ms"]);
    assert_eq!(
        mcp_solve_headline, cli_solve_headline,
        "MCP `solve_tree` headline must match CLI `--json --detail headline`"
    );

    let mcp_solve_zero = client.call_tool_json(
        "solve_tree",
        json!({
            "spec": shadow_fixture,
            "max_bundle_cost": 0,
            "max_candidates": 0,
            "max_main_points": 14,
            "allow_unverified": true,
            "seed": 7,
            "detail": "full",
        }),
    );
    assert_eq!(mcp_solve_zero["solved"], true);
    assert_eq!(mcp_solve_zero["tree_legality"]["legal"], true);

    let mut mcp_opt = client.call_tool_json(
        "optimize",
        json!({
            "spec": shadow_fixture,
            "seed": 7,
            "max_bundle_cost": 0,
            "max_candidates": 0,
            "max_main_points": 14,
            "ws_max_rounds": 0,
            "ws_max_branch_size": 0,
            "anoint_top": 0,
            "skip_anoint": true,
            "allow_unverified": true,
            "detail": "full",
        }),
    );
    let mut cli_opt = run_cli_json(
        &[
            "optimize",
            &shadow_fixture,
            "--seed",
            "7",
            "--max-bundle-cost",
            "0",
            "--max-candidates",
            "0",
            "--max-main-points",
            "14",
            "--ws-max-rounds",
            "0",
            "--ws-max-branch-size",
            "0",
            "--anoint-top",
            "0",
            "--skip-anoint",
            "--allow-unverified",
        ],
        true,
    );
    strip_ephemeral_fields(&mut mcp_opt, &["timings_ms"]);
    strip_ephemeral_fields(&mut cli_opt, &["timings_ms"]);
    strip_nested_field(&mut mcp_opt, &["ascendancy", "duration_ms"]);
    strip_nested_field(&mut cli_opt, &["ascendancy", "duration_ms"]);
    strip_nested_field(&mut mcp_opt, &["provenance", "run", "created_at"]);
    strip_nested_field(&mut cli_opt, &["provenance", "run", "created_at"]);
    assert_eq!(mcp_opt, cli_opt, "MCP `optimize` must match CLI `--json`");

    let mut mcp_opt_headline = client.call_tool_json(
        "optimize",
        json!({
            "spec": shadow_fixture,
            "seed": 7,
            "max_bundle_cost": 0,
            "max_candidates": 0,
            "max_main_points": 14,
            "ws_max_rounds": 0,
            "ws_max_branch_size": 0,
            "anoint_top": 0,
            "skip_anoint": true,
            "allow_unverified": true,
        }),
    );
    let mut cli_opt_headline = run_cli_json(
        &[
            "optimize",
            &shadow_fixture,
            "--seed",
            "7",
            "--max-bundle-cost",
            "0",
            "--max-candidates",
            "0",
            "--max-main-points",
            "14",
            "--ws-max-rounds",
            "0",
            "--ws-max-branch-size",
            "0",
            "--anoint-top",
            "0",
            "--skip-anoint",
            "--allow-unverified",
            "--detail",
            "headline",
        ],
        true,
    );
    strip_ephemeral_fields(&mut mcp_opt_headline, &["duration_ms"]);
    strip_ephemeral_fields(&mut cli_opt_headline, &["duration_ms"]);
    assert_eq!(
        mcp_opt_headline, cli_opt_headline,
        "MCP `optimize` headline must match CLI `--json --detail headline`"
    );

    let mut mcp_eval_final = client.call_tool_json(
        "eval",
        json!({ "input": shadow_fixture, "weapon_set": 1, "detail": "full" }),
    );
    let state_id_final = mcp_eval_final["state_id"].as_u64().expect("state_id_final");
    assert!(
        state_id_final > state_id_2 + 5,
        "expected persistent worker state_id to advance across item_eval/sensitivity/supports/audit/death_log/solve_tree/optimize (got {state_id_final} after {state_id_2})"
    );
    strip_ephemeral_fields(&mut mcp_eval_final, &["timings_ms", "state_id"]);
    assert_eq!(
        mcp_eval_final, mcp_eval_1,
        "final eval on persistent worker must match first eval bit-for-bit"
    );

    let mcp_sup_zero = client.call_tool_json(
        "supports",
        json!({
            "spec": shadow_fixture,
            "group": 1,
            "level": 0,
            "candidate_supports": [candidate_supports[0]],
        }),
    );
    assert!(
        mcp_sup_zero["skipped_errors"][0]
            .as_str()
            .is_some_and(|s| s.contains("level clamped: requested 0, applied 1")),
        "expected level-0 clamp in skipped_errors: {mcp_sup_zero}"
    );
    assert_eq!(mcp_sup_zero["group_index"], 1);

    let status = client.close_and_wait();
    assert!(status.success());
}

#[test]
fn mcp_server_reuses_exact_worker_pid_and_survives_tool_errors() {
    ensure_default_index_db();
    let paths = workspace_paths();
    let mut server = McpServer::new(
        paths,
        McpServerConfig {
            boot_timeout: Duration::from_secs(30),
            default_request_timeout: Duration::from_secs(60),
            eager_worker: false,
        },
    )
    .expect("create McpServer");

    assert!(server.worker_pid().is_none());

    let init = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-06-18" }
            })
            .to_string(),
        )
        .expect("initialize response");
    assert!(init.error.is_none());
    assert!(server.worker_pid().is_none());

    let q = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "query", "arguments": { "text": "Fireball", "limit": 3 } }
            })
            .to_string(),
        )
        .expect("query response");
    assert!(q.error.is_none());
    assert!(
        server.worker_pid().is_none(),
        "non-PoB2 tool should not boot PoB2 worker"
    );

    let shadow_fixture = fixture_str("regress/shadow_infiltrator_endgame.toml");
    let helmet_fixture = fixture_str("items/rare_helmet_upgrade.txt");
    let lazy_death_dir = tempdir().expect("lazy death tempdir");
    let lazy_death_log = lazy_death_dir.path().join("lazy_deaths.jsonl");
    let death_noeval = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 20,
                "method": "tools/call",
                "params": {
                    "name": "death_log",
                    "arguments": {
                        "build": shadow_fixture,
                        "damage_type": "fire",
                        "kind": "hit",
                        "source": "Lazy Test",
                        "no_eval": true,
                        "log_file": lazy_death_log.display().to_string(),
                    }
                }
            })
            .to_string(),
        )
        .expect("death_log no_eval response");
    assert_eq!(death_noeval.result.as_ref().unwrap()["isError"], false);
    assert!(
        server.worker_pid().is_none(),
        "death_log with no_eval=true must preserve lazy worker boot"
    );

    let eval1 = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "eval", "arguments": { "input": shadow_fixture } }
            })
            .to_string(),
        )
        .expect("eval1 response");
    assert_eq!(eval1.result.as_ref().unwrap()["isError"], false);
    let pid = server
        .worker_pid()
        .expect("persistent PoB2 worker must be booted after first PoB2 call");

    let item = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "item_eval",
                    "arguments": { "build": shadow_fixture, "item": helmet_fixture }
                }
            })
            .to_string(),
        )
        .expect("item_eval response");
    assert_eq!(item.result.as_ref().unwrap()["isError"], false);
    assert_eq!(server.worker_pid(), Some(pid));

    let sens = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": { "name": "sensitivity", "arguments": { "spec": shadow_fixture } }
            })
            .to_string(),
        )
        .expect("sensitivity response");
    assert_eq!(sens.result.as_ref().unwrap()["isError"], false);
    assert_eq!(server.worker_pid(), Some(pid));

    let bad_xml = r#"<PathOfBuilding2><Build level="10" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1"/><Tree activeSpec="1"><Spec treeVersion="1_0" classInternalId="4" ascendancyInternalId="" nodes="44683"/></Tree><Skills activeSkillSet="1"><SkillSet id="1"><Skill enabled="true" includeInFullDPS="true"><Gem gemId="Metadata/Items/Gems/NonExistentFakeGemXYZ" level="1" quality="0" enabled="true"/></Skill></SkillSet></Skills><Items activeItemSet="1"><ItemSet id="1"/></Items><Config activeConfigSet="1"><ConfigSet id="1"/></Config></PathOfBuilding2>"#;
    let bad_eval = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": { "name": "eval", "arguments": { "input": bad_xml } }
            })
            .to_string(),
        )
        .expect("bad eval response");
    assert!(bad_eval.error.is_none());
    assert_eq!(bad_eval.result.as_ref().unwrap()["isError"], true);
    let err_msg = bad_eval.result.as_ref().unwrap()["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(
        err_msg.contains("APPLIED_STATE_MISMATCH"),
        "expected APPLIED_STATE_MISMATCH error, got: {err_msg}"
    );
    assert_eq!(server.worker_pid(), Some(pid));

    let death_live = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 21,
                "method": "tools/call",
                "params": {
                    "name": "death_log",
                    "arguments": {
                        "build": shadow_fixture,
                        "damage_type": "physical",
                        "kind": "hit",
                        "source": "Persistent PID Test",
                        "slug": "mcp-pid-reuse-death-test",
                        "log_file": lazy_death_log.display().to_string(),
                    }
                }
            })
            .to_string(),
        )
        .expect("death_log live response");
    assert_eq!(death_live.result.as_ref().unwrap()["isError"], false);
    assert_eq!(
        death_live.result.as_ref().unwrap()["structuredContent"]["entry"]["audit_source"],
        "live_pass4"
    );
    assert_eq!(server.worker_pid(), Some(pid));

    let eval2 = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": { "name": "eval", "arguments": { "input": shadow_fixture } }
            })
            .to_string(),
        )
        .expect("eval2 response");
    assert_eq!(eval2.result.as_ref().unwrap()["isError"], false);
    assert_eq!(server.worker_pid(), Some(pid));
    assert_eq!(server.worker_restart_count(), 0);

    server.shutdown_worker();
    assert!(server.worker_pid().is_none());
}

#[test]
fn mcp_check_tree_honors_workspace_milestones_toml_and_strict_ws_pool_default() {
    let real_paths = workspace_paths();
    let tmp = tempdir().expect("temp workspace");
    let root = tmp.path();

    fs::copy(
        real_paths.root.join("vendor.lock"),
        root.join("vendor.lock"),
    )
    .expect("copy vendor.lock");
    std::os::unix::fs::symlink(real_paths.root.join("vendor"), root.join("vendor"))
        .expect("symlink vendor");
    fs::create_dir_all(root.join("profiles")).expect("mkdir profiles");

    let milestones_raw = fs::read_to_string(real_paths.root.join("profiles/milestones.toml"))
        .expect("read milestones");
    let patched_milestones = milestones_raw.replace("level = 92", "level = 95");
    assert_ne!(milestones_raw, patched_milestones);
    fs::write(root.join("profiles/milestones.toml"), patched_milestones).expect("write milestones");

    let shadow_fixture = fixture_str("regress/shadow_infiltrator_endgame.toml");
    let mut custom_spec_raw = fs::read_to_string(&shadow_fixture).expect("read shadow fixture");
    custom_spec_raw = custom_spec_raw.replace("level = 92", "level = 80");
    let custom_spec_path = root.join("lv80_shadow.toml");
    fs::write(&custom_spec_path, custom_spec_raw).expect("write lv80 spec");

    let custom_paths = WorkspacePaths::discover(Some(root)).expect("discover temp workspace");
    let mut server = McpServer::new(
        custom_paths,
        McpServerConfig {
            boot_timeout: Duration::from_secs(30),
            default_request_timeout: Duration::from_secs(60),
            eager_worker: false,
        },
    )
    .expect("create McpServer");

    let def_resp = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "check_tree",
                    "arguments": { "spec": custom_spec_path.display().to_string() }
                }
            })
            .to_string(),
        )
        .expect("check_tree default");
    let def_sc = &def_resp.result.as_ref().unwrap()["structuredContent"];
    assert_eq!(def_sc["legal"], true);
    assert_eq!(def_sc["budget"]["strict_ws_pool"], false);

    let strict_resp = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "check_tree",
                    "arguments": {
                        "spec": custom_spec_path.display().to_string(),
                        "strict_ws_pool": true
                    }
                }
            })
            .to_string(),
        )
        .expect("check_tree strict");
    let strict_sc = &strict_resp.result.as_ref().unwrap()["structuredContent"];
    assert_eq!(strict_sc["legal"], false);
    assert_eq!(strict_sc["budget"]["strict_ws_pool"], true);

    let minimal_xml = r#"<PathOfBuilding2><Build level="95" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1"/><Tree activeSpec="1"><Spec treeVersion="1_0" classInternalId="4" ascendancyInternalId="" nodes="44683"/></Tree><Skills activeSkillSet="1"><SkillSet id="1"/></Skills><Items activeItemSet="1"><ItemSet id="1"/></Items><Config activeConfigSet="1"><ConfigSet id="1"/></Config></PathOfBuilding2>"#;
    let ms_resp = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "check_tree",
                    "arguments": { "spec": minimal_xml, "milestone": "endgame" }
                }
            })
            .to_string(),
        )
        .expect("check_tree milestones.toml");
    let ms_sc = &ms_resp.result.as_ref().unwrap()["structuredContent"];
    assert_eq!(
        ms_sc["budget"]["total_points_cap"], 118,
        "mcp::check_tree must honor customized profiles/milestones.toml endgame level=95 (cap=118): {ms_sc}"
    );
}

#[test]
fn mcp_what_if_cascades_removals_and_flags_requirement_breaks() {
    ensure_default_index_db();
    let mut client = StdioMcpClient::spawn();
    client.initialize("2025-06-18");

    let shadow = fixture_str("regress/shadow_infiltrator_endgame.toml");
    let report = client.call_tool_json(
        "what_if",
        json!({
            "spec": shadow,
            "patches": [
                { "label": "drop int attribute", "remove": [31950] },
                { "label": "drop leaf int attribute", "remove": [42736] }
            ],
            "explain": true
        }),
    );

    assert_eq!(report["base"]["attrs"]["int"], json!([161, 157]));

    let patch = &report["patches"][0];
    assert_eq!(patch["legal"], json!(true));
    assert_eq!(patch["cascade"], json!([1869, 14890, 21080, 27095, 48658]));
    assert_eq!(patch["points"], json!(-2));
    assert_eq!(patch["dps_pct"], json!(0.0));
    assert_eq!(patch["ehp_pct"], json!(0.0));
    assert_eq!(patch["attrs"]["int"], json!([156, 157]));
    assert_eq!(
        patch["warnings"],
        json!(["You do not meet the Intelligence requirement of Fireball"])
    );
    assert_eq!(patch["breaks"], json!(true));
    assert!(
        patch["terms"]["resource"].as_f64().unwrap_or(0.0) > 0.0,
        "expected positive terms.resource, got {patch}"
    );

    let leaf_patch = &report["patches"][1];
    assert_eq!(leaf_patch["legal"], json!(true));
    assert_eq!(leaf_patch["points"], json!(-1));
    assert_eq!(leaf_patch["dps_pct"], json!(0.0));
    assert_eq!(leaf_patch["ehp_pct"], json!(0.0));
    assert_eq!(leaf_patch["attrs"]["int"], json!([156, 157]));
    assert_eq!(
        leaf_patch["warnings"],
        json!(["You do not meet the Intelligence requirement of Fireball"])
    );
    assert_eq!(leaf_patch["breaks"], json!(true));
    assert!(
        leaf_patch["terms"]["resource"].as_f64().unwrap_or(0.0) > 0.0,
        "expected positive terms.resource, got {leaf_patch}"
    );

    let branches = report["branches"].as_array().expect("branches array");
    let target_set: BTreeSet<u64> = [42736].into_iter().collect();
    let matching = branches
        .iter()
        .find(|row| {
            row["remove"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(JsonValue::as_u64)
                        .collect::<BTreeSet<_>>()
                })
                .as_ref()
                == Some(&target_set)
        })
        .expect("branch removing {42736}");
    assert_eq!(matching["attrs"], leaf_patch["attrs"]);
    assert_eq!(matching["warnings"], leaf_patch["warnings"]);
    assert_eq!(matching["dps_pct"], leaf_patch["dps_pct"]);
    assert_eq!(matching["ehp_pct"], leaf_patch["ehp_pct"]);

    let per_pts: Vec<f64> = branches
        .iter()
        .map(|row| row["per_pt"].as_f64().expect("branch per_pt"))
        .collect();
    for pair in per_pts.windows(2) {
        assert!(
            pair[0] <= pair[1],
            "branches per_pt not non-decreasing: {} > {}",
            pair[0],
            pair[1]
        );
    }

    let compact = client.call_tool_json(
        "what_if",
        json!({
            "spec": shadow,
            "patches": [{ "remove": [31950] }]
        }),
    );
    let compact_len = serde_json::to_vec(&compact)
        .expect("serialize compact")
        .len();
    assert!(
        compact_len < 1500,
        "expected compact structuredContent < 1500 B, got {compact_len}"
    );

    let status = client.close_and_wait();
    assert!(status.success());
}

#[test]
fn mcp_what_if_weapon_set_move_leaves_loaded_build_unchanged() {
    ensure_default_index_db();
    let mut client = StdioMcpClient::spawn();
    client.initialize("2025-06-18");

    let shadow = fixture_str("regress/shadow_infiltrator_endgame.toml");
    let baseline = client.call_tool_json(
        "what_if",
        json!({
            "spec": shadow,
            "patches": [
                { "remove": [62984] },
                { "remove": [49220] }
            ]
        }),
    );
    let moved = client.call_tool_json(
        "what_if",
        json!({
            "spec": shadow,
            "patches": [
                { "add": [{ "id": 62984, "weapon_set": 2 }] },
                { "remove": [49220] }
            ]
        }),
    );
    assert_eq!(moved["patches"][1], baseline["patches"][1]);

    let after = client.call_tool_json(
        "what_if",
        json!({
            "spec": shadow,
            "patches": [{ "remove": [62984] }]
        }),
    );
    assert_eq!(after["base"], baseline["base"]);
    assert_eq!(after["patches"][0], baseline["patches"][0]);

    let status = client.close_and_wait();
    assert!(status.success());
}

#[test]
fn mcp_eval_and_audit_default_to_headline() {
    ensure_default_index_db();
    let mut client = StdioMcpClient::spawn();
    client.initialize("2025-06-18");

    let shadow = fixture_str("regress/shadow_infiltrator_endgame.toml");

    let h = client.call_tool_json("eval", json!({ "input": shadow, "weapon_set": 1 }));
    let f = client.call_tool_json(
        "eval",
        json!({ "input": shadow, "weapon_set": 1, "detail": "full" }),
    );
    assert_eq!(h["detail"], "headline");
    assert!(h.get("outputs").is_none());
    assert!(h.get("upstream").is_none());
    let h_len = serde_json::to_vec(&h)
        .expect("serialize eval headline")
        .len();
    assert!(
        h_len < 2048,
        "expected eval headline compact size < 2048 B, got {h_len}"
    );
    assert_eq!(h["headline"]["full_dps"], f["outputs"]["FullDPS"]);
    assert_eq!(h["headline"]["total_ehp"], f["outputs"]["TotalEHP"]);
    assert_eq!(h["headline"]["int"], f["outputs"]["Int"]);
    assert_eq!(h["requirements"]["int"], f["outputs"]["ReqInt"]);
    assert!(h["requirements"]["str"].is_null());
    assert_eq!(h["character"], f["character"]);

    let o = client.call_tool_json(
        "eval",
        json!({ "input": shadow, "weapon_set": 1, "outputs": ["Life", "NoSuchOutput"] }),
    );
    assert_eq!(o["outputs"]["Life"], f["outputs"]["Life"]);
    assert!(o["outputs"]["NoSuchOutput"].is_null());

    let ah = client.call_tool_json("audit", json!({ "spec": shadow }));
    let af = client.call_tool_json("audit", json!({ "spec": shadow, "detail": "full" }));
    assert_eq!(ah["passed"], af["passed"]);
    assert!(ah.get("pass3_starter_gear").is_none());
    let ah_len = serde_json::to_vec(&ah)
        .expect("serialize audit headline")
        .len();
    assert!(
        ah_len < 6144,
        "expected audit headline compact size < 6144 B, got {ah_len}"
    );
    let pass_map = [
        ("coverage", "pass1_coverage"),
        ("config", "pass2_config"),
        ("starter_gear", "pass3_starter_gear"),
        ("survivability", "pass4_survivability"),
        ("resources", "pass5_resources"),
        ("playability", "pass6_playability"),
    ];
    for (headline_key, full_key) in pass_map {
        let expected = af
            .get(full_key)
            .filter(|v| !v.is_null())
            .map(|v| v["passed"].clone())
            .unwrap_or(JsonValue::Null);
        assert_eq!(
            ah["passes"][headline_key], expected,
            "mismatch for pass '{headline_key}'"
        );
    }
    let full_findings = af["findings"].as_array().expect("full findings array");
    let expected_findings: Vec<JsonValue> = full_findings
        .iter()
        .filter(|entry| entry["severity"] != "info")
        .cloned()
        .collect();
    let expected_info_count = full_findings
        .iter()
        .filter(|entry| entry["severity"] == "info")
        .count();
    assert_eq!(ah["findings"], JsonValue::Array(expected_findings));
    assert_eq!(ah["info_findings"], expected_info_count);
    assert_eq!(ah["headline_metrics"], af["headline_metrics"]);

    let status = client.close_and_wait();
    assert!(status.success());
}

#[test]
fn mcp_ranking_tree_and_catalogue_tools_default_to_headline() {
    ensure_default_index_db();
    let mut client = StdioMcpClient::spawn();
    client.initialize("2025-06-18");

    let size = |v: &JsonValue| serde_json::to_vec(v).expect("serialize").len();
    let round = |v: f64, places: i32| {
        let factor = 10_f64.powi(places);
        let r = (v * factor).round() / factor;
        if r == 0.0 { 0.0 } else { r }
    };
    let shadow = fixture_str("regress/shadow_infiltrator_endgame.toml");

    let sup_args = json!({ "spec": shadow, "group": 1 });
    let sup_h = client.call_tool_json("supports", sup_args.clone());
    assert_eq!(sup_h["detail"], "headline");
    assert!(sup_h.get("upstream").is_none());
    let sup_size = size(&sup_h);
    assert!(
        sup_size < 4096,
        "expected supports headline compact size < 4096 B, got {sup_size}"
    );
    let mut sup_full_args = sup_args;
    sup_full_args["detail"] = json!("full");
    let sup_f = client.call_tool_json("supports", sup_full_args);
    let sup_h_rows = sup_h["rankings"].as_array().expect("headline rankings");
    let sup_f_rows = sup_f["rankings"].as_array().expect("full rankings");
    assert_eq!(sup_h_rows.len(), 10);
    assert_eq!(sup_h["more_rankings"], json!(sup_f_rows.len() - 10));
    let mut saw_unsupported = false;
    let mut saw_conditional = false;
    for (hr, fr) in sup_h_rows.iter().zip(sup_f_rows.iter().take(10)) {
        assert_eq!(hr["gem_id"], fr["gem_id"]);
        let expected_pct = fr["combined_dps"]["pct"].as_f64().map(|v| round(v, 2));
        assert_eq!(hr["dps_pct"].as_f64(), expected_pct);
        if fr["coverage_status"] == "full" {
            assert!(hr.get("coverage").is_none());
            assert!(hr.get("unsupported_lines").is_none());
        } else {
            assert_eq!(hr["coverage"], fr["coverage_status"]);
            let expected_lines = fr.get("unsupported_lines");
            assert_eq!(hr.get("unsupported_lines"), expected_lines);
            if expected_lines
                .and_then(JsonValue::as_array)
                .is_some_and(|a| !a.is_empty())
            {
                saw_unsupported = true;
            }
        }
        let f_cond = fr["conditional_padding"].as_bool().unwrap_or(false);
        let h_cond = hr
            .get("conditional")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        assert_eq!(h_cond, f_cond);
        if h_cond {
            saw_conditional = true;
        }
    }
    assert!(
        saw_unsupported,
        "expected at least one row with unsupported_lines"
    );
    assert!(
        saw_conditional,
        "expected at least one row with conditional"
    );

    let sens_args = json!({ "spec": shadow });
    let sens_h = client.call_tool_json("sensitivity", sens_args.clone());
    assert!(sens_h.get("probes").is_none());
    assert!(sens_h.get("slots").is_none());
    let sens_size = size(&sens_h);
    assert!(
        sens_size < 4096,
        "expected sensitivity headline compact size < 4096 B, got {sens_size}"
    );
    let mut sens_full_args = sens_args;
    sens_full_args["detail"] = json!("full");
    let sens_f = client.call_tool_json("sensitivity", sens_full_args);
    assert_eq!(sens_h["next_upgrades"], sens_f["next_upgrades"]);
    let exp_off: Vec<JsonValue> = sens_f["top_offence_weights"]
        .as_array()
        .expect("top_offence_weights")
        .iter()
        .take(5)
        .cloned()
        .collect();
    let exp_def: Vec<JsonValue> = sens_f["top_defence_weights"]
        .as_array()
        .expect("top_defence_weights")
        .iter()
        .take(5)
        .cloned()
        .collect();
    assert_eq!(sens_h["top_offence"], JsonValue::Array(exp_off));
    assert_eq!(sens_h["top_defence"], JsonValue::Array(exp_def));
    assert_eq!(
        sens_h["baseline"]["total_ehp"],
        json!(round(
            sens_f["baseline_total_ehp"]
                .as_f64()
                .expect("baseline_total_ehp"),
            1
        ))
    );

    let out_dir = tempdir().expect("optimize out tempdir");
    let plan_path = out_dir.path().join("plan.toml");
    let opt_args = json!({
        "spec": shadow,
        "seed": 7,
        "max_bundle_cost": 0,
        "max_candidates": 0,
        "max_main_points": 14,
        "ws_max_rounds": 0,
        "ws_max_branch_size": 0,
        "anoint_top": 0,
        "skip_anoint": true,
        "allow_unverified": true,
        "out": plan_path.display().to_string(),
    });
    let opt_h = client.call_tool_json("optimize", opt_args.clone());
    let opt_size = size(&opt_h);
    assert!(
        opt_size < 10240,
        "expected optimize headline compact size < 10240 B, got {opt_size}"
    );
    assert!(opt_h.get("spec").is_none());
    assert!(opt_h.get("greedy_fill").is_none());
    let staged_h = opt_h["staged_audits"]
        .as_array()
        .expect("headline staged_audits array");
    assert!(!staged_h.is_empty(), "expected non-empty staged_audits");
    let staged_size = size(&opt_h["staged_audits"]);
    assert!(
        staged_size < 2048,
        "expected staged_audits compact size < 2048 B, got {staged_size}"
    );
    for entry in staged_h {
        assert!(entry["milestone"].is_string(), "missing milestone: {entry}");
        let passed = entry["passed"].as_bool().expect("staged passed bool");
        assert!(entry.get("errors").is_none(), "unexpected errors: {entry}");
        assert!(
            entry.get("full_dps").is_none(),
            "unexpected full_dps: {entry}"
        );
        assert!(entry.get("level").is_none(), "unexpected level: {entry}");
        assert!(
            entry.get("attribute_only") != Some(&json!(false)),
            "expected false attribute_only omitted: {entry}"
        );
        if !passed {
            assert!(
                entry["codes"]
                    .as_array()
                    .is_some_and(|codes| !codes.is_empty()),
                "failing staged audit missing codes: {entry}"
            );
        }
    }
    let mut opt_full_args = opt_args;
    opt_full_args["detail"] = json!("full");
    let opt_f = client.call_tool_json("optimize", opt_full_args);
    let staged_f = opt_f["staged_audits"]
        .as_array()
        .expect("full staged_audits array");
    assert_eq!(staged_h.len(), staged_f.len());
    for (hs, fs) in staged_h.iter().zip(staged_f.iter()) {
        assert!(fs.get("level").is_some(), "full staged audit missing level");
        assert!(
            fs.get("full_dps").is_some(),
            "full staged audit missing full_dps"
        );
        assert_eq!(hs["milestone"], fs["milestone"]);
        assert_eq!(hs["passed"], fs["passed"]);
        let full_attr_only = fs["attribute_only"].as_bool().unwrap_or(false);
        let head_attr_only = hs
            .get("attribute_only")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        assert_eq!(head_attr_only, full_attr_only);
        let mut expected_codes: Vec<JsonValue> = Vec::new();
        if let Some(errs) = fs.get("errors").and_then(JsonValue::as_array) {
            for err in errs {
                let code = &err["code"];
                if !expected_codes.contains(code) {
                    expected_codes.push(code.clone());
                }
            }
        }
        let actual_codes = hs
            .get("codes")
            .and_then(JsonValue::as_array)
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            actual_codes, expected_codes,
            "staged audit codes mismatch for {}",
            fs["milestone"]
        );
    }
    assert_eq!(opt_h["passed"], opt_f["passed"]);
    assert_eq!(
        opt_h["points"]["used"],
        opt_f["tree_legality"]["budget"]["total_points_used"]
    );
    let f_findings = opt_f["final_audit"]["findings"]
        .as_array()
        .expect("final_audit findings");
    let exp_findings: Vec<JsonValue> = f_findings
        .iter()
        .filter(|e| e["severity"] != "info")
        .cloned()
        .collect();
    assert!(!exp_findings.is_empty(), "expected non-info findings");
    assert_eq!(opt_h["audit"]["findings"], JsonValue::Array(exp_findings));
    for (hk, fk) in [
        ("coverage", "pass1_coverage"),
        ("config", "pass2_config"),
        ("starter_gear", "pass3_starter_gear"),
        ("survivability", "pass4_survivability"),
        ("resources", "pass5_resources"),
        ("playability", "pass6_playability"),
    ] {
        let expected = opt_f["final_audit"]
            .get(fk)
            .filter(|v| !v.is_null())
            .map(|v| v["passed"].clone())
            .unwrap_or(JsonValue::Null);
        assert_eq!(opt_h["audit"]["passes"][hk], expected, "pass {hk}");
    }
    let prov_nodes = opt_f["provenance"]["nodes"]
        .as_object()
        .expect("provenance nodes");
    let expected_pick_ids: BTreeSet<u64> = prov_nodes
        .iter()
        .filter(|(_, v)| v["kind"] == "greedy" || v["kind"] == "ws_split")
        .map(|(k, _)| k.parse::<u64>().expect("node id key"))
        .collect();
    let picks = opt_h["picks"].as_array().expect("picks array");
    let actual_pick_ids: BTreeSet<u64> = picks
        .iter()
        .map(|p| {
            assert!(
                p["why"].as_str().is_some_and(|w| !w.trim().is_empty()),
                "pick missing why: {p}"
            );
            p["id"].as_u64().expect("pick id")
        })
        .collect();
    assert_eq!(actual_pick_ids, expected_pick_ids);
    let kind_sum: u64 = opt_h["node_kinds"]
        .as_object()
        .expect("node_kinds object")
        .values()
        .map(|v| v.as_u64().expect("node kind count"))
        .sum();
    assert_eq!(kind_sum as usize, prov_nodes.len());
    assert!(
        opt_h["provenance_file"]
            .as_str()
            .is_some_and(|p| p.ends_with("plan.provenance.json"))
    );

    let query_args = json!({ "text": "Fireball" });
    let query_h = client.call_tool_json("query", query_args.clone());
    let query_size = size(&query_h);
    assert!(
        query_size < 4096,
        "expected query headline compact size < 4096 B, got {query_size}"
    );
    let mut query_full_args = query_args;
    query_full_args["detail"] = json!("full");
    let query_f = client.call_tool_json("query", query_full_args);
    let q_h_hits = query_h["hits"].as_array().expect("query headline hits");
    let q_f_hits = query_f["hits"].as_array().expect("query full hits");
    let q_h_ids: Vec<&JsonValue> = q_h_hits.iter().map(|h| &h["id"]).collect();
    let q_f_ids: Vec<&JsonValue> = q_f_hits.iter().map(|h| &h["id"]).collect();
    assert_eq!(q_h_ids, q_f_ids);
    assert!(q_h_hits.iter().all(|h| h.get("metadata").is_none()));
    let (richest_idx, richest_f) = q_f_hits
        .iter()
        .enumerate()
        .max_by_key(|(_, h)| h["stats"].as_array().map_or(0, Vec::len))
        .expect("at least one query hit");
    let richest_h = &q_h_hits[richest_idx];
    let richest_stats = richest_f["stats"].as_array().expect("full stats");
    let exp_stats: Vec<JsonValue> = richest_stats.iter().take(6).cloned().collect();
    assert_eq!(richest_h["stats"], JsonValue::Array(exp_stats));
    assert_eq!(
        richest_h["more_stats"],
        json!(richest_stats.len().saturating_sub(6))
    );
    let exp_uncovered: Vec<JsonValue> = richest_f["coverage_lines"]
        .as_array()
        .expect("full coverage_lines")
        .iter()
        .filter(|cl| cl["status"] != "full")
        .take(4)
        .map(|cl| cl["line"].clone())
        .collect();
    assert_eq!(richest_h["uncovered"], JsonValue::Array(exp_uncovered));

    let syn_args = json!({ "mechanic": "bleed", "limit": 5 });
    let syn_h = client.call_tool_json("synergy", syn_args.clone());
    let syn_size = size(&syn_h);
    assert!(
        syn_size < 4096,
        "expected synergy headline compact size < 4096 B, got {syn_size}"
    );
    assert!(syn_h.get("enablers").is_none());
    assert!(syn_h.get("payoffs").is_none());
    let mut syn_full_args = syn_args;
    syn_full_args["detail"] = json!("full");
    let syn_f = client.call_tool_json("synergy", syn_full_args);
    let syn_h_pairs = syn_h["pairs"].as_array().expect("synergy headline pairs");
    let syn_f_pairs = syn_f["pairs"].as_array().expect("synergy full pairs");
    assert_eq!(syn_h_pairs.len(), syn_f_pairs.len());
    for (hp, fp) in syn_h_pairs.iter().zip(syn_f_pairs.iter()) {
        assert_eq!(hp["rank"], fp["rank"]);
        assert_eq!(hp["enabler"]["id"], fp["enabler"]["id"]);
        assert_eq!(hp["payoff"]["id"], fp["payoff"]["id"]);
        assert_eq!(hp["rationale"], fp["rationale"]);
    }
    assert_eq!(
        syn_h["filtered_unverified"],
        syn_f["filtered_unverified"]["total_filtered"]
    );

    let status = client.close_and_wait();
    assert!(status.success());
}
