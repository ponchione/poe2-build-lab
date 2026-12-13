use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use base64::Engine as _;
use poe2lab::buildspec::encode_share_code;
use poe2lab::character::{
    CreateCharacterOptions, UpdateCharacterOptions, character_dir, character_toml_path,
    create_character, list_characters, load_character, match_character_for_game_event,
    update_character,
};
use poe2lab::config::WorkspacePaths;
use poe2lab::copilot::{
    ClientLogEvent, ClientLogTailer, ClipboardFrame, ClipboardPayload, ItemEvalOptions,
    ItemInputSource, LootEvalRecord, LootEvalVerdict, WatchDirReport, WatchOptions,
    append_loot_eval, build_watcher_script, classify_clipboard_payload, classify_item_eval_verdict,
    decode_clipboard_frame, discover_client_txt_with, evaluate_item, infer_milestone_from_area,
    is_allowed_clipboard_process, is_poe2_item_clipboard, load_loot_evals, parse_client_log_line,
    parse_steam_library_folders_vdf, run_watch_dir, run_watch_once,
};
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

#[test]
fn clipboard_item_detection_handles_poe2_and_pob2_formats() {
    let helm = fs::read_to_string(fixture_path("items/rare_helmet_upgrade.txt")).unwrap();
    assert!(is_poe2_item_clipboard(&helm));

    let jewel = fs::read_to_string(fixture_path("items/pob_format_sapphire_jewel.txt")).unwrap();
    assert!(is_poe2_item_clipboard(&jewel));

    // UTF-8 BOM + CRLF should still be recognized.
    let bom_crlf = format!("\u{feff}{}", helm.replace('\n', "\r\n"));
    assert!(is_poe2_item_clipboard(&bom_crlf));

    // Non-items must be rejected cleanly.
    assert!(!is_poe2_item_clipboard(""));
    assert!(!is_poe2_item_clipboard("   \n  "));
    assert!(!is_poe2_item_clipboard("Item Class: Helmets"));
    assert!(!is_poe2_item_clipboard(
        "Just some random clipboard notes\nsecond line"
    ));
    assert!(!is_poe2_item_clipboard(
        "<PathOfBuilding2><Build/></PathOfBuilding2>"
    ));
    assert!(!is_poe2_item_clipboard("{\"rarity\": \"rare\"}"));
}

