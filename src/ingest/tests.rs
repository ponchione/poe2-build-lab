use rusqlite::params;
use tempfile::tempdir;

use crate::config::WorkspacePaths;
use crate::db::IndexDb;

use super::overlay::{apply_overlay, is_iso_date};
use super::{IngestOptions, OverlayFile, clean_skilltree_stat_text, run_ingest, sha256_hex};

#[test]
fn sha256_matches_nist_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

#[test]
fn clean_skilltree_stat_text_strips_brackets_and_markup() {
    assert_eq!(
        clean_skilltree_stat_text("[Minion|Minions] deal 10% increased [Spell] Damage"),
        "Minions deal 10% increased Spell Damage"
    );
    assert_eq!(
        clean_skilltree_stat_text("Grants Skill: <underline>{Fire Spell on Hit}"),
        "Grants Skill: Fire Spell on Hit"
    );
    assert_eq!(
        clean_skilltree_stat_text(
            "While you are not on [LowMana|Low Mana], gain [UnholyMight|Unholy Might]"
        ),
        "While you are not on Low Mana, gain Unholy Might"
    );
}

#[test]
fn overlay_validation_enforces_required_provenance() {
    let valid: OverlayFile = toml::from_str(
        r#"
schema_version = 1
target_patch = "1.0"

[[entities]]
kind = "unique"
id = "Test Dagger, Kris"
name = "Test Dagger"
source_url = "https://poe2db.tw/us/Test_Dagger"
verified_on = "2026-12-12"
tags = ["dagger"]

[entities.payload]
base_name = "Kris"
"#,
    )
    .expect("parse valid overlay");
    valid.validate().expect("valid overlay passes");

    let bad_url: OverlayFile = toml::from_str(
        r#"
schema_version = 1
target_patch = "1.0"

[[entities]]
kind = "unique"
id = "Test Dagger, Kris"
name = "Test Dagger"
source_url = "not-a-url"
verified_on = "2026-12-12"

[entities.payload]
base_name = "Kris"
"#,
    )
    .expect("parse");
    assert!(bad_url.validate().is_err());

    let bad_date: OverlayFile = toml::from_str(
        r#"
schema_version = 1
target_patch = "1.0"

[[entities]]
kind = "unique"
id = "Test Dagger, Kris"
name = "Test Dagger"
source_url = "https://poe2db.tw/us/Test_Dagger"
verified_on = "12/12/2026"

[entities.payload]
base_name = "Kris"
"#,
    )
    .expect("parse");
    assert!(bad_date.validate().is_err());

    for bad in [
        "2026-99-99",
        "2026-00-10",
        "2026-13-01",
        "2026-02-29",
        "2026-04-31",
    ] {
        assert!(
            !is_iso_date(bad),
            "invalid calendar date '{bad}' must be rejected"
        );
    }
    assert!(
        is_iso_date("2024-02-29"),
        "leap day 2024-02-29 must be valid"
    );
    assert!(is_iso_date("2026-12-12"), "2026-12-12 must be valid");

    let dup_keys: OverlayFile = toml::from_str(
        r#"
schema_version = 1
target_patch = "1.0"

[[entities]]
kind = "unique"
id = "Dup Dagger, Kris"
name = "Dup Dagger"
source_url = "https://poe2db.tw/us/Dup_Dagger"
verified_on = "2026-12-12"

[entities.payload]
base_name = "Kris"

[[entities]]
kind = "unique"
id = "Dup Dagger, Kris"
name = "Dup Dagger 2"
scope = "custom"
source_url = "https://poe2db.tw/us/Dup_Dagger"
verified_on = "2026-12-12"

[entities.payload]
base_name = "Kris"
"#,
    )
    .expect("parse dup overlay");
    assert!(
        dup_keys.validate().is_err(),
        "duplicate overlay unique key must fail validation"
    );
}

#[test]
fn overlay_merge_fills_missing_and_lets_upstream_win() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("overlay_test.db");
    let db = IndexDb::create_fresh_for_ingest(&db_path).expect("create db");

    db.connection()
        .execute(
            "INSERT INTO entities (kind, id, name, scope, json) VALUES ('unique', ?1, ?2, '', ?3)",
            params![
                "Astramentis, Stellar Amulet",
                "Astramentis",
                r#"{"source":"upstream"}"#
            ],
        )
        .expect("seed upstream");

    let overlay: OverlayFile = toml::from_str(
        r#"
schema_version = 1
target_patch = "1.0"

[[entities]]
kind = "unique"
id = "Astramentis, Stellar Amulet"
name = "Astramentis Overlay Override Attempt"
source_url = "https://poe2db.tw/us/Astramentis"
verified_on = "2026-12-12"

[entities.payload]
source = "overlay"

[[entities]]
kind = "unique"
id = "Nightshade Edge, Glass Shank"
name = "Nightshade Edge"
source_url = "https://poe2db.tw/us/Nightshade_Edge"
verified_on = "2026-12-12"
tags = ["dagger", "poison"]
body = "Adds 12 to 24 Chaos Damage"

[entities.payload]
base_name = "Glass Shank"
category = "dagger"

[[entities.coverage]]
line = "Adds 12 to 24 Chaos Damage"
status = "none"
"#,
    )
    .expect("parse overlay");
    overlay.validate().expect("valid");

    let mut tally = super::types::IngestTally::default();
    let summary = apply_overlay(
        db.connection(),
        &overlay,
        "test.toml",
        "deadbeef",
        &mut tally,
    )
    .expect("apply overlay");
    assert_eq!(summary.total_entries, 2);
    assert_eq!(summary.applied, 1);
    assert_eq!(summary.superseded, 1);
    assert_eq!(
        summary.superseded_ids,
        vec!["unique:Astramentis, Stellar Amulet".to_string()]
    );

    let upstream = db
        .get_entity("unique", "Astramentis, Stellar Amulet", "")
        .expect("get upstream")
        .expect("exists");
    assert_eq!(upstream.name, "Astramentis");
    assert_eq!(upstream.json["source"], "upstream");

    let added = db
        .get_entity("unique", "Nightshade Edge, Glass Shank", "")
        .expect("get added")
        .expect("exists");
    assert_eq!(added.name, "Nightshade Edge");
    assert_eq!(
        added.json["_overlay"]["source_url"],
        "https://poe2db.tw/us/Nightshade_Edge"
    );
    let cov = db
        .entity_coverage("unique", "Nightshade Edge, Glass Shank", "")
        .expect("cov");
    assert_eq!(cov.len(), 1);
    assert_eq!(cov[0].status, "none");

    let fts_hit: String = db
        .connection()
        .query_row(
            "SELECT id FROM search_fts WHERE search_fts MATCH 'nightshade' AND kind = 'unique'",
            [],
            |r| r.get(0),
        )
        .expect("fts hit");
    assert_eq!(fts_hit, "Nightshade Edge, Glass Shank");
}

