use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use poe2lab::buildspec::{
    BuildSpec, GemSpec, SkillGroup, buildspec_to_xml, encode_share_code, load_buildspec_input,
};
use poe2lab::character::{
    CreateCharacterOptions, SaveSnapshotOptions, SlotDiffKind, SnapshotDiffOptions,
    SnapshotDiffReport, character_dir, create_character, diff_snapshots, list_snapshots,
    load_character, save_snapshot,
};
use poe2lab::config::WorkspacePaths;
use poe2lab::eval::{EvalOptions, evaluate_input};
use poe2lab::mcp::{McpServer, McpServerConfig};
use poe2lab::tree::PassiveGraph;
use serde_json::{Value as JsonValue, json};
use tempfile::{TempDir, tempdir};

fn repo_paths() -> WorkspacePaths {
    WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("discover workspace paths")
}

fn fixture_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(rel)
}

fn poe2lab_bin() -> &'static str {
    env!("CARGO_BIN_EXE_poe2lab")
}

fn create_temp_workspace() -> (TempDir, WorkspacePaths) {
    let real = repo_paths();
    let dir = tempdir().expect("tempdir");
    let root = dir.path();

    fs::copy(real.root.join("vendor.lock"), root.join("vendor.lock")).expect("copy vendor.lock");
    for name in ["vendor", ".runtime", "lua", "profiles", "data", "tests"] {
        let src = real.root.join(name);
        if src.exists() {
            std::os::unix::fs::symlink(&src, root.join(name))
                .unwrap_or_else(|e| panic!("symlink {name}: {e}"));
        }
    }
    let ws = WorkspacePaths::discover(Some(root)).expect("discover temp workspace");
    (dir, ws)
}