#[test]
fn verdict_classification_covers_upgrade_downgrade_sidegrade_and_warning() {
    let paths = repo_paths();
    let shadow_spec = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let boot = Duration::from_secs(30);
    let req = Duration::from_secs(30);

    // 1. Clean upgrade helmet -> Upgrade
    let helm_raw = fs::read_to_string(fixture_path("items/rare_helmet_upgrade.txt")).unwrap();
    let helm_rep = evaluate_item(
        &paths,
        &shadow_spec.display().to_string(),
        &helm_raw,
        ItemInputSource::Inline,
        &ItemEvalOptions::default(),
        boot,
        req,
    )
    .expect("eval upgrade helmet");
    assert_eq!(
        classify_item_eval_verdict(&helm_rep),
        LootEvalVerdict::Upgrade
    );

    // 2. Body armour with unparsed PoE 2 1.0 mod lines -> Warning
    let body_raw =
        fs::read_to_string(fixture_path("items/rare_body_spirit_and_unparsed.txt")).unwrap();
    let body_rep = evaluate_item(
        &paths,
        &shadow_spec.display().to_string(),
        &body_raw,
        ItemInputSource::Inline,
        &ItemEvalOptions::default(),
        boot,
        req,
    )
    .expect("eval unparsed body");
    assert_eq!(
        classify_item_eval_verdict(&body_rep),
        LootEvalVerdict::Warning
    );

    // 3. Synthetic downgrade helmet (same Int as equipped, much lower life and no resists) -> Downgrade
    let weak_helm = "\
Item Class: Helmets
Rarity: Rare
Cracked Cap
Grinning Mask
--------
Requires: Level 10
--------
+10 to maximum Life
+24 to Intelligence
";
    let weak_rep = evaluate_item(
        &paths,
        &shadow_spec.display().to_string(),
        weak_helm,
        ItemInputSource::Inline,
        &ItemEvalOptions::default(),
        boot,
        req,
    )
    .expect("eval downgrade helmet");
    assert_eq!(
        classify_item_eval_verdict(&weak_rep),
        LootEvalVerdict::Downgrade
    );

    // 4. Synthetic trade-off ring (+cast speed, loses life/resists) or unmodified copy -> Sidegrade
    let mut trade_rep = helm_rep.clone();
    trade_rep.weapon_sets[0].dps.full_dps.delta = 500.0;
    trade_rep.weapon_sets[0].dps.full_dps.pct = Some(5.0);
    trade_rep.weapon_sets[0].max_hits.physical.delta = -300.0;
    trade_rep.weapon_sets[0].max_hits.physical.pct = Some(-5.0);
    assert_eq!(
        classify_item_eval_verdict(&trade_rep),
        LootEvalVerdict::Sidegrade
    );

    // 5. Attribute deficit triggers Warning even if DPS increased
    let mut attr_fail_rep = helm_rep.clone();
    attr_fail_rep.weapon_sets[0]
        .attributes
        .requirements_met_before = true;
    attr_fail_rep.weapon_sets[0]
        .attributes
        .requirements_met_after = false;
    assert_eq!(
        classify_item_eval_verdict(&attr_fail_rep),
        LootEvalVerdict::Warning
    );

    // 6. Spirit deficit triggers Warning
    let mut spirit_fail_rep = helm_rep;
    spirit_fail_rep.weapon_sets[0].spirit.spirit_deficit_after = true;
    assert_eq!(
        classify_item_eval_verdict(&spirit_fail_rep),
        LootEvalVerdict::Warning
    );
}

