use rusqlite::params;
use tempfile::tempdir;

use crate::db::{
    ENTITY_FLAG_ASCENDANCY, ENTITY_FLAG_ASCENDANCY_START, ENTITY_FLAG_HAS_RECIPE,
    ENTITY_FLAG_HIDDEN, ENTITY_FLAG_KEYSTONE, ENTITY_FLAG_LINEAGE, ENTITY_FLAG_MASTERY,
    ENTITY_FLAG_META_GEM, ENTITY_FLAG_PROSPEROS_COIN_BASE, ENTITY_FLAG_STATLESS_MASTERY, IndexDb,
};

use super::overlay::{apply_overlay, is_iso_date};
use super::tables::TableInserter;
use super::{OverlayEntity, OverlayFile, clean_skilltree_stat_text, sha256_hex};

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
    let mut inserter = TableInserter::new(db.connection(), &mut tally).expect("inserter");
    let summary = apply_overlay(
        db.connection(),
        &overlay,
        "test.toml",
        "deadbeef",
        &mut inserter,
    )
    .expect("apply");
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

#[test]
fn overlay_materialized_columns_match_upstream_rules() {
    let dir = tempdir().expect("tempdir");
    let db = IndexDb::create_fresh_for_ingest(&dir.path().join("overlay_mat.db")).expect("db");
    let ent = |kind: &str, id: &str, name: &str, toml_payload: &str| OverlayEntity {
        kind: kind.into(),
        id: id.into(),
        name: name.into(),
        scope: String::new(),
        source_url: "https://poe2db.tw/us/Test".into(),
        verified_on: "2026-12-12".into(),
        tags: vec![],
        body: None,
        payload: toml::from_str(toml_payload).expect("payload"),
        coverage: vec![],
    };
    let overlay = OverlayFile {
        schema_version: 1,
        target_patch: "1.0".into(),
        entities: vec![
            ent(
                "passive",
                "90001",
                "Overlay Keystone",
                r#"id = "OverlayKeystoneStrId"
isKeystone = true
ascendancyId = "Witch1"
recipe = ["Sepia", "Sepia", "Sepia"]"#,
            ),
            ent(
                "passive",
                "90002",
                "Overlay Mastery",
                r#"id = "OverlayMasteryStrId"
isMastery = true"#,
            ),
            ent(
                "passive",
                "90003",
                "Overlay Ascendancy Start",
                r#"id = "OverlayAscStart"
ascendancyId = "Witch1"
isAscendancyStart = true"#,
            ),
            ent(
                "gem",
                "Metadata/Items/Gems/OverlayMeta",
                "Overlay Meta Gem",
                r#"pob_id = "OverlayMeta"
gem_type = "Meta"
is_lineage = true
hidden = true"#,
            ),
            ent(
                "skill",
                "OverlaySkill",
                "Overlay Skill",
                "is_lineage = true\nhidden = true",
            ),
            ent(
                "base",
                "Overlay Coin Base",
                "Overlay Coin Base",
                "type = \"Prospero's Coin\"\nhidden = true",
            ),
            ent(
                "ascendancy",
                "Witch9",
                "Overlay Ascendancy",
                "class = \"Witch\"",
            ),
        ],
    };
    overlay.validate().expect("valid");

    let mut tally = super::types::IngestTally::default();
    let mut inserter = TableInserter::new(db.connection(), &mut tally).expect("inserter");
    apply_overlay(
        db.connection(),
        &overlay,
        "test.toml",
        "deadbeef",
        &mut inserter,
    )
    .expect("apply overlay");

    let mat = |kind: &str, id: &str| -> (i64, i64, String, String) {
        db.connection()
            .query_row(
                "SELECT rank_tier, flags, pob_id, ascendancy_id FROM entities WHERE kind = ?1 AND id = ?2",
                params![kind, id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .expect("query mat cols")
    };
    assert_eq!(
        mat("passive", "90001"),
        (
            0,
            ENTITY_FLAG_KEYSTONE | ENTITY_FLAG_ASCENDANCY | ENTITY_FLAG_HAS_RECIPE,
            "OverlayKeystoneStrId".into(),
            "Witch1".into()
        )
    );
    assert_eq!(
        mat("passive", "90002"),
        (
            2,
            ENTITY_FLAG_MASTERY | ENTITY_FLAG_STATLESS_MASTERY,
            "OverlayMasteryStrId".into(),
            String::new()
        )
    );
    assert_eq!(
        mat("passive", "90003"),
        (
            2,
            ENTITY_FLAG_ASCENDANCY | ENTITY_FLAG_ASCENDANCY_START,
            "OverlayAscStart".into(),
            "Witch1".into()
        )
    );
    assert_eq!(
        mat("gem", "Metadata/Items/Gems/OverlayMeta"),
        (
            0,
            ENTITY_FLAG_META_GEM | ENTITY_FLAG_LINEAGE | ENTITY_FLAG_HIDDEN,
            "OverlayMeta".into(),
            String::new()
        )
    );
    assert_eq!(
        mat("skill", "OverlaySkill"),
        (
            1,
            ENTITY_FLAG_LINEAGE | ENTITY_FLAG_HIDDEN,
            String::new(),
            String::new()
        )
    );
    assert_eq!(
        mat("base", "Overlay Coin Base"),
        (
            1,
            ENTITY_FLAG_PROSPEROS_COIN_BASE | ENTITY_FLAG_HIDDEN,
            String::new(),
            String::new()
        )
    );
    assert_eq!(
        mat("ascendancy", "Witch9"),
        (0, 0, String::new(), "Witch9".into())
    );
}
