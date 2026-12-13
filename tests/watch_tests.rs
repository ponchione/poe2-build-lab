use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use poe2lab::character::{CreateCharacterOptions, character_dir, create_character};
use poe2lab::config::WorkspacePaths;
use poe2lab::copilot::{
    ItemEvalOptions, ItemInputSource, LootEvalRecord, LootEvalVerdict, WatchDirReport,
    WatchOptions, append_loot_eval, classify_item_eval_verdict, evaluate_item,
    is_poe2_item_clipboard, load_loot_evals, run_watch_dir, run_watch_once,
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
    assert!(!is_poe2_item_clipboard("Just some random clipboard notes\nsecond line"));
    assert!(!is_poe2_item_clipboard("<PathOfBuilding2><Build/></PathOfBuilding2>"));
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
    assert_eq!(classify_item_eval_verdict(&helm_rep), LootEvalVerdict::Upgrade);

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
    assert_eq!(classify_item_eval_verdict(&body_rep), LootEvalVerdict::Warning);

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
    assert_eq!(classify_item_eval_verdict(&weak_rep), LootEvalVerdict::Downgrade);

    // 4. Synthetic trade-off ring (+cast speed, loses life/resists) or unmodified copy -> Sidegrade
    let mut trade_rep = helm_rep.clone();
    trade_rep.weapon_sets[0].dps.full_dps.delta = 500.0;
    trade_rep.weapon_sets[0].dps.full_dps.pct = Some(5.0);
    trade_rep.weapon_sets[0].max_hits.physical.delta = -300.0;
    trade_rep.weapon_sets[0].max_hits.physical.pct = Some(-5.0);
    assert_eq!(classify_item_eval_verdict(&trade_rep), LootEvalVerdict::Sidegrade);

    // 5. Attribute deficit triggers Warning even if DPS increased
    let mut attr_fail_rep = helm_rep.clone();
    attr_fail_rep.weapon_sets[0].attributes.requirements_met_before = true;
    attr_fail_rep.weapon_sets[0].attributes.requirements_met_after = false;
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