#[test]
fn watch_from_dir_deduplicates_skips_non_items_and_logs_jsonl() {
    let (_tmp, paths) = create_temp_workspace();
    let shadow_fixture = fixture_path("regress/shadow_infiltrator_endgame.toml");

    create_character(
        &paths,
        CreateCharacterOptions {
            slug: "shadow-watch".to_string(),
            from: Some(shadow_fixture.display().to_string()),
            ..Default::default()
        },
    )
    .expect("create shadow-watch");

    let drop_dir = _tmp.path().join("drops");
    fs::create_dir_all(&drop_dir).expect("create drop dir");

    let helm = fs::read_to_string(fixture_path("items/rare_helmet_upgrade.txt")).unwrap();
    let body = fs::read_to_string(fixture_path("items/rare_body_spirit_and_unparsed.txt")).unwrap();
    let downgrade_helm = "\
Item Class: Helmets
Rarity: Rare
Battered Hood
Grinning Mask
--------
Requires: Level 10
--------
+12 to maximum Life
+24 to Intelligence
";

    fs::write(drop_dir.join("01_helmet_upgrade.txt"), &helm).unwrap();
    // Exact duplicate (with CRLF) must be deduplicated cleanly.
    fs::write(
        drop_dir.join("02_helmet_duplicate.txt"),
        helm.replace('\n', "\r\n"),
    )
    .unwrap();
    // Non-item text must be skipped without error.
    fs::write(
        drop_dir.join("03_random_notes.txt"),
        "Not an item\njust player notes",
    )
    .unwrap();
    fs::write(drop_dir.join("04_body_unparsed.txt"), &body).unwrap();
    fs::write(drop_dir.join("05_helmet_downgrade.txt"), downgrade_helm).unwrap();

    // 1. Direct library `run_watch_dir`
    let report = run_watch_dir(
        &paths,
        &drop_dir,
        &WatchOptions {
            char_slug: Some("shadow-watch".to_string()),
            ..Default::default()
        },
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("run_watch_dir");

    assert_eq!(report.slug, "shadow-watch");
    assert_eq!(report.files_scanned, 5);
    assert_eq!(report.items_evaluated, 3);
    assert_eq!(report.skipped_non_items, 1);
    assert_eq!(report.skipped_duplicates, 1);
    assert!(report.errors.is_empty(), "errors: {:?}", report.errors);

    assert_eq!(report.records[0].verdict, LootEvalVerdict::Upgrade);
    assert!(report.records[0].item_name.starts_with("Eclipse Visage"));
    assert_eq!(report.records[0].base_type, "Grinning Mask");
    assert_eq!(report.records[0].slot, "Helmet");
    assert!(report.records[0].ehp_delta_pct > 0.0);

    assert_eq!(report.records[1].verdict, LootEvalVerdict::Warning);
    assert!(!report.records[1].unparsed_lines.is_empty());

    assert_eq!(report.records[2].verdict, LootEvalVerdict::Downgrade);

    let loaded = load_loot_evals(&paths, "shadow-watch").expect("load_loot_evals");
    assert_eq!(loaded.len(), 3);
    assert_eq!(loaded[0].verdict, LootEvalVerdict::Upgrade);
    assert_eq!(loaded[1].verdict, LootEvalVerdict::Warning);
    assert_eq!(loaded[2].verdict, LootEvalVerdict::Downgrade);

    // 2. Verify `run_watch_once` with non-item vs valid item + `append_loot_eval`
    let skipped = run_watch_once(
        &paths,
        &WatchOptions::default(),
        Some("not an item\nsecond line"),
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("run_watch_once non-item");
    assert!(skipped.is_none());

    let once_rec = run_watch_once(
        &paths,
        &WatchOptions {
            slot: Some("Helmet".to_string()),
            ..Default::default()
        },
        Some(&helm),
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("run_watch_once item")
    .expect("must evaluate valid item");
    assert_eq!(once_rec.verdict, LootEvalVerdict::Upgrade);
    assert_eq!(load_loot_evals(&paths, "shadow-watch").unwrap().len(), 4);

    // 3. Direct `append_loot_eval` round-trip
    let mut manual_rec: LootEvalRecord = once_rec.clone();
    manual_rec.id = "loot-manual".to_string();
    let log_path = append_loot_eval(&paths, "shadow-watch", &manual_rec).expect("append_loot_eval");
    assert_eq!(
        log_path,
        character_dir(&paths, "shadow-watch")
            .unwrap()
            .join("loot_evals.jsonl")
    );
    assert_eq!(load_loot_evals(&paths, "shadow-watch").unwrap().len(), 5);

    // 4. CLI `poe2lab watch --char shadow-watch --from-dir <dir> --json`
    let out = Command::new(poe2lab_bin())
        .args([
            "--root",
            &paths.root.display().to_string(),
            "--json",
            "watch",
            "--char",
            "shadow-watch",
            "--from-dir",
            &drop_dir.display().to_string(),
        ])
        .env_remove("POE2LAB_CHAR")
        .output()
        .expect("run poe2lab watch --from-dir --json");
    assert!(
        out.status.success(),
        "watch CLI failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let cli_rep: WatchDirReport =
        serde_json::from_slice(&out.stdout).expect("parse WatchDirReport JSON");
    assert_eq!(cli_rep.items_evaluated, 3);
    assert_eq!(load_loot_evals(&paths, "shadow-watch").unwrap().len(), 8);
}

#[test]
fn foreground_gate_script_and_frame_decoding_cover_allowed_ignored_and_legacy_frames() {
    let gated_script = build_watcher_script(400, true);
    assert!(gated_script.ends_with('\n'));
    assert_eq!(gated_script.matches('\n').count(), 1);
    assert!(gated_script.contains("GetClipboardSequenceNumber"));
    assert!(gated_script.contains("GetForegroundWindow"));
    assert!(gated_script.contains("GetWindowThreadProcessId"));
    assert!(gated_script.contains("PathOfExileSteam"));
    assert!(gated_script.contains("Path of Building"));
    assert!(gated_script.contains("$gate = $true"));
    assert!(gated_script.contains("IGNORED_APP:"));
    assert!(gated_script.contains("Start-Sleep -Milliseconds 400"));

    let ungated_script = build_watcher_script(10, false);
    assert!(ungated_script.contains("$gate = $false"));
    assert!(ungated_script.contains("Start-Sleep -Milliseconds 50"));

    assert!(is_allowed_clipboard_process("PathOfExileSteam"));
    assert!(is_allowed_clipboard_process("pathofexile_x64steam"));
    assert!(is_allowed_clipboard_process("Path of Building"));
    assert!(is_allowed_clipboard_process("PathOfBuilding"));
    assert!(!is_allowed_clipboard_process("chrome"));
    assert!(!is_allowed_clipboard_process("Code"));
    assert!(!is_allowed_clipboard_process(""));

    assert_eq!(
        decode_clipboard_frame("IGNORED_APP:chrome\r\n").expect("decode IGNORED_APP"),
        ClipboardFrame::IgnoredApp("chrome".to_string())
    );

    let helm = fs::read_to_string(fixture_path("items/rare_helmet_upgrade.txt")).unwrap();
    let app_b64 = base64::engine::general_purpose::STANDARD.encode("PathOfExileSteam");
    let text_b64 = base64::engine::general_purpose::STANDARD.encode(helm.as_bytes());

    assert_eq!(
        decode_clipboard_frame(&format!("CLIP:{app_b64}:{text_b64}\r\n")).expect("decode app CLIP"),
        ClipboardFrame::Text {
            source_app: Some("PathOfExileSteam".to_string()),
            text: helm.clone(),
        }
    );
    assert_eq!(
        decode_clipboard_frame(&format!("CLIP::{text_b64}\n")).expect("decode empty-app CLIP"),
        ClipboardFrame::Text {
            source_app: None,
            text: helm.clone(),
        }
    );
    assert_eq!(
        decode_clipboard_frame(&format!("CLIP:{text_b64}\n")).expect("decode legacy CLIP"),
        ClipboardFrame::Text {
            source_app: None,
            text: helm,
        }
    );
}

#[test]
fn classify_clipboard_payload_filters_items_share_codes_and_noise() {
    let helm = fs::read_to_string(fixture_path("items/rare_helmet_upgrade.txt")).unwrap();
    assert_eq!(
        classify_clipboard_payload(Some("PathOfExileSteam"), &helm),
        ClipboardPayload::Poe2Item(helm.clone())
    );
    assert_eq!(
        classify_clipboard_payload(None, &format!("\u{feff}{helm}")),
        ClipboardPayload::Poe2Item(helm.clone())
    );

    let jewel = fs::read_to_string(fixture_path("items/pob_format_sapphire_jewel.txt")).unwrap();
    assert_eq!(
        classify_clipboard_payload(Some("Path of Building"), &jewel),
        ClipboardPayload::Poe2Item(jewel.clone())
    );
    assert_eq!(
        classify_clipboard_payload(None, &jewel),
        ClipboardPayload::Poe2Item(jewel.clone())
    );
    assert_eq!(
        classify_clipboard_payload(Some("PathOfExileSteam"), &jewel),
        ClipboardPayload::Ignored
    );

    let missing_separator = "Item Class: Helmets\nRarity: Rare\nEclipse Visage\nGrinning Mask\n";
    assert_eq!(
        classify_clipboard_payload(Some("PathOfExileSteam"), missing_separator),
        ClipboardPayload::Ignored
    );

    let invalid_rarity =
        "Item Class: Helmets\nRarity: Legendary\nFake Helm\n--------\n+50 to maximum Life\n";
    assert_eq!(
        classify_clipboard_payload(Some("PathOfExileSteam"), invalid_rarity),
        ClipboardPayload::Ignored
    );

    let url_item = format!("{helm}\nhttps://example.invalid/item\n");
    assert_eq!(
        classify_clipboard_payload(Some("PathOfExileSteam"), &url_item),
        ClipboardPayload::Ignored
    );

    let oversized = format!("{helm}{}", "+10 to maximum Life\n".repeat(1000));
    assert_eq!(
        classify_clipboard_payload(Some("PathOfExileSteam"), &oversized),
        ClipboardPayload::Ignored
    );

    for noise in [
        "",
        "   \r\n  ",
        "https://poe.ninja/poe2/builds/conquerors",
        "http://localhost:8080/api/characters",
        "{\"Item Class\": \"Helmets\", \"Rarity\": \"Rare\"}",
        "<PathOfBuilding2><Build className=\"Shadow\" level=\"92\"/></PathOfBuilding2>",
        "fn main() { println!(\"hello\"); }",
        "Just some casual Discord message\nwith two lines",
    ] {
        assert_eq!(
            classify_clipboard_payload(None, noise),
            ClipboardPayload::Ignored,
            "noise payload should be ignored: {noise:?}"
        );
    }

    let xml = fs::read_to_string(fixture_path("regress/shadow_infiltrator_savedb.xml")).unwrap();
    let share_code = encode_share_code(&xml).expect("encode PoB2 share code");
    match classify_clipboard_payload(Some("Path of Building"), &share_code) {
        ClipboardPayload::Pob2ShareCode { code, preview } => {
            assert_eq!(code, share_code);
            assert_eq!(preview.class, "Shadow");
            assert_eq!(preview.ascendancy.as_deref(), Some("Infiltrator"));
            assert_eq!(preview.level, 92);
            assert_eq!(preview.passive_count, 104);
        }
        other => panic!("expected Pob2ShareCode, got {other:?}"),
    }

    let spaced_code = format!("{} {}", &share_code[..20], &share_code[20..]);
    assert_eq!(
        classify_clipboard_payload(Some("Path of Building"), &spaced_code),
        ClipboardPayload::Ignored
    );

    let pob1_xml = "<?xml version=\"1.0\"?><PathOfBuilding><Build className=\"Witch\" level=\"90\"/></PathOfBuilding>";
    let pob1_code = encode_share_code(&format!("{pob1_xml}{}", " ".repeat(200))).unwrap();
    assert_eq!(
        classify_clipboard_payload(Some("Path of Building"), &pob1_code),
        ClipboardPayload::Ignored
    );
}

#[test]
fn client_log_parser_and_milestone_inference_handle_real_poe2_1_0_lines() {
    let level_up = parse_client_log_line(
        "2026/12/12 20:30:18 165630921 3ef23181 [INFO Client 18828] : plenx (Sorceress) is now level 4\r\n",
    );
    assert_eq!(
        level_up,
        Some(ClientLogEvent::LevelUp {
            timestamp: "2026/12/12 20:30:18".to_string(),
            character_name: "plenx".to_string(),
            class_name: "Sorceress".to_string(),
            level: 4,
        })
    );

    let zone_field = parse_client_log_line(
        "2026/12/12 20:25:42 165355015 2caa05ff [DEBUG Client 18828] Generating level 3 area \"G1_3\" with seed 1134190903\r\n",
    );
    assert_eq!(
        zone_field,
        Some(ClientLogEvent::ZoneEntered {
            timestamp: "2026/12/12 20:25:42".to_string(),
            area_id: "G1_3".to_string(),
            area_level: 3,
            inferred_milestone: Some("act1".to_string()),
        })
    );

    let zone_town = parse_client_log_line(
        "2026/12/12 20:26:58 165431343 2caa05ff [DEBUG Client 18828] Generating level 15 area \"G1_town\" with seed 1\r\n",
    );
    assert_eq!(
        zone_town,
        Some(ClientLogEvent::ZoneEntered {
            timestamp: "2026/12/12 20:26:58".to_string(),
            area_id: "G1_town".to_string(),
            area_level: 15,
            inferred_milestone: Some("act1".to_string()),
        })
    );

    let death = parse_client_log_line(
        "2026/12/12 20:31:00 165672000 3ef23181 [INFO Client 18828] : plenx has been slain.\r\n",
    );
    assert_eq!(
        death,
        Some(ClientLogEvent::PlayerSlain {
            timestamp: "2026/12/12 20:31:00".to_string(),
            character_name: "plenx".to_string(),
        })
    );

    let connected = parse_client_log_line(
        "2026/12/12 17:51:25 156096546 4f3e48c6 [INFO Client 18828] Connected to wdc.login.pathofexile2.com in 0ms.\r\n",
    );
    assert_eq!(
        connected,
        Some(ClientLogEvent::Connected {
            timestamp: "2026/12/12 17:51:25".to_string(),
            host: "wdc.login.pathofexile2.com".to_string(),
        })
    );

    assert_eq!(
        parse_client_log_line(
            "2026/12/12 20:31:01 165672100 3ef23181 [INFO Client 18828] : #GlobalTroll: plenx has been slain."
        ),
        None
    );
    assert_eq!(
        parse_client_log_line(
            "2026/12/12 20:31:02 165672200 3ef23181 [INFO Client 18828] : #GlobalTroll: plenx (Sorceress) is now level 99"
        ),
        None
    );

    assert_eq!(infer_milestone_from_area("G1_town", 15), Some("act1"));
    assert_eq!(infer_milestone_from_area("G2_town", 30), Some("act3"));
    assert_eq!(infer_milestone_from_area("G3_4", 38), Some("act3"));
    assert_eq!(infer_milestone_from_area("G4_1", 50), Some("act6"));
    assert_eq!(infer_milestone_from_area("G6_town", 65), Some("act6"));
    assert_eq!(
        infer_milestone_from_area("MapSwamp", 65),
        Some("early-maps")
    );
    assert_eq!(
        infer_milestone_from_area("EndgameHub", 64),
        Some("early-maps")
    );
    assert_eq!(
        infer_milestone_from_area("MapCitadel", 74),
        Some("early-maps")
    );
    assert_eq!(infer_milestone_from_area("MapCitadel", 75), Some("endgame"));
    assert_eq!(infer_milestone_from_area("HideoutLimestone", 65), None);
}

#[test]
fn client_log_tailer_and_steam_vdf_discovery_handle_append_rotation_and_recent_state() {
    let dir = tempdir().expect("tempdir");
    let log_path = dir.path().join("Client.txt");
    let initial = concat!(
        "2026/12/12 17:51:25 156096546 4f3e48c6 [INFO Client 18828] Connected to wdc.login.pathofexile2.com in 0ms.\r\n",
        "2026/12/12 19:19:15 161368312 3ef23181 [INFO Client 18828] : Ulydea (Witch) is now level 2\r\n",
        "2026/12/12 20:04:29 164082593 3ef23181 [INFO Client 18828] : plenx (Sorceress) is now level 4\r\n",
        "2026/12/12 20:05:00 164100000 3ef23181 [INFO Client 18828] : plenx has been slain.\r\n",
        "2026/12/12 20:07:16 164249828 2caa05ff [DEBUG Client 18828] Generating level 15 area \"G1_town\" with seed 1\r\n"
    );
    fs::write(&log_path, initial).expect("write initial Client.txt");

    let (mut tailer, recent) =
        ClientLogTailer::open_with_recent_state(&log_path).expect("open tailer with recent state");
    assert_eq!(recent.character_name.as_deref(), Some("plenx"));
    assert_eq!(recent.class_name.as_deref(), Some("Sorceress"));
    assert_eq!(recent.level, Some(4));
    assert_eq!(recent.area_id.as_deref(), Some("G1_town"));
    assert_eq!(recent.area_level, Some(15));
    assert_eq!(recent.inferred_milestone.as_deref(), Some("act1"));
    assert_eq!(
        recent.last_connected_host.as_deref(),
        Some("wdc.login.pathofexile2.com")
    );
    assert!(tailer.poll_events().expect("initial EOF poll").is_empty());

    let mut append = OpenOptions::new()
        .append(true)
        .open(&log_path)
        .expect("open append");
    write!(
        append,
        "2026/12/12 20:25:42 165355015 2caa05ff [DEBUG Client 18828] Generating level 3 area "
    )
    .unwrap();
    append.flush().unwrap();
    assert!(tailer.poll_events().expect("partial line poll").is_empty());

    write!(
        append,
        "\"G1_3\" with seed 1134190903\r\n2026/12/12 20:26:00 165370000 3ef23181 [INFO Client 18828] : plenx has been slain.\r\n"
    )
    .unwrap();
    append.flush().unwrap();
    let polled = tailer.poll_events().expect("poll appended events");
    assert_eq!(polled.len(), 2);
    assert!(matches!(
        &polled[0],
        ClientLogEvent::ZoneEntered { area_id, area_level: 3, .. } if area_id == "G1_3"
    ));
    assert!(matches!(
        &polled[1],
        ClientLogEvent::PlayerSlain { character_name, .. } if character_name == "plenx"
    ));

    fs::write(
        &log_path,
        "2026/12/13 14:00:00 100 3ef23181 [INFO Client 27908] : plenx (Sorceress) is now level 5\r\n",
    )
    .expect("truncate Client.txt");
    let after_truncate = tailer.poll_events().expect("poll after truncation");
    assert_eq!(after_truncate.len(), 1);
    assert!(matches!(
        &after_truncate[0],
        ClientLogEvent::LevelUp { character_name, level: 5, .. } if character_name == "plenx"
    ));

    let rotated_tmp = dir.path().join("Client.txt.new");
    fs::write(
        &rotated_tmp,
        format!(
            "{}2026/12/13 14:05:00 200 3ef23181 [INFO Client 27908] : plenx (Sorceress) is now level 6\r\n",
            "2026/12/13 14:04:00 150 2caa05ff [INFO Client 27908] ignored log padding\r\n".repeat(3)
        ),
    )
    .expect("write rotated log");
    fs::rename(&rotated_tmp, &log_path).expect("atomic replace Client.txt");
    let after_rotate = tailer.poll_events().expect("poll after rotation");
    assert_eq!(after_rotate.len(), 1);
    assert!(matches!(
        &after_rotate[0],
        ClientLogEvent::LevelUp { character_name, level: 6, .. } if character_name == "plenx"
    ));

    let vdf_sample = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"C:\\Program Files (x86)\\Steam"
	}
	"1"
	{
		"path"		"E:\\SteamLibrary"
	}
}
"#;
    assert_eq!(
        parse_steam_library_folders_vdf(vdf_sample),
        vec![
            PathBuf::from("/mnt/c/Program Files (x86)/Steam"),
            PathBuf::from("/mnt/e/SteamLibrary"),
        ]
    );

    let fake_mnt = dir.path().join("mnt");
    let fallback_client =
        fake_mnt.join("e/SteamLibrary/steamapps/common/Path of Exile 2/logs/Client.txt");
    fs::create_dir_all(fallback_client.parent().unwrap()).unwrap();
    fs::write(&fallback_client, "").unwrap();

    let vdf_lib = dir.path().join("custom-steam-lib");
    let vdf_client = vdf_lib.join("steamapps/common/Path of Exile 2/logs/Client.txt");
    fs::create_dir_all(vdf_client.parent().unwrap()).unwrap();
    fs::write(&vdf_client, "").unwrap();
    let vdf_file = dir.path().join("libraryfolders.vdf");
    fs::write(
        &vdf_file,
        format!(
            "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n",
            vdf_lib.display()
        ),
    )
    .unwrap();

    assert_eq!(
        discover_client_txt_with(Some(&log_path), None, &vdf_file, &fake_mnt),
        Some(log_path.clone())
    );
    assert_eq!(
        discover_client_txt_with(
            None,
            Some(&log_path.display().to_string()),
            &vdf_file,
            &fake_mnt
        ),
        Some(log_path)
    );
    assert_eq!(
        discover_client_txt_with(None, None, &vdf_file, &fake_mnt),
        Some(vdf_client)
    );
    let missing_vdf = dir.path().join("missing.vdf");
    assert_eq!(
        discover_client_txt_with(None, None, &missing_vdf, &fake_mnt),
        Some(fallback_client)
    );
}

#[test]
fn character_in_game_name_persistence_and_game_event_matching_safety() {
    let (_tmp, paths) = create_temp_workspace();

    let sorc = create_character(
        &paths,
        CreateCharacterOptions {
            slug: "sorc-varashta".to_string(),
            display_name: Some("Varashta Starter".to_string()),
            class: Some("Sorceress".to_string()),
            ascendancy: Some("Disciple of Varashta".to_string()),
            activate: true,
            ..Default::default()
        },
    )
    .expect("create sorc-varashta");
    assert_eq!(sorc.in_game_name, None);

    let toml_raw =
        fs::read_to_string(character_toml_path(&paths, "sorc-varashta").unwrap()).unwrap();
    assert!(!toml_raw.contains("in_game_name"));

    create_character(
        &paths,
        CreateCharacterOptions {
            slug: "witch-alt".to_string(),
            class: Some("Witch".to_string()),
            ..Default::default()
        },
    )
    .expect("create witch-alt");

    let chars = list_characters(&paths, false).expect("list characters");
    assert_eq!(
        match_character_for_game_event(&chars, "Ulydea", Some("Witch")),
        None
    );
    assert_eq!(
        match_character_for_game_event(&chars, "plenx", Some("Sorceress")).map(|c| c.slug.as_str()),
        Some("sorc-varashta")
    );
    assert_eq!(
        match_character_for_game_event(&chars, "plenx", Some("Disciple of Varashta"))
            .map(|c| c.slug.as_str()),
        Some("sorc-varashta")
    );
    assert_eq!(
        match_character_for_game_event(&chars, "other", Some("Stormweaver")),
        None
    );
    assert_eq!(match_character_for_game_event(&chars, "Ulydea", None), None);

    let updated = update_character(
        &paths,
        "sorc-varashta",
        UpdateCharacterOptions {
            in_game_name: Some(Some("plenx".to_string())),
            ..Default::default()
        },
    )
    .expect("bind in_game_name");
    assert_eq!(updated.in_game_name.as_deref(), Some("plenx"));
    assert_eq!(
        load_character(&paths, "sorc-varashta")
            .unwrap()
            .in_game_name
            .as_deref(),
        Some("plenx")
    );

    update_character(
        &paths,
        "witch-alt",
        UpdateCharacterOptions {
            in_game_name: Some(Some("Ulydea".to_string())),
            ..Default::default()
        },
    )
    .expect("bind witch-alt in_game_name");

    let bound_chars = list_characters(&paths, false).expect("list bound characters");
    assert_eq!(
        match_character_for_game_event(&bound_chars, "PLENX", None).map(|c| c.slug.as_str()),
        Some("sorc-varashta")
    );
    assert_eq!(
        match_character_for_game_event(&bound_chars, "Ulydea", Some("Witch"))
            .map(|c| c.slug.as_str()),
        Some("witch-alt")
    );
    assert_eq!(
        match_character_for_game_event(&bound_chars, "other-sorc", Some("Sorceress")),
        None
    );

    let cleared = update_character(
        &paths,
        "sorc-varashta",
        UpdateCharacterOptions {
            in_game_name: Some(None),
            ..Default::default()
        },
    )
    .expect("clear in_game_name");
    assert_eq!(cleared.in_game_name, None);
}