#[test]
fn full_workspace_ingest_matches_spec_2_3_counts() {
    let paths = WorkspacePaths::discover(None).expect("workspace");
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("poe2_test.db");

    let report = run_ingest(
        &paths,
        &IngestOptions {
            db_path: Some(db_path.clone()),
            overlay_path: None,
        },
    )
    .expect("run_ingest");

    assert_eq!(report.counts.passives.total_real, 5_422);
    assert_eq!(report.counts.passives.dropped_root, 1);
    assert_eq!(report.counts.passives.dropped_null_id, 170);
    assert_eq!(report.counts.passive_edges, 5_695);
    assert_eq!(report.counts.passives.jewel_sockets, 67);
    assert_eq!(report.counts.passives.notables, 1_326);
    assert_eq!(report.counts.passives.keystones, 38);
    assert_eq!(report.counts.passives.masteries, 435);
    assert_eq!(report.counts.passives.generic_attributes, 305);
    assert_eq!(report.counts.passives.unlock_constraints, 225);
    assert_eq!(report.counts.passives.blighted, 23);
    assert_eq!(report.counts.passives.anoint_recipes, 960);
    assert_eq!(report.counts.passives.free_nodes, 10);
    assert_eq!(report.counts.passives.variant_nodes, 15);
    assert_eq!(report.counts.passives.multiple_choice_nodes, 1);
    assert_eq!(report.counts.passives.multiple_choice_options, 3);
    assert_eq!(report.counts.passives.class_overrides, 221);
    assert_eq!(report.counts.passives.ascendancy_overrides, 13);
    assert_eq!(report.counts.playable_classes, 10);
    assert_eq!(report.counts.ascendancies, 27);

    assert!(report.counts.gems > 500);
    assert!(report.counts.supports > 600);
    assert_eq!(report.counts.uniques, 443);
    assert!(report.counts.bases > 1_800);
    assert!(report.counts.mods > 3_500);
    assert_eq!(report.counts.quest_rewards, 29);
    assert_eq!(report.counts.inventory_slots, 21);
    assert!(report.counts.config_options > 500);
    assert!(report.counts.coverage_total > 10_000);
    assert_eq!(report.counts.fts_rows, report.counts.entities_total);

    let db = IndexDb::open_readonly(&db_path).expect("open db");
    let meta = db.read_meta().expect("read meta");
    assert_eq!(meta.get("schema_version").map(String::as_str), Some("1"));
    assert_eq!(
        meta.get("pob2_rev").map(String::as_str),
        Some(report.upstream.pob2_rev.as_str())
    );

    let n35653 = db.passive_neighbors(35653).expect("neighbors 35653");
    assert!(!n35653.contains(&35653));
    assert!(!n35653.is_empty());

    let shadow_override = db
        .get_entity("passive", "10364", "Shadow")
        .expect("shadow override")
        .expect("exists");
    assert_eq!(shadow_override.name, "Attack Damage");
    let lich_override = db
        .get_entity("passive", "23352", "Witch3b")
        .expect("witch3b override")
        .expect("exists");
    assert_eq!(lich_override.name, "Rupture the Flesh");

    let fireball_id: String = db
        .connection()
        .query_row(
            "SELECT id FROM search_fts WHERE search_fts MATCH 'Fireball' AND kind = 'gem' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .expect("fts fireball");
    assert_eq!(fireball_id, "Metadata/Items/Gem/SkillGemFireball");
}

#[test]
fn sha256_block_boundaries_and_stat_clean_fast_path() {
    assert_eq!(
        sha256_hex(&[b'a'; 55]),
        "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318"
    );
    assert_eq!(
        sha256_hex(&[b'a'; 56]),
        "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a"
    );
    assert_eq!(
        sha256_hex(&[b'a'; 63]),
        "7d3e74a05d7db15bce4ad9ec0658ea98e3f06eeecf16b4c6fff2da457ddc2f34"
    );
    assert_eq!(
        sha256_hex(&[b'a'; 64]),
        "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb"
    );
    assert_eq!(
        sha256_hex(&[b'a'; 128]),
        "6836cf13bac400e9105071cd6af47084dfacad4e5e302c94bfed24e013afb73e"
    );
    assert_eq!(
        clean_skilltree_stat_text("20% increased Attack Damage"),
        "20% increased Attack Damage"
    );
    assert_eq!(
        clean_skilltree_stat_text("+10% to [Fire|Fire Damage] and <default>{[Cold|Cold]}"),
        "+10% to Fire Damage and Cold"
    );
}
