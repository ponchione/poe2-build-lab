mod common;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use base64::Engine as _;
use poe2lab::buildspec::encode_share_code;
use poe2lab::character::{
    CreateCharacterOptions, UpdateCharacterOptions, character_dir, character_toml_path,
    create_character, list_characters, load_character, match_character_for_game_event,
    update_character,
};
use poe2lab::copilot::{
    ClientLogEvent, ClientLogSession, ClientLogTailer, ClipboardFrame, ClipboardPayload,
    ItemEvalOptions, ItemInputSource, LootEvalRecord, LootEvalVerdict, WatchDirReport,
    WatchOptions, append_loot_eval, build_watcher_script, classify_clipboard_payload,
    classify_item_eval_verdict, decode_clipboard_frame, discover_client_txt_with,
    evaluate_item_with_supervisor, infer_milestone_from_area, is_allowed_clipboard_process,
    load_loot_evals, parse_client_log_line, parse_steam_library_folders_vdf, run_watch_dir,
    run_watch_once,
};
use tempfile::tempdir;

#[test]
fn verdict_classification_covers_upgrade_downgrade_sidegrade_and_warning() {
    let paths = common::workspace_paths();
    let shadow_spec = common::fixture_path("regress/shadow_infiltrator_endgame.toml");
    let helm_raw =
        fs::read_to_string(common::fixture_path("items/rare_helmet_upgrade.txt")).unwrap();
    let body_raw = fs::read_to_string(common::fixture_path(
        "items/rare_body_spirit_and_unparsed.txt",
    ))
    .unwrap();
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

    let (helm_rep, body_rep, weak_rep) = {
        let mut sup = common::shared_supervisor()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let helm_rep = evaluate_item_with_supervisor(
            &paths,
            &mut sup,
            &shadow_spec.display().to_string(),
            &helm_raw,
            ItemInputSource::Inline,
            &ItemEvalOptions::default(),
        )
        .expect("eval upgrade helmet");
        let body_rep = evaluate_item_with_supervisor(
            &paths,
            &mut sup,
            &shadow_spec.display().to_string(),
            &body_raw,
            ItemInputSource::Inline,
            &ItemEvalOptions::default(),
        )
        .expect("eval unparsed body");
        let weak_rep = evaluate_item_with_supervisor(
            &paths,
            &mut sup,
            &shadow_spec.display().to_string(),
            weak_helm,
            ItemInputSource::Inline,
            &ItemEvalOptions::default(),
        )
        .expect("eval downgrade helmet");
        (helm_rep, body_rep, weak_rep)
    };

    assert_eq!(
        classify_item_eval_verdict(&helm_rep),
        LootEvalVerdict::Upgrade
    );
    assert_eq!(
        classify_item_eval_verdict(&body_rep),
        LootEvalVerdict::Warning
    );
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
    let (_tmp, paths) = common::create_temp_workspace();
    let shadow_fixture = common::fixture_path("regress/shadow_infiltrator_endgame.toml");

    create_character(
        &paths,
        CreateCharacterOptions {
            slug: "shadow-watch".to_string(),
            current_level: Some(92),
            current_milestone: Some("endgame".to_string()),
            from: Some(shadow_fixture.display().to_string()),
            ..Default::default()
        },
    )
    .expect("create shadow-watch");
    fs::copy(
        &shadow_fixture,
        character_dir(&paths, "shadow-watch")
            .unwrap()
            .join("live.toml"),
    )
    .expect("wear the endgame gear on the live sheet");

    let drop_dir = _tmp.path().join("drops");
    fs::create_dir_all(&drop_dir).expect("create drop dir");

    let helm = fs::read_to_string(common::fixture_path("items/rare_helmet_upgrade.txt")).unwrap();
    let body = fs::read_to_string(common::fixture_path(
        "items/rare_body_spirit_and_unparsed.txt",
    ))
    .unwrap();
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
    let out = common::poe2lab_cmd()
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
    assert!(is_allowed_clipboard_process("Path of Building-PoE2"));
    assert!(!is_allowed_clipboard_process("chrome"));
    assert!(!is_allowed_clipboard_process("Code"));
    assert!(!is_allowed_clipboard_process(""));

    assert_eq!(
        decode_clipboard_frame("IGNORED_APP:chrome\r\n").expect("decode IGNORED_APP"),
        ClipboardFrame::IgnoredApp("chrome".to_string())
    );

    let helm = fs::read_to_string(common::fixture_path("items/rare_helmet_upgrade.txt")).unwrap();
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
    let helm = fs::read_to_string(common::fixture_path("items/rare_helmet_upgrade.txt")).unwrap();
    assert_eq!(
        classify_clipboard_payload(Some("PathOfExileSteam"), &helm),
        ClipboardPayload::Poe2Item(helm.clone())
    );
    assert_eq!(
        classify_clipboard_payload(None, &format!("\u{feff}{helm}")),
        ClipboardPayload::Poe2Item(helm.clone())
    );

    let jewel =
        fs::read_to_string(common::fixture_path("items/pob_format_sapphire_jewel.txt")).unwrap();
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

    let xml = fs::read_to_string(common::fixture_path(
        "regress/shadow_infiltrator_savedb.xml",
    ))
    .unwrap();
    let share_code = encode_share_code(&xml).expect("encode PoB2 share code");
    match classify_clipboard_payload(Some("Path of Building"), &share_code) {
        ClipboardPayload::Pob2ShareCode { code, preview } => {
            assert_eq!(code, share_code);
            assert_eq!(preview.class, "Shadow");
            assert_eq!(preview.ascendancy.as_deref(), Some("Infiltrator"));
            assert_eq!(preview.level, 92);
            assert_eq!(preview.passive_count, 113);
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

    let scene = parse_client_log_line(
        "2026/12/12 20:25:42 165355109 775ae813 [INFO Client 18828] [SCENE] Set Source [Mud Burrow]\r\n",
    );
    assert_eq!(
        scene,
        Some(ClientLogEvent::SceneChanged {
            timestamp: "2026/12/12 20:25:42".to_string(),
            area_name: "Mud Burrow".to_string(),
        })
    );
    assert_eq!(
        parse_client_log_line(
            "2026/12/12 20:25:42 165355109 775ae813 [INFO Client 18828] [SCENE] Set Source [(null)]\r\n"
        ),
        None
    );
    assert_eq!(
        parse_client_log_line(
            "2026/12/12 20:11:32 164505640 775ae813 [INFO Client 18828] [SCENE] Set Source [Act 1]\r\n"
        ),
        None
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
    assert_eq!(infer_milestone_from_area("G2_town", 30), Some("act2"));
    assert_eq!(infer_milestone_from_area("G3_4", 38), Some("act3"));
    assert_eq!(infer_milestone_from_area("G4_1", 50), Some("act4"));
    assert_eq!(infer_milestone_from_area("G5_1", 56), Some("act5"));
    assert_eq!(infer_milestone_from_area("G6_town", 64), Some("act6"));
    assert_eq!(infer_milestone_from_area("UnknownZone", 28), Some("act2"));
    assert_eq!(infer_milestone_from_area("UnknownZone", 50), Some("act4"));
    assert_eq!(infer_milestone_from_area("UnknownZone", 58), Some("act5"));
    assert_eq!(
        infer_milestone_from_area("MapSwamp", 65),
        Some("early-maps")
    );
    assert_eq!(
        infer_milestone_from_area("Conquerors_NobleCemetery", 8),
        Some("act1")
    );
    assert_eq!(
        infer_milestone_from_area("MapCitadel", 74),
        Some("early-maps")
    );
    assert_eq!(infer_milestone_from_area("MapCitadel", 75), Some("endgame"));
    assert_eq!(infer_milestone_from_area("HideoutLimestone", 65), None);
}

#[test]
fn client_log_session_attributes_unnamed_events_only_to_the_claimed_character() {
    let line = |body: &str| {
        parse_client_log_line(&format!(
            "2026/12/19 17:33:40 117982187 f4ab5b1d [INFO Client 20628] {body}"
        ))
        .unwrap_or_else(|| panic!("unparsed: {body}"))
    };
    let login = line("Connected to wdc.login.pathofexile2.com in 0ms.");
    let zone = line("Generating level 8 area \"Conquerors_NobleCemetery\" with seed 1");
    let attribute = line("Successfully allocated passive skill id: dexterity25, name: Attribute");
    let mut session = ClientLogSession::default();

    assert_eq!(session.observe(&login), None);
    assert_eq!(session.observe(&zone), None);
    assert_eq!(session.observe(&attribute), None);
    assert_eq!(
        session.claim("Ptoelma"),
        vec![zone.clone(), attribute.clone()],
        "events before the first own level-up are held, in order, for that character"
    );
    assert_eq!(session.observe(&zone), Some("Ptoelma".to_string()));
    assert!(session.claim("Ptoelma").is_empty());

    session.observe(&line(": Bob has joined the area."));
    assert!(session.is_other_player("bob"));
    assert!(session.is_other_player("Ulydea"));
    assert!(!session.is_other_player("ptoelma"));

    assert_eq!(session.observe(&login), None);
    assert!(
        !session.is_other_player("Ulydea"),
        "character select ends the session, so the next character can be the user's"
    );
    assert_eq!(session.observe(&attribute), None);
    assert_eq!(session.claim("Ulydea"), vec![attribute.clone()]);
    assert_eq!(session.observe(&ClientLogEvent::LogFileOpened), None);
    assert!(!session.is_other_player("bob"));
    assert_eq!(session.observe(&zone), None);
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
        "2026/12/12 20:07:16 164249828 2caa05ff [DEBUG Client 18828] Generating level 15 area \"G1_town\" with seed 1\r\n",
        "2026/12/12 20:07:16 164249859 775ae813 [INFO Client 18828] [SCENE] Set Source [Clearfell Encampment]\r\n"
    );
    fs::write(&log_path, initial).expect("write initial Client.txt");

    let (mut tailer, recent) =
        ClientLogTailer::open_with_recent_state(&log_path).expect("open tailer with recent state");
    assert_eq!(recent.character_name.as_deref(), Some("plenx"));
    assert_eq!(recent.class_name.as_deref(), Some("Sorceress"));
    assert_eq!(recent.level, Some(4));
    assert_eq!(recent.area_id.as_deref(), Some("G1_town"));
    assert_eq!(recent.area_name.as_deref(), Some("Clearfell Encampment"));
    assert_eq!(recent.area_level, Some(15));
    assert_eq!(recent.known_characters.len(), 2);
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
    let (_tmp, paths) = common::create_temp_workspace();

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

#[test]
fn world_areas_quest_tracker_and_f8_death_screenshot_capture() {
    use poe2lab::copilot::{
        DeathScreenshotWatcher, QuestRewardCatalog, WorldAreaCatalog, ZoneCategory,
        death_screenshots_dir, resolve_safe_death_screenshot_path, validate_death_id_filename,
        validate_png_bytes,
    };
    use std::collections::BTreeMap;

    let db = common::open_db();
    let areas = WorldAreaCatalog::load_from_db(&db).expect("load WorldAreaCatalog");
    assert!(
        areas.len() >= 540,
        "expected >= 540 1.0 world areas, got {}",
        areas.len()
    );

    let freythorn = areas.resolve("G1_12", 11);
    assert_eq!(freythorn.area_name.as_deref(), Some("Freythorn"));
    assert_eq!(freythorn.act, Some(1));
    assert_eq!(freythorn.category, ZoneCategory::Campaign);
    assert_eq!(freythorn.inferred_milestone.as_deref(), Some("act1"));

    let act5_end = areas.resolve("G5_16", 59);
    assert_eq!(act5_end.area_name.as_deref(), Some("Square of the Saviour"));
    assert_eq!(act5_end.act, Some(5));
    assert_eq!(act5_end.inferred_milestone.as_deref(), Some("act5"));

    let sekhemas = areas.resolve("Sanctum_1", 22);
    assert_eq!(sekhemas.category, ZoneCategory::TrialSekhemas);
    assert_eq!(sekhemas.zone_tag, "trial_sekhemas");

    let pinnacle = areas.resolve("MapUberBoss_IronCitadel", 82);
    assert_eq!(pinnacle.category, ZoneCategory::Pinnacle);
    assert_eq!(pinnacle.inferred_milestone.as_deref(), Some("endgame"));

    let conq = areas.resolve("Conquerors_Caravan", 78);
    assert_eq!(conq.category, ZoneCategory::Conqueror);

    let hideout = areas.resolve("HideoutArcaneIsle", 60);
    assert_eq!(hideout.category, ZoneCategory::Hideout);
    assert_eq!(hideout.inferred_milestone, None);

    assert_eq!(
        parse_client_log_line("2026/12/19 10:00:00 ***** LOG FILE OPENING *****"),
        Some(ClientLogEvent::LogFileOpened)
    );
    assert_eq!(
        parse_client_log_line(
            "2026/12/19 10:01:02 12345 [INFO Client 4444] [LOADING SCREEN] (Freythorn) Duration = 1.84 seconds"
        ),
        Some(ClientLogEvent::LoadingScreen {
            timestamp: "2026/12/19 10:01:02".to_string(),
            area_name: "Freythorn".to_string(),
            duration_ms: 1840,
        })
    );
    assert_eq!(
        parse_client_log_line(
            "2026/12/19 10:01:05 12346 [INFO Client 4444] : #GlobalTroll: Hero has been slain."
        ),
        None
    );

    let quests = QuestRewardCatalog::load_from_db(&db, &areas).expect("load QuestRewardCatalog");
    let empty_b = BTreeMap::new();
    let empty_s = BTreeMap::new();
    let frey_unclaimed = quests.unclaimed_for_area("G1_12", &empty_b, &empty_s);
    assert_eq!(frey_unclaimed.len(), 1);
    assert_eq!(
        frey_unclaimed[0].entry.id,
        "QuestFlagRewardPassiveSpiritDraught1Used"
    );
    assert!(
        quests
            .match_dialogue_hint("G1_12", "The King in the Mists", &empty_b, &empty_s)
            .is_some()
    );

    let mut claimed_flags = BTreeMap::new();
    claimed_flags.insert("QuestFlagRewardPassiveSpiritDraught1Used".to_string(), true);
    assert!(
        quests
            .unclaimed_for_area("G1_12", &claimed_flags, &empty_s)
            .is_empty()
    );

    let g5_hints = quests.unclaimed_for_area("G5_16", &empty_b, &empty_s);
    assert_eq!(g5_hints.len(), 1);
    assert!(g5_hints[0].entry.is_overlay_hint);

    assert!(validate_death_id_filename("../escape").is_err());
    assert!(validate_death_id_filename("a/b").is_err());
    assert!(validate_png_bytes(b"not a png").is_err());
    assert!(validate_png_bytes(b"\x89PNG\r\n\x1a\ntruncated").is_err());

    let mut minimal_png = Vec::new();
    minimal_png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    minimal_png.extend_from_slice(&[
        0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0, 0x90, 0x77,
        0x53, 0xDE,
    ]);
    minimal_png.extend_from_slice(&[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82]);
    assert!(validate_png_bytes(&minimal_png).is_ok());

    let (_tmp, paths) = common::create_temp_workspace();
    create_character(
        &paths,
        CreateCharacterOptions {
            slug: "shot-char".to_string(),
            display_name: Some("Shot Char".to_string()),
            class: Some("Witch".to_string()),
            ascendancy: None,
            league: Some("Standard".to_string()),
            current_level: Some(20),
            current_milestone: Some("act2".to_string()),
            guardrail_profile: Some("balanced".to_string()),
            activate: true,
            ..Default::default()
        },
    )
    .expect("create shot-char");

    let shots_dir = paths.root.join("fake_poe2_screenshots");
    fs::create_dir_all(&shots_dir).expect("mkdir shots_dir");
    fs::write(shots_dir.join("screenshot-0001.png"), &minimal_png).expect("pre-existing shot");

    let mut watcher = DeathScreenshotWatcher::new();
    watcher.arm(
        "shot-char".to_string(),
        "death-2026-01".to_string(),
        shots_dir.clone(),
        Duration::from_secs(60),
    );
    assert!(
        watcher
            .poll_capture(&paths)
            .expect("poll pre-existing")
            .is_none(),
        "pre-existing screenshots must not be attached"
    );

    fs::write(shots_dir.join("screenshot-0002.png"), b"not-valid-png").expect("invalid png");
    assert!(
        watcher
            .poll_capture(&paths)
            .expect("poll invalid")
            .is_none()
    );

    fs::write(shots_dir.join("screenshot-0003.png"), &minimal_png).expect("new f8 screenshot");
    let captured = watcher
        .poll_capture(&paths)
        .expect("poll capture")
        .expect("expected captured F8 screenshot");
    assert_eq!(captured.slug, "shot-char");
    assert_eq!(captured.death_id, "death-2026-01");
    assert_eq!(captured.screenshot_file, "death-2026-01.png");
    assert_eq!(captured.bytes, minimal_png.len());

    let safe_path = resolve_safe_death_screenshot_path(&paths, "shot-char", "death-2026-01")
        .expect("safe path");
    assert!(safe_path.starts_with(death_screenshots_dir(&paths, "shot-char").unwrap()));
    assert_eq!(fs::read(&safe_path).expect("read copied png"), minimal_png);
}

#[test]
fn smart_clipboard_classifier_distinguishes_waystones_tablets_gems_uncut_socketables_and_rejects_non_gear()
 {
    let waystone_ctrl_c = "\
Item Class: Waystones
Rarity: Rare
Doom Spire
Waystone (Tier 15)
--------
Waystone Tier: 15
Waystone Drop Chance: +120% (augmented)
--------
Item Level: 80
--------
-11% maximum Player Resistances
Monsters deal 38% of Damage as Extra Cold
";
    assert_eq!(
        classify_clipboard_payload(Some("PathOfExileSteam"), waystone_ctrl_c),
        ClipboardPayload::Waystone(waystone_ctrl_c.to_string())
    );

    let waystone_ctrl_alt_c = "\
Item Class: Waystones
Rarity: Magic
Exposed Waystone (Tier 14) of Exposure
--------
Waystone Tier: 14
--------
{ Prefix Modifier \"Exposed\" (Tier: 1) }
-11(-12--9)% maximum Player Resistances
";
    assert_eq!(
        classify_clipboard_payload(Some("PathOfExileSteam"), waystone_ctrl_alt_c),
        ClipboardPayload::Waystone(waystone_ctrl_alt_c.to_string())
    );

    let tablet_singular = "\
Item Class: Tablet
Rarity: Magic
Breach Precursor Tablet of the Hoard
--------
Item Level: 79
--------
6 Maps in Range contain a Breach (implicit)
--------
14% increased Quantity of Items found in your Maps
";
    assert_eq!(
        classify_clipboard_payload(Some("PathOfExileSteam"), tablet_singular),
        ClipboardPayload::PrecursorTablet(tablet_singular.to_string())
    );

    let tablet_plural = tablet_singular.replace("Item Class: Tablet", "Item Class: Tablets");
    assert_eq!(
        classify_clipboard_payload(Some("PathOfExileSteam"), &tablet_plural),
        ClipboardPayload::PrecursorTablet(tablet_plural.clone())
    );

    let cut_gem = "\
Item Class: Skill Gems
Rarity: Gem
Fireball
--------
Spell, Projectile, Fire, AoE
Level: 19
Quality: +20% (augmented)
Sockets: 4
--------
Item Level: 80
";
    assert_eq!(
        classify_clipboard_payload(Some("PathOfExileSteam"), cut_gem),
        ClipboardPayload::Gem(cut_gem.to_string())
    );

    let g_panel_gem = "\
Rarity: Gem
Fireball
--------
Spell, Projectile, Fire
Level: 18
Quality: +10% (augmented)
";
    assert_eq!(
        classify_clipboard_payload(Some("PathOfExileSteam"), g_panel_gem),
        ClipboardPayload::Gem(g_panel_gem.to_string())
    );

    let uncut_skill = "\
Item Class: Uncut Skill Gems
Rarity: Currency
Uncut Skill Gem
--------
Level: 14
--------
Right click to engrave a Skill Gem.
";
    assert_eq!(
        classify_clipboard_payload(Some("PathOfExileSteam"), uncut_skill),
        ClipboardPayload::UncutGem(uncut_skill.to_string())
    );

    let uncut_currency_fallback = "\
Item Class: Stackable Currency
Rarity: Currency
Uncut Support Gem
--------
Level: 2
--------
Right click to engrave a Support Gem.
";
    assert_eq!(
        classify_clipboard_payload(Some("PathOfExileSteam"), uncut_currency_fallback),
        ClipboardPayload::UncutGem(uncut_currency_fallback.to_string())
    );

    let desert_rune = "\
Item Class: Socketable
Rarity: Currency
Desert Rune
--------
Stack Size: 1/20
--------
Requires: Level 15
--------
Martial Weapons: Adds 7 to 11 Fire Damage
Armour: +14% to Fire Resistance
";
    assert_eq!(
        classify_clipboard_payload(Some("PathOfExileSteam"), desert_rune),
        ClipboardPayload::Socketable(desert_rune.to_string())
    );

    let normal_rune = desert_rune.replace("Rarity: Currency", "Rarity: Normal");
    assert_eq!(
        classify_clipboard_payload(Some("PathOfExileSteam"), &normal_rune),
        ClipboardPayload::Socketable(normal_rune.clone())
    );

    for non_gear in [
        "Item Class: Stackable Currency\nRarity: Currency\nExalted Orb\n--------\nStack Size: 5/20\n",
        "Item Class: Quest Items\nRarity: Normal\nKabala's Relic\n--------\nReturn to town.\n",
        "Item Class: Relics\nRarity: Magic\nUrn Relic\n--------\n10% increased Honour Resistance\n",
        "Item Class: Omen\nRarity: Currency\nOmen of Amelioration\n--------\nActive while in inventory.\n",
    ] {
        assert_eq!(
            classify_clipboard_payload(Some("PathOfExileSteam"), non_gear),
            ClipboardPayload::Ignored,
            "non-equippable item must be ignored: {non_gear}"
        );
    }
}

#[test]
fn waystone_danger_checker_and_tablet_parser_evaluate_character_defenses_and_ctrl_alt_c() {
    use poe2lab::config::WorkspacePaths;
    use poe2lab::copilot::{
        CharacterDefenseSnapshot, WaystoneEvalReport, WaystoneSeverity,
        evaluate_waystone_against_defenses, evaluate_waystone_with_supervisor,
        parse_precursor_tablet,
    };
    use poe2lab::pob::PobSupervisor;
    use std::path::Path;

    let paths = WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("workspace paths");

    let deadly_waystone = "\
Item Class: Waystones
Rarity: Rare
Blight Vault
Waystone (Tier 15)
--------
Waystone Tier: 15
Revives Available: 1
Item Quantity: +34% (augmented)
Item Rarity: +72% (augmented)
Monster Pack Size: +21% (augmented)
Waystone Drop Chance: +180% (augmented)
--------
Item Level: 81
--------
{ Prefix Modifier \"Exposed\" (Tier: 1) }
-11(-12--9)% maximum Player Resistances
{ Suffix Modifier \"of Penetration\" (Tier: 1) }
Monster Damage Penetrates 25(20-25)% Elemental Resistances
{ Suffix Modifier \"of Elemental Weakness\" (Tier: 1) }
Players are Cursed with Elemental Weakness
{ Suffix Modifier \"of Smothering\" (Tier: 1) }
Players have 40(40-40)% less Recovery Rate of Life and Energy Shield
";

    let fragile_defenses = CharacterDefenseSnapshot {
        life: 2400.0,
        energy_shield: 1200.0,
        fire_res: 75.0,
        cold_res: 75.0,
        lightning_res: 75.0,
        chaos_res: 20.0,
        fire_cap: 75.0,
        cold_cap: 75.0,
        lightning_cap: 75.0,
        chaos_cap: 75.0,
        fire_overcap: 5.0,
        cold_overcap: 8.0,
        lightning_overcap: 2.0,
        life_regen: 180.0,
        es_recharge: 400.0,
        ..Default::default()
    };

    let rep = evaluate_waystone_against_defenses(&paths, deadly_waystone, &fragile_defenses);
    assert_eq!(rep.verdict, WaystoneSeverity::Danger);
    assert_eq!(rep.waystone.tier, Some(15));
    assert_eq!(rep.waystone.item_quantity_pct, Some(34));
    assert_eq!(rep.waystone.revives_available, Some(1));
    assert!(
        rep.danger_count >= 3,
        "expected >=3 danger mods, got {rep:?}"
    );
    assert!(
        !rep.compound_warnings.is_empty(),
        "expected compound lethality warning"
    );
    assert!(
        rep.flagged_mods
            .iter()
            .any(|m| m.mod_line == "-11% maximum Player Resistances"),
        "Ctrl+Alt+C roll range must normalize cleanly: {:?}",
        rep.flagged_mods
    );

    let chaos_and_leech_map = "\
Item Class: Waystones
Rarity: Magic
Venomous Waystone (Tier 12)
--------
Waystone Tier: 12
--------
Monsters gain 28% of Damage as Extra Chaos Damage
Monsters cannot be Leeched from
";
    let ci_zero_leech = CharacterDefenseSnapshot {
        life: 1.0,
        energy_shield: 6500.0,
        chaos_inoculation: true,
        chaos_res: 100.0,
        fire_res: 75.0,
        cold_res: 75.0,
        lightning_res: 75.0,
        fire_cap: 75.0,
        cold_cap: 75.0,
        lightning_cap: 75.0,
        es_recharge: 900.0,
        ..Default::default()
    };
    let ci_rep = evaluate_waystone_against_defenses(&paths, chaos_and_leech_map, &ci_zero_leech);
    assert_eq!(
        ci_rep.verdict,
        WaystoneSeverity::Safe,
        "CI zero-leech build should treat Extra Chaos + No Leech as SAFE: {ci_rep:?}"
    );

    let tablet_text = "\
Item Class: Tablet
Rarity: Magic
Breach Precursor Tablet of Bounty
--------
Item Level: 80
--------
7 Maps in Range contain a Breach (implicit)
--------
18% increased Rarity of Items found in your Maps
";
    let tablet = parse_precursor_tablet(tablet_text);
    assert_eq!(tablet.tablet_type, "Breach");
    assert_eq!(tablet.maps_in_range, Some(7));
    assert_eq!(tablet.implicit_mods.len(), 1);
    assert_eq!(tablet.explicit_mods.len(), 1);

    let fixture_spec = common::fixture_path("regress/shadow_infiltrator_endgame.toml");
    let mut sup = PobSupervisor::new(
        paths.clone(),
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("spawn PoB2 supervisor");
    let live_rep = evaluate_waystone_with_supervisor(
        &paths,
        &mut sup,
        &fixture_spec.display().to_string(),
        Some("endgame"),
        deadly_waystone,
    )
    .expect("live waystone eval");
    assert_eq!(live_rep.verdict, WaystoneSeverity::Danger);
    assert!(live_rep.defenses.life > 0.0 || live_rep.defenses.energy_shield > 0.0);

    let ws_tmp = tempfile::NamedTempFile::new().expect("temp waystone file");
    fs::write(ws_tmp.path(), deadly_waystone).expect("write temp waystone");
    let cli = common::poe2lab_cmd()
        .args([
            "--root",
            &paths.root.display().to_string(),
            "--json",
            "waystone-eval",
            "--build",
            &fixture_spec.display().to_string(),
            "--file",
            &ws_tmp.path().display().to_string(),
        ])
        .output()
        .expect("run poe2lab waystone-eval");
    assert!(
        cli.status.success(),
        "waystone-eval CLI failed: {}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let parsed_cli: WaystoneEvalReport =
        serde_json::from_slice(&cli.stdout).expect("parse WaystoneEvalReport JSON");
    assert_eq!(parsed_cli.verdict, WaystoneSeverity::Danger);
}

#[test]
fn cut_gem_and_uncut_gem_advisors_resolve_ground_truth_db_tiers_and_probe_supports() {
    use poe2lab::buildspec::BuildSpec;
    use poe2lab::config::WorkspacePaths;
    use poe2lab::copilot::{
        GemAdviceStatus, evaluate_cut_gem_clipboard, evaluate_uncut_gem_clipboard,
    };
    use poe2lab::db::IndexDb;
    use poe2lab::pob::PobSupervisor;
    use std::path::Path;

    let paths = WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("workspace paths");
    let db = IndexDb::open_readonly(&paths.root.join("data/poe2.db")).expect("open poe2.db");
    let fixture_spec_path = common::fixture_path("regress/shadow_infiltrator_endgame.toml");
    let planned = BuildSpec::from_file(&fixture_spec_path).expect("load fixture BuildSpec");

    let mut live = planned.clone();
    live.skills[0].gems[0].level = 15;
    live.skills[0].gems[0].quality = 0;
    live.skills[0].gems.pop();
    live.skills
        .retain(|g| g.label.as_deref() != Some("Ghost Dance"));

    let fireball_upgrade = "\
Item Class: Skill Gems
Rarity: Gem
Fireball
--------
Spell, Projectile, Fire
Level: 19
Quality: +20% (augmented)
Sockets: 4
";
    let cut_rep =
        evaluate_cut_gem_clipboard(&paths, &db, &planned, Some(&live), fireball_upgrade, None);
    assert_eq!(cut_rep.status, GemAdviceStatus::Upgrade);
    assert!(cut_rep.db_match.is_some());
    assert!(!cut_rep.planned_matches.is_empty());

    let fireball_lower = "\
Rarity: Gem
Fireball
--------
Level: 10
";
    let lower_rep =
        evaluate_cut_gem_clipboard(&paths, &db, &planned, Some(&live), fireball_lower, None);
    assert_eq!(lower_rep.status, GemAdviceStatus::Lower);

    let mut sup = PobSupervisor::new(
        paths.clone(),
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("spawn PoB2 supervisor");
    let off_build_support = "\
Item Class: Support Gems
Rarity: Gem
Fire Attunement
--------
Support, Fire
Level: 1
";
    let sup_rep = evaluate_cut_gem_clipboard(
        &paths,
        &db,
        &planned,
        Some(&live),
        off_build_support,
        Some((
            &mut sup,
            &fixture_spec_path.display().to_string(),
            Some("endgame"),
        )),
    );
    let probe = sup_rep
        .support_probe
        .as_ref()
        .expect("expected live PoB2 support probe for off-build support");
    assert!(
        probe.compatible,
        "Fire Attunement should be compatible with Fireball: {probe:?}"
    );
    assert!(probe.coverage_verified);
    assert!(probe.dps_delta_pct.is_some());

    let uncut_skill = "\
Item Class: Uncut Skill Gems
Rarity: Currency
Uncut Skill Gem
--------
Level: 19
";
    let uncut_skill_rep = evaluate_uncut_gem_clipboard(&db, &planned, Some(&live), uncut_skill);
    assert!(
        uncut_skill_rep
            .recommendations
            .iter()
            .any(|r| r.gem_name == "Fireball" && r.action == "upgrade_level"),
        "expected Fireball upgrade_level recommendation: {uncut_skill_rep:?}"
    );

    let uncut_spirit = "\
Item Class: Uncut Spirit Gems
Rarity: Currency
Uncut Spirit Gem
--------
Level: 16
";
    let uncut_spirit_rep = evaluate_uncut_gem_clipboard(&db, &planned, Some(&live), uncut_spirit);
    assert!(
        uncut_spirit_rep
            .recommendations
            .iter()
            .any(|r| r.gem_name == "Ghost Dance" && r.action == "cut_new"),
        "expected Ghost Dance cut_new recommendation: {uncut_spirit_rep:?}"
    );

    let uncut_support = "\
Item Class: Uncut Support Gems
Rarity: Currency
Uncut Support Gem
--------
Tier: 3
";
    let uncut_sup_rep = evaluate_uncut_gem_clipboard(&db, &planned, Some(&live), uncut_support);
    assert!(
        !uncut_sup_rep.recommendations.is_empty(),
        "expected missing planned support recommendation: {uncut_sup_rep:?}"
    );
}

#[test]
fn socketable_rune_simulator_evaluates_real_pob2_slot_deltas() {
    use poe2lab::config::WorkspacePaths;
    use poe2lab::copilot::{ItemEvalSession, evaluate_socketable_with_session};
    use poe2lab::db::IndexDb;
    use poe2lab::pob::PobSupervisor;
    use std::path::Path;

    let paths = WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("workspace paths");
    let db = IndexDb::open_readonly(&paths.root.join("data/poe2.db")).expect("open poe2.db");
    let fixture_spec = common::fixture_path("regress/shadow_infiltrator_endgame.toml");

    let mut sup = PobSupervisor::new(
        paths.clone(),
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("spawn PoB2 supervisor");
    let mut session = ItemEvalSession::new();

    let desert_rune = "\
Item Class: Socketable
Rarity: Currency
Desert Rune
--------
Stack Size: 1/20
--------
Requires: Level 15
--------
Wand: Gain 14% of Damage as Extra Fire Damage
Armour: +14% to Fire Resistance
";
    let rep = evaluate_socketable_with_session(
        &paths,
        &db,
        &mut sup,
        &mut session,
        &fixture_spec.display().to_string(),
        Some("endgame"),
        desert_rune,
    )
    .expect("evaluate Desert Rune");

    assert!(rep.db_rune.is_some());
    assert!(
        !rep.slot_simulations.is_empty(),
        "expected at least one eligible slot for Desert Rune: {rep:?}"
    );
    let wand_sim = rep
        .slot_simulations
        .iter()
        .find(|s| s.slot == "Weapon 1")
        .expect("expected Weapon 1 (Dueling Wand) simulation");
    assert!(
        wand_sim.dps_delta.delta > 0.0,
        "Desert Rune on Dueling Wand must yield positive PoB2 DPS delta: {wand_sim:?}"
    );
    assert!(
        rep.slot_simulations
            .iter()
            .any(|s| s.slot != "Weapon 1" && s.fire_res_delta >= 0.0),
        "expected armour slot simulations too: {:?}",
        rep.slot_simulations
    );
}
