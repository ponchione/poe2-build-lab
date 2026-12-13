mod common;

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use common::{poe2lab_bin, workspace_paths};
use poe2lab::config::WorkspacePaths;
use poe2lab::db::default_db_path;
use poe2lab::ingest::{IngestOptions, run_ingest};
use poe2lab::mcp::{
    ERR_INVALID_PARAMS, ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND, ERR_PARSE_ERROR, McpServer,
    McpServerConfig, TOOL_NAMES,
};
use serde_json::{Value as JsonValue, json};
use tempfile::tempdir;

fn fixture_str(rel: &str) -> String {
    common::fixture_path(rel).display().to_string()
}

fn ensure_default_index_db() {
    let paths = workspace_paths();
    let db_path = default_db_path(&paths);
    if !db_path.is_file() {
        run_ingest(
            &paths,
            &IngestOptions {
                db_path: None,
                overlay_path: None,
            },
        )
        .expect("ingest default data/poe2.db for MCP tests");
    }
}

/// Runs `poe2lab --json <args...>` and parses stdout as JSON.
/// Allows non-zero exit codes when `allow_nonzero` is true (e.g., `audit` / `check-tree` / `optimize`
/// emit full structured JSON even when the build fails a guardrail or legality check).
fn run_cli_json(args: &[&str], allow_nonzero: bool) -> JsonValue {
    let paths = workspace_paths();
    let mut cmd = Command::new(poe2lab_bin());
    cmd.arg("--root").arg(&paths.root).arg("--json").args(args);
    let output = cmd
        .output()
        .unwrap_or_else(|e| panic!("failed to run poe2lab CLI {:?}: {e}", args));
    if !allow_nonzero && !output.status.success() {
        panic!(
            "CLI {:?} failed with {}:\nstdout:\n{}\nstderr:\n{}",
            args,
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!(
            "CLI {:?} did not emit valid JSON ({e}):\nstdout:\n{}\nstderr:\n{}",
            args,
            stdout,
            String::from_utf8_lossy(&output.stderr)
        )
    })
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
        let mut child = Command::new(poe2lab_bin())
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

        // Verify structuredContent matches text content identically.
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

    // 1. Handshake (`initialize` + `notifications/initialized`)
    let init = client.initialize("2025-06-18");
    assert_eq!(init["protocolVersion"], "2025-06-18");
    assert_eq!(init["serverInfo"]["name"], "poe2lab");
    assert_eq!(init["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(init["capabilities"]["tools"]["listChanged"], false);

    // 2. Notification produced ZERO response: immediately sending `ping` receives `ping`'s response.
    let ping = client.request("ping", json!({}));
    assert!(ping.get("error").is_none());
    assert_eq!(ping["result"], json!({}));

    // 3. `tools/list` exposes all 19 tools (13 M6.2 + death_log + radar + 4 M8 character/snapshot) with strict JSON Schemas.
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
    assert_eq!(listed_names.len(), 19);
    assert_eq!(
        listed_names.iter().copied().collect::<BTreeSet<_>>().len(),
        19,
        "all 19 tool names must be unique"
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

    // F12 schema parity assertions:
    // - `node.id_or_name` schema allows ["string", "integer"]
    let node_tool = tools
        .iter()
        .find(|t| t["name"] == "node")
        .expect("node tool");
    assert_eq!(
        node_tool["inputSchema"]["properties"]["id_or_name"]["type"],
        json!(["string", "integer"])
    );
    // - `strict_ws_pool` defaults to `false` across check_tree, audit, export, solve_tree, optimize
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
    // - `0` minimum parity where CLI accepts `0`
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

    // 4. Protocol error handling: malformed JSON, invalid request, unknown method, unknown tool, invalid args.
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

    // F12 M17: `exploration_noise` out of [0.0, 0.25] fails with ERR_INVALID_PARAMS before worker boot.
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

    // `supports` still enforces >= 1 where CLI uses clap range(1..).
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

    // `death_log` & `radar` parameter validation errors return ERR_INVALID_PARAMS.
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

    // 5. Runtime tool execution error returns CallToolResult { isError: true } and keeps server alive.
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

    // 6. Server still healthy after all errors and exits cleanly on stdin EOF.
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

    // 1. `query` == `poe2lab query Fireball --kind gem --limit 5 --json`
    let mcp_query = client.call_tool_json(
        "query",
        json!({ "text": "Fireball", "kind": "gem", "limit": 5 }),
    );
    let cli_query = run_cli_json(
        &["query", "Fireball", "--kind", "gem", "--limit", "5"],
        false,
    );
    assert_eq!(mcp_query, cli_query, "MCP `query` must match CLI `--json`");

    // 2. `node` (string ID AND integer ID) == `poe2lab node 50042 --class Duelist --json`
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

    // 3. `check_tree` == `poe2lab check-tree <shadow_fixture> --json` (both default strict_ws_pool = false)
    let mcp_tree = client.call_tool_json("check_tree", json!({ "spec": shadow_fixture }));
    let cli_tree = run_cli_json(&["check-tree", &shadow_fixture], false);
    assert_eq!(
        mcp_tree, cli_tree,
        "MCP `check_tree` must match CLI `--json`"
    );
    assert_eq!(mcp_tree["legal"], true);
    assert_eq!(mcp_tree["budget"]["strict_ws_pool"], false);

    // 4. `synergy` == `poe2lab synergy --mechanic bleed --limit 5 --json`
    let mcp_syn = client.call_tool_json("synergy", json!({ "mechanic": "bleed", "limit": 5 }));
    let cli_syn = run_cli_json(&["synergy", "--mechanic", "bleed", "--limit", "5"], false);
    assert_eq!(mcp_syn, cli_syn, "MCP `synergy` must match CLI `--json`");

    // 4b. `radar` (offline AND deterministic snapshot bundle) == `poe2lab radar ... --json`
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

    // 4c. `death_log` (no_eval=true) == `poe2lab death-log --no-eval --json`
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

    // 5. `export` == `poe2lab export <shadow_fixture> --out <dir> --milestone endgame --json`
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
    // Also verify the emitted .build file content on disk is byte-for-byte identical.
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

    // 6. `doctor` == `poe2lab doctor --json` (normalizing ephemeral boot_ms & rss_mb)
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

    // 1. `eval` #1 (boots the single persistent PoB2 worker once)
    let mut mcp_eval_1 =
        client.call_tool_json("eval", json!({ "input": shadow_fixture, "weapon_set": 1 }));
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

    // 2. `eval` #2 on a second build (reuses persistent worker -> state_id advances with zero boot latency)
    let t_warm = Instant::now();
    let mcp_eval_2 =
        client.call_tool_json("eval", json!({ "input": duelist_fixture, "weapon_set": 1 }));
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

    // 3. `item_eval` (file path matches CLI `--item` identically; `item_text` matches deltas)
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

    // 4. `sensitivity` == `poe2lab sensitivity <shadow_fixture> --sort offence --json`
    let mut mcp_sens = client.call_tool_json(
        "sensitivity",
        json!({ "spec": shadow_fixture, "sort": "offence" }),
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

    // 5. `supports` == `poe2lab supports <shadow_fixture> --group 1 --support ... --json`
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

    let mcp_audit = client.call_tool_json("audit", json!({ "spec": shadow_fixture }));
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
        json!({ "spec": shadow_fixture, "strict_ws_pool": true }),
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

    // 6b. `death_log` live Pass 4 (reusing the persistent PobSupervisor and matching CLI `--json`)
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

    // 7. `solve_tree` == `poe2lab solve-tree <shadow_fixture> --backbone-only --allow-unverified --json`
    let mut mcp_solve = client.call_tool_json(
        "solve_tree",
        json!({
            "spec": shadow_fixture,
            "backbone_only": true,
            "allow_unverified": true,
            "seed": 7,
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
    assert_eq!(
        mcp_solve, cli_solve,
        "MCP `solve_tree` must match CLI `--json`"
    );

    // 7b. `solve_tree` + `supports` + `optimize` accept `0` where CLI accepts `0`
    let mcp_solve_zero = client.call_tool_json(
        "solve_tree",
        json!({
            "spec": shadow_fixture,
            "max_bundle_cost": 0,
            "max_candidates": 0,
            "max_main_points": 14,
            "allow_unverified": true,
            "seed": 7,
        }),
    );
    assert_eq!(mcp_solve_zero["solved"], true);
    assert_eq!(mcp_solve_zero["tree_legality"]["legal"], true);

    // 8. `optimize` == `poe2lab optimize ... --json` (including 0 parameters parity)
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
    assert_eq!(mcp_opt, cli_opt, "MCP `optimize` must match CLI `--json`");

    // 9. Final `eval` confirms the SAME persistent worker handled every single PoB2 call above
    //    (state_id advanced monotonically across all PoB2-backed tools and outputs match eval #1).
    let mut mcp_eval_final =
        client.call_tool_json("eval", json!({ "input": shadow_fixture, "weapon_set": 1 }));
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

    // Lazy boot: worker has NOT been spawned yet.
    assert!(server.worker_pid().is_none());

    // Handshake + non-PoB2 tool calls do not boot the worker.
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

    // First PoB2 call boots ONE persistent worker.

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

    // Subsequent PoB2 calls reuse the EXACT same worker PID with zero restarts.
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

    // A failing PoB2 call (unknown gem -> APPLIED_STATE_MISMATCH) returns isError=true without
    // killing or wedging the persistent worker.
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

    // Next valid `death_log` (live Pass 4) and `eval` succeed on the SAME persistent worker PID.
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

    // Customize endgame milestone level in `profiles/milestones.toml` to 95 (instead of hardcoded 92).
    let milestones_raw = fs::read_to_string(real_paths.root.join("profiles/milestones.toml"))
        .expect("read milestones");
    let patched_milestones = milestones_raw.replace("level = 92", "level = 95");
    assert_ne!(milestones_raw, patched_milestones);
    fs::write(root.join("profiles/milestones.toml"), patched_milestones).expect("write milestones");

    let shadow_fixture = fixture_str("regress/shadow_infiltrator_endgame.toml");
    let mut custom_spec_raw = fs::read_to_string(&shadow_fixture).expect("read shadow fixture");
    // Give the character 88 Set-0 points (still <= 91 at Lv92, wait: test Lv80 + 86 Set-0 pts for strict_ws_pool,
    // AND test XML input under customized endgame=95!).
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

    // 1. Default strict_ws_pool=false allows m=86 at level 80 (total 90 <= 79+24 = 103).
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

    // 2. Opt-in strict_ws_pool=true rejects m=86 at level 80 (> 79).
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

    // 3. Passing milestone="endgame" on an XML input honors the temp workspace's customized
    //    `profiles/milestones.toml` (`level = 95` -> total_points_cap = 94 + 24 = 118, NOT hardcoded 115!).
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