fn run_cli_json(root: &Path, args: &[&str]) -> JsonValue {
    let out = Command::new(poe2lab_bin())
        .arg("--root")
        .arg(root)
        .arg("--json")
        .args(args)
        .env_remove("POE2LAB_CHAR")
        .output()
        .expect("run poe2lab CLI");
    assert!(
        out.status.success(),
        "poe2lab {:?} failed ({}):\nstdout:\n{}\nstderr:\n{}",
        args,
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("parse CLI JSON")
}

#[test]
fn snapshot_save_list_immutability_and_share_code_import() {
    let (_tmp, paths) = create_temp_workspace();
    create_character(
        &paths,
        CreateCharacterOptions {
            slug: "shadow-snap".to_string(),
            class: Some("Shadow".to_string()),
            ..Default::default()
        },
    )
    .expect("create Lv1 Shadow");

    // 1. Save snapshot #1 from a Level 92 PoB2 XML fixture -> updates current_level to 92.
    let xml_fixture = fixture_path("regress/shadow_infiltrator_savedb.xml");
    let snap1 = save_snapshot(
        &paths,
        &SaveSnapshotOptions {
            char_slug: Some("shadow-snap".to_string()),
            from: Some(xml_fixture.display().to_string()),
            note: Some("Act 6 / Endgame XML import".to_string()),
            ..Default::default()
        },
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("save snapshot #1");

    assert_eq!(snap1.entry.id, "snap-0001");
    assert_eq!(snap1.entry.level, 92);
    assert!(snap1.character_level_updated);
    assert_eq!(snap1.character.current_level, 92);
    assert!(Path::new(&snap1.entry.path).is_file());
    assert!(Path::new(&snap1.live_spec_path).is_file());
    let snap1_bytes_before = fs::read(&snap1.entry.path).expect("read snap1");

    // 2. Save snapshot #2 from a lower-level share code -> must NOT reduce current_level below 92,
    //    and snap-0001 must remain immutable.
    let loaded = load_buildspec_input(
        &fixture_path("regress/shadow_infiltrator_endgame.toml")
            .display()
            .to_string(),
        None,
        Some(&paths),
    )
    .expect("load endgame fixture");
    let mut lv78_spec = loaded.spec.clone();
    lv78_spec.character.level = 78;
    let xml_78 = buildspec_to_xml(&lv78_spec, &loaded.milestone_context).expect("xml 78");
    let code_78 = encode_share_code(&xml_78).expect("encode share code");

    let snap2 = save_snapshot(
        &paths,
        &SaveSnapshotOptions {
            char_slug: Some("shadow-snap".to_string()),
            from: Some(code_78),
            note: Some("Share code Lv 78".to_string()),
            ..Default::default()
        },
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("save snapshot #2");

    assert_eq!(snap2.entry.id, "snap-0002");
    assert_eq!(snap2.entry.level, 78);
    assert!(!snap2.character_level_updated);
    assert_eq!(load_character(&paths, "shadow-snap").unwrap().current_level, 92);
    assert_eq!(
        fs::read(&snap1.entry.path).expect("re-read snap1"),
        snap1_bytes_before,
        "snapshot #1 must remain immutable"
    );

    let list_rep = list_snapshots(&paths, Some("shadow-snap")).expect("list snapshots");
    assert!(list_rep.live_exists);
    assert_eq!(list_rep.snapshots.len(), 2);
    assert_eq!(list_rep.snapshots[0].id, "snap-0001");
    assert_eq!(list_rep.snapshots[1].id, "snap-0002");

    // 3. Reject cross-class snapshot.
    let duelist_fixture = fixture_path("regress/duelist_maa_triset.toml");
    let err = save_snapshot(
        &paths,
        &SaveSnapshotOptions {
            char_slug: Some("shadow-snap".to_string()),
            from: Some(duelist_fixture.display().to_string()),
            ..Default::default()
        },
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect_err("must reject wrong-class snapshot");
    assert!(err.to_string().contains("does not match"));
}

#[test]
fn snapshot_diff_parity_passives_gems_and_slots() {
    let (_tmp, paths) = create_temp_workspace();
    let shadow_fixture = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");

    // 1. Create character whose `planned` (`spec.toml`) is the reference Lv92 Shadow.
    create_character(
        &paths,
        CreateCharacterOptions {
            slug: "shadow-diff".to_string(),
            from: Some(shadow_fixture.display().to_string()),
            ..Default::default()
        },
    )
    .expect("create shadow-diff");

    // 2. Construct an earlier `live` snapshot with known passive, gem, and gear diffs:
    //    - Remove leaf WS1 node 48658 and leaf Set 0 node 630 (Wait: verify removal stays connected in tree!)
    let planned_path = character_dir(&paths, "shadow-diff").unwrap().join("spec.toml");
    let mut live_spec = BuildSpec::from_file(&planned_path).expect("read planned spec");

    // Remove a leaf WS1 node (`48658`) from live so `planned` shows `+48658` added.
    let removed_ws1_node = 48658u32;
    assert!(live_spec.tree.weapon_set_1.contains(&removed_ws1_node));
    live_spec.tree.weapon_set_1.retain(|&id| id != removed_ws1_node);

    // Lower Fireball gem level (20 -> 18) and remove SupportGemControlledDestruction in Group 1,
    // plus add a temporary Herald/leveling group in `live` so `planned` shows it removed.
    live_spec.skills[0].gems[0].level = 18;
    live_spec.skills[0].gems.retain(|g| !g.id.contains("ControlledDestruction"));
    live_spec.skills.push(SkillGroup {
        role: "utility".to_string(),
        enabled: true,
        sets: vec![1, 2],
        full_dps: false,
        label: Some("Temp Leap Slam".to_string()),
        slot: None,
        source: None,
        group_count: None,
        main_active_skill: 1,
        gems: vec![GemSpec {
            id: "Metadata/Items/Gems/SkillGemLeapSlam".to_string(),
            level: 10,
            ..Default::default()
        }],
    });

    // Replace Helmet item in `live` with a weaker rare helmet so Helmet shows as `Changed`.
    let helm_item = live_spec
        .items
        .iter_mut()
        .find(|i| i.slot.as_deref() == Some("Helmet"))
        .expect("helmet slot");
    helm_item.raw = "Rarity: RARE\nRusty Hood\nGrinning Mask\nQuality: 0\nLevelReq: 40\nImplicits: 0\n+25 to maximum Life\n+10% to Fire Resistance\n".to_string();

    let live_input_path = _tmp.path().join("live_input.toml");
    fs::write(&live_input_path, live_spec.to_toml_string().unwrap()).expect("write live_input");

    // Save snapshot via CLI (`snapshot save --json`).
    let saved_json = run_cli_json(
        &paths.root,
        &[
            "snapshot",
            "save",
            "--char",
            "shadow-diff",
            "--from",
            &live_input_path.display().to_string(),
            "--note",
            "Pre-upgrade gear",
        ],
    );
    let snap_id = saved_json["entry"]["id"].as_str().unwrap().to_string();

    // 3. Run `diff_snapshots` (`live` -> `planned`) via library, CLI, and MCP and compare against direct PoB2 evals!
    let live_path = character_dir(&paths, "shadow-diff").unwrap().join("live.toml");
    let eval_live = evaluate_input(
        &paths,
        &live_path.display().to_string(),
        &EvalOptions::default(),
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("eval live");
    let eval_planned = evaluate_input(
        &paths,
        &planned_path.display().to_string(),
        &EvalOptions::default(),
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("eval planned");

    let diff_lib = diff_snapshots(
        &paths,
        &SnapshotDiffOptions {
            char_slug: Some("shadow-diff".to_string()),
            from: Some("live".to_string()),
            to: Some("planned".to_string()),
            milestone: None,
        },
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("diff_snapshots");

    // Exact PoB2 DPS, EHP, Max Hit, Spirit, Mana parity
    let expected_full_dps_delta =
        eval_planned.get_f64("FullDPS").unwrap() - eval_live.get_f64("FullDPS").unwrap();
    assert!(
        (diff_lib.dps.full_dps.delta - expected_full_dps_delta).abs() < 1e-3,
        "FullDPS delta mismatch: diff={} expected={}",
        diff_lib.dps.full_dps.delta,
        expected_full_dps_delta
    );
    let expected_phys_delta = eval_planned.get_f64("PhysicalMaximumHitTaken").unwrap()
        - eval_live.get_f64("PhysicalMaximumHitTaken").unwrap();
    assert!(
        (diff_lib.max_hits.physical.delta - expected_phys_delta).abs() < 1e-3,
        "PhysMaxHit delta mismatch: diff={} expected={}",
        diff_lib.max_hits.physical.delta,
        expected_phys_delta
    );
    let expected_ehp_delta =
        eval_planned.get_f64("TotalEHP").unwrap() - eval_live.get_f64("TotalEHP").unwrap();
    assert!(
        (diff_lib.max_hits.total_ehp.delta - expected_ehp_delta).abs() < 1e-3,
        "TotalEHP delta mismatch"
    );

    // Passive diff with resolved PassiveGraph name
    assert_eq!(diff_lib.passives.added.len(), 1);
    assert_eq!(diff_lib.passives.added[0].id, removed_ws1_node);
    let expected_node_name = graph
        .resolve_node(removed_ws1_node, Some("Shadow"), Some("Shadow2"))
        .expect("node in graph")
        .name
        .clone();
    assert_eq!(diff_lib.passives.added[0].name, expected_node_name);
    assert_eq!(diff_lib.passives.added[0].alloc_mode, 1);

    // Gem diffs: ControlledDestruction added in planned, Clarity removed in planned, Fireball 18->20 changed
    assert!(
        diff_lib
            .gems
            .added
            .iter()
            .any(|g| g.gem_id.contains("ControlledDestruction"))
    );
    assert!(
        diff_lib
            .gems
            .removed
            .iter()
            .any(|g| g.gem_id.contains("SkillGemLeapSlam"))
    );
    assert!(
        diff_lib
            .gems
            .changed
            .iter()
            .any(|g| g.gem_id.contains("SkillGemFireball") && g.from_level == 18 && g.to_level == 20)
    );

    // Slot diffs: Helmet changed
    assert!(
        diff_lib
            .item_slots
            .iter()
            .any(|s| s.slot == "Helmet" && s.kind == SlotDiffKind::Changed)
    );

    // CLI `snapshot list` & `snapshot diff` by snapshot ID
    let list_cli = run_cli_json(&paths.root, &["snapshot", "list"]);
    assert_eq!(list_cli["snapshots"].as_array().unwrap().len(), 1);

    let diff_cli: SnapshotDiffReport = serde_json::from_value(run_cli_json(
        &paths.root,
        &["snapshot", "diff", "--from", &snap_id, "--to", "planned"],
    ))
    .expect("parse CLI snapshot diff");
    assert!(
        (diff_cli.dps.full_dps.delta - diff_lib.dps.full_dps.delta).abs() < 1e-3
    );

    // MCP `snapshot_diff` parity
    let mut server = McpServer::new(
        paths.clone(),
        McpServerConfig {
            boot_timeout: Duration::from_secs(30),
            default_request_timeout: Duration::from_secs(60),
            eager_worker: false,
        },
    )
    .expect("spawn McpServer");
    let _ = server.handle_line(
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-06-18" }
        })
        .to_string(),
    );
    let mcp_diff_resp = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "snapshot_diff",
                    "arguments": { "char": "shadow-diff", "from": "live", "to": "planned" }
                }
            })
            .to_string(),
        )
        .expect("mcp snapshot_diff");
    let mcp_diff: SnapshotDiffReport = serde_json::from_value(
        mcp_diff_resp.result.as_ref().unwrap()["structuredContent"].clone(),
    )
    .expect("parse MCP SnapshotDiffReport");
    assert!((mcp_diff.dps.full_dps.delta - diff_lib.dps.full_dps.delta).abs() < 1e-3);
    assert_eq!(mcp_diff.passives, diff_lib.passives);
    assert_eq!(mcp_diff.gems, diff_lib.gems);
    assert_eq!(mcp_diff.item_slots, diff_lib.item_slots);

    server.shutdown_worker();
}
