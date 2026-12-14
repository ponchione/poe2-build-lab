mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use poe2lab::db::{
    CoverageOverallStatus, ENTITY_FLAG_ASCENDANCY_START, IndexDb, SCHEMA_INDEXES_SQL,
    SCHEMA_TABLES_SQL, SCHEMA_VERSION, default_db_path, summarize_coverage,
};
use poe2lab::ingest::{IngestOptions, run_ingest};
use poe2lab::synergy::radar::{
    DEFAULT_LEAGUE, ExchangeOverviewPayload, RadarOptions, RadarReport, RadarStatus,
    parse_exchange_overviews, run_radar,
};
use poe2lab::synergy::{
    SynergyEntity, SynergyOptions, SynergyReport, SynergyRole, query_synergies,
    saved_mechanic_queries,
};
use tempfile::{TempDir, tempdir};

struct TestDbHandle {
    _temp_dir: Option<TempDir>,
    db_path: PathBuf,
}

static TEST_DB: OnceLock<TestDbHandle> = OnceLock::new();

fn ensure_index_db_path() -> &'static Path {
    TEST_DB
        .get_or_init(|| {
            let paths = common::workspace_paths();
            let existing = default_db_path(&paths);
            if existing.exists() {
                return TestDbHandle {
                    _temp_dir: None,
                    db_path: existing,
                };
            }
            let dir = tempdir().expect("create temp dir for synergy test db");
            let db_path = dir.path().join("poe2_synergy_test.db");
            run_ingest(
                &paths,
                &IngestOptions {
                    db_path: Some(db_path.clone()),
                    overlay_path: None,
                },
            )
            .expect("ingest poe2.db for synergy tests");
            TestDbHandle {
                _temp_dir: Some(dir),
                db_path,
            }
        })
        .db_path
        .as_path()
}

fn open_db() -> IndexDb {
    IndexDb::open_readonly(ensure_index_db_path()).expect("open poe2.db readonly")
}

/// Verifies that `entity` resolves cleanly in `data/poe2.db` with exact `(kind, id, scope)`,
/// matching name, valid optional `ascendancy_id`, and exact coverage status agreement.
fn assert_entity_resolves_in_db(db: &IndexDb, context: &str, ent: &SynergyEntity) {
    let row = db
        .get_entity(&ent.kind, &ent.id, &ent.scope)
        .unwrap_or_else(|e| {
            panic!(
                "{context}: db error resolving {}:{}:{} -> {e}",
                ent.kind, ent.id, ent.scope
            )
        })
        .unwrap_or_else(|| {
            panic!(
                "{context}: entity {}:{}:{} ('{}') did not resolve in data/poe2.db",
                ent.kind, ent.id, ent.scope, ent.name
            )
        });
    assert_eq!(
        row.name, ent.name,
        "{context}: entity name mismatch for {}:{}:{}",
        ent.kind, ent.id, ent.scope
    );

    let cov_rows = db
        .entity_coverage(&ent.kind, &ent.id, &ent.scope)
        .expect("read entity coverage");
    let (expected_status, expected_counts) = summarize_coverage(&cov_rows);
    assert_eq!(
        ent.coverage_status, expected_status,
        "{context}: coverage_status mismatch for {}:{}:{}",
        ent.kind, ent.id, ent.scope
    );
    assert_eq!(
        ent.coverage_counts, expected_counts,
        "{context}: coverage_counts mismatch for {}:{}:{}",
        ent.kind, ent.id, ent.scope
    );

    if let Some(ref asc_id) = ent.ascendancy_id {
        let asc_exists: i64 = db
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM entities WHERE kind = 'ascendancy' AND id = ?1",
                [asc_id],
                |r| r.get(0),
            )
            .expect("query ascendancy existence");
        assert_eq!(
            asc_exists, 1,
            "{context}: ascendancy_id '{}' on {}:{} did not resolve in entities",
            asc_id, ent.kind, ent.id
        );
    }
}

fn assert_report_invariants(db: &IndexDb, context: &str, report: &SynergyReport) {
    assert_eq!(report.total_returned, report.pairs.len());
    assert!(
        report.pairs.len() <= report.limit,
        "{context}: returned {} pairs > limit {}",
        report.pairs.len(),
        report.limit
    );
    assert_eq!(
        report.verified_returned + report.unverified_returned,
        report.total_returned
    );

    let multi_slot_types = ["Charm", "Ring", "Jewel", "One Hand Mace", "Sceptre"];
    let off_hands = ["Shield", "Focus", "Quiver"];

    for (idx, pair) in report.pairs.iter().enumerate() {
        assert_eq!(pair.rank, idx + 1, "{context}: non-sequential rank");
        let en = &pair.enabler;
        let py = &pair.payoff;
        assert!(
            !(en.kind == py.kind && en.id == py.id && en.scope == py.scope),
            "{context}: entity paired with itself: {}:{}",
            en.kind,
            en.id
        );
        if en.kind == "passive" && py.kind == "passive" {
            assert_ne!(
                en.id, py.id,
                "{context}: must not pair same passive node ID {} across scopes",
                en.id
            );
        }
        if let (Some(c1), Some(c2)) = (&en.class_name, &py.class_name) {
            assert_eq!(
                c1, c2,
                "{context}: conflicting classes {} ({}) vs {} ({})",
                en.name, c1, py.name, c2
            );
        }
        if let (Some(a1), Some(a2)) = (&en.ascendancy_id, &py.ascendancy_id) {
            let allowed_witch3_shared =
                (a1 == "Witch3" && a2 == "Witch3b") || (a1 == "Witch3b" && a2 == "Witch3");
            assert!(
                a1 == a2 || allowed_witch3_shared,
                "{context}: conflicting ascendancies {} ({}) vs {} ({})",
                en.name,
                a1,
                py.name,
                a2
            );
        }
        if en.kind == "unique" && py.kind == "unique" {
            let en_row = db
                .get_entity("unique", &en.id, &en.scope)
                .expect("get en unique")
                .expect("en unique exists");
            let py_row = db
                .get_entity("unique", &py.id, &py.scope)
                .expect("get py unique")
                .expect("py unique exists");
            let en_slot = en_row.json["item_type"]
                .as_str()
                .or_else(|| en_row.json["category"].as_str())
                .unwrap_or("");
            let py_slot = py_row.json["item_type"]
                .as_str()
                .or_else(|| py_row.json["category"].as_str())
                .unwrap_or("");
            if !multi_slot_types.contains(&en_slot) && !multi_slot_types.contains(&py_slot) {
                assert_ne!(
                    en_slot, py_slot,
                    "{context}: mutually exclusive unique slot '{}' on {} -> {}",
                    en_slot, en.name, py.name
                );
            }
            assert!(
                !(off_hands.contains(&en_slot) && off_hands.contains(&py_slot)),
                "{context}: mutually exclusive off-hand uniques {} ({}) -> {} ({})",
                en.name,
                en_slot,
                py.name,
                py_slot
            );
        }

        assert_entity_resolves_in_db(db, context, en);
        assert_entity_resolves_in_db(db, context, py);

        let both_full = pair.enabler.coverage_status == CoverageOverallStatus::Full
            && pair.payoff.coverage_status == CoverageOverallStatus::Full;
        assert_eq!(
            pair.verified, both_full,
            "{context}: verified flag mismatch"
        );

        if !report.include_unverified {
            assert!(
                pair.verified,
                "{context}: default mode returned unverified pair {} -> {}",
                pair.enabler.name, pair.payoff.name
            );
            assert!(
                pair.coverage_warning.is_none(),
                "{context}: verified pair should have no coverage_warning"
            );
            assert_eq!(pair.enabler.coverage_counts.partial, 0);
            assert_eq!(pair.enabler.coverage_counts.none, 0);
            assert!(pair.enabler.coverage_counts.full > 0);
            assert_eq!(pair.payoff.coverage_counts.partial, 0);
            assert_eq!(pair.payoff.coverage_counts.none, 0);
            assert!(pair.payoff.coverage_counts.full > 0);
        } else if !pair.verified {
            assert!(
                pair.coverage_warning.is_some(),
                "{context}: unverified pair must emit explicit coverage_warning"
            );
        }
    }

    for ent in &report.enablers {
        assert_entity_resolves_in_db(db, context, ent);
        if !report.include_unverified {
            assert_eq!(ent.coverage_status, CoverageOverallStatus::Full);
        }
    }
    for ent in &report.payoffs {
        assert_entity_resolves_in_db(db, context, ent);
        if !report.include_unverified {
            assert_eq!(ent.coverage_status, CoverageOverallStatus::Full);
        }
    }

    for ex in &report.filtered_unverified.sample_excluded {
        let row = db
            .get_entity(&ex.kind, &ex.id, &ex.scope)
            .expect("query excluded entity")
            .unwrap_or_else(|| {
                panic!(
                    "{context}: excluded sample {}:{}:{} did not resolve in data/poe2.db",
                    ex.kind, ex.id, ex.scope
                )
            });
        assert_eq!(row.name, ex.name);
        let cov_rows = db
            .entity_coverage(&ex.kind, &ex.id, &ex.scope)
            .expect("excluded entity coverage");
        let (status, _) = summarize_coverage(&cov_rows);
        assert_ne!(
            status,
            CoverageOverallStatus::Full,
            "{context}: excluded entity {} unexpectedly has Full coverage",
            ex.name
        );
    }

    if !report.include_unverified {
        assert_eq!(report.unverified_returned, 0);
    } else {
        assert_eq!(report.filtered_unverified.total_filtered, 0);
    }
}

// ---------------------------------------------------------------------------
// 1. Exhaustive index-resolution & full-coverage invariants across all queries
// ---------------------------------------------------------------------------

#[test]
fn synergy_all_saved_queries_resolve_every_entity_and_enforce_coverage() {
    let db = open_db();

    // Multi-mechanic default overview (strictly full coverage).
    let overview_full = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: None,
            include_unverified: false,
            limit: 20,
        },
    )
    .expect("default multi-mechanic synergy query");
    assert_report_invariants(&db, "overview(full)", &overview_full);
    assert!(
        overview_full.pairs.len() >= 10,
        "expected >= 10 verified cross-mechanic pairs, got {}",
        overview_full.pairs.len()
    );
    assert!(
        overview_full.filtered_unverified.total_filtered > 0,
        "default mode must transparently report filtered unverified entities"
    );

    // Multi-mechanic overview with `--include-unverified`.
    let overview_all = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: None,
            include_unverified: true,
            limit: 20,
        },
    )
    .expect("multi-mechanic include_unverified query");
    assert_report_invariants(&db, "overview(unverified)", &overview_all);
    assert!(!overview_all.pairs.is_empty());

    // Exhaustively test every single saved mechanic query under both coverage modes.
    for saved in saved_mechanic_queries() {
        let rep_full = query_synergies(
            &db,
            &SynergyOptions {
                mechanic: Some(saved.id.to_string()),
                include_unverified: false,
                limit: 10,
            },
        )
        .unwrap_or_else(|e| panic!("saved mechanic '{}' (full) failed: {e}", saved.id));
        assert_eq!(rep_full.resolved_saved_query.as_deref(), Some(saved.id));
        assert_report_invariants(&db, &format!("saved:{}(full)", saved.id), &rep_full);

        let rep_all = query_synergies(
            &db,
            &SynergyOptions {
                mechanic: Some(saved.id.to_string()),
                include_unverified: true,
                limit: 10,
            },
        )
        .unwrap_or_else(|e| panic!("saved mechanic '{}' (all) failed: {e}", saved.id));
        assert_eq!(rep_all.resolved_saved_query.as_deref(), Some(saved.id));
        assert_report_invariants(&db, &format!("saved:{}(all)", saved.id), &rep_all);
    }

    // Free-form custom mechanic terms (outside the saved table) must also resolve cleanly.
    for custom in ["grenade", "lightning", "life flask", "chill"] {
        let rep = query_synergies(
            &db,
            &SynergyOptions {
                mechanic: Some(custom.to_string()),
                include_unverified: false,
                limit: 10,
            },
        )
        .unwrap_or_else(|e| panic!("custom mechanic '{custom}' failed: {e}"));
        assert!(
            rep.resolved_saved_query.is_none(),
            "custom term '{custom}' should not match a saved query"
        );
        assert_report_invariants(&db, &format!("custom:{custom}"), &rep);
    }

    let charm_unv = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: Some("charm".to_string()),
            include_unverified: true,
            limit: 500,
        },
    )
    .expect("charm unverified");
    assert!(
        charm_unv
            .pairs
            .iter()
            .any(|p| p.enabler.tags.iter().any(|t| t == "Charm")
                && p.payoff.tags.iter().any(|t| t == "Charm")),
        "multi-slot Unique Charms should remain pairable with each other"
    );
}

// ---------------------------------------------------------------------------
// 2. Coverage filter behavior & real PoE 2 v1.0 synergy ground-truth checks
// ---------------------------------------------------------------------------

#[test]
fn synergy_coverage_filtering_surfaces_unverified_transparently() {
    let db = open_db();

    // Shadow 1.0 Stealth/Ambush mechanics currently have low PoB2 coverage (§2.5), making them
    // an ideal ground-truth verification of default coverage filtering vs `--include-unverified`.
    let stealth_default = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: Some("stealth".to_string()),
            include_unverified: false,
            limit: 15,
        },
    )
    .expect("stealth default");
    let stealth_unverified = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: Some("stealth".to_string()),
            include_unverified: true,
            limit: 15,
        },
    )
    .expect("stealth unverified");

    assert_report_invariants(&db, "stealth(default)", &stealth_default);
    assert_report_invariants(&db, "stealth(unverified)", &stealth_unverified);

    assert!(
        stealth_default.filtered_unverified.total_filtered >= 10,
        "expected >= 10 unverified stealth entities filtered out, got {}",
        stealth_default.filtered_unverified.total_filtered
    );
    assert!(
        stealth_unverified.total_pairs_found > stealth_default.total_pairs_found,
        "enabling --include-unverified should unlock unmodelled stealth pairs ({} vs {})",
        stealth_unverified.total_pairs_found,
        stealth_default.total_pairs_found
    );
    assert!(
        stealth_unverified.unverified_returned > 0,
        "expected unverified stealth pairs when --include-unverified is set"
    );
}

#[test]
fn synergy_real_poe2_mechanics_and_determinism() {
    let db = open_db();

    // Armour Break: genuine verified enablers & payoffs from PoE 2 1.0.
    let ab1 = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: Some("armour break".to_string()),
            include_unverified: false,
            limit: 15,
        },
    )
    .expect("armour break 1");
    let ab2 = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: Some("armour-break".to_string()),
            include_unverified: false,
            limit: 15,
        },
    )
    .expect("armour break 2");

    assert_eq!(
        ab1.pairs, ab2.pairs,
        "synergy ranking must be deterministic"
    );
    assert!(!ab1.pairs.is_empty());
    assert!(
        ab1.pairs.iter().any(|p| {
            matches!(
                p.enabler.name.as_str(),
                "Breachlord's Rift"
                    | "Armour Demolisher I"
                    | "Imploding Impacts"
                    | "Anvil's Weight"
                    | "Breakage"
                    | "Uul-Netol's Embrace"
            ) && matches!(
                p.payoff.name.as_str(),
                "Exploit Weakness" | "Shard Scavenger" | "Passthrough Rounds" | "Scavenged Plating"
            )
        }),
        "expected genuine verified PoE 2 Armour Break enabler->payoff pair, got {:?}",
        ab1.pairs
            .iter()
            .map(|p| format!("{} -> {}", p.enabler.name, p.payoff.name))
            .collect::<Vec<_>>()
    );

    // Freeze: self-mitigation passives like Chillproof must NOT appear, and The Three Dragons
    // should show its Lightning-to-Freeze enabler line rather than its "instead of Freeze" Cold line.
    let freeze = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: Some("freeze".to_string()),
            include_unverified: false,
            limit: 50,
        },
    )
    .expect("freeze");
    assert_report_invariants(&db, "freeze", &freeze);
    assert!(
        !freeze
            .pairs
            .iter()
            .any(|p| p.enabler.name == "Chillproof" || p.payoff.name == "Chillproof"),
        "self-defensive passive Chillproof must not be paired as offensive freeze synergy"
    );
    let td_pair = freeze
        .pairs
        .iter()
        .find(|p| p.enabler.name == "The Three Dragons")
        .expect("The Three Dragons must appear as a verified offensive freeze enabler");
    assert!(
        td_pair
            .enabler
            .matched_lines
            .iter()
            .any(|l| l.contains("Lightning Damage") && l.contains("Freeze")),
        "The Three Dragons freeze line should match Lightning->Freeze, got {:?}",
        td_pair.enabler.matched_lines
    );

    // Bleed: genuine verified pairs (e.g. Rake/Bone Blast/Edyrn's Tusks with Admixture/Bloodlust/Crimson Assault).
    let bleed = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: Some("bleed".to_string()),
            include_unverified: false,
            limit: 15,
        },
    )
    .expect("bleed");
    assert_report_invariants(&db, "bleed", &bleed);
    assert!(
        bleed.pairs.iter().any(|p| {
            matches!(
                p.enabler.name.as_str(),
                "Rake" | "Bone Blast" | "Edyrn's Tusks" | "Bleed I"
            ) && matches!(
                p.payoff.name.as_str(),
                "Admixture" | "Bloodlust" | "Crimson Assault" | "Concoct I" | "Concoct II"
            )
        }),
        "expected genuine verified PoE 2 Bleed enabler->payoff pair"
    );
}

// ---------------------------------------------------------------------------
// 3. CLI `--json` parity for `poe2lab synergy`
// ---------------------------------------------------------------------------

#[test]
fn cli_synergy_json_matches_library_output() {
    let db_path = ensure_index_db_path();
    let db = open_db();
    let expected = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: Some("frenzy-charge".to_string()),
            include_unverified: false,
            limit: 6,
        },
    )
    .expect("lib frenzy-charge");

    let output = Command::new(common::poe2lab_bin())
        .args([
            "synergy",
            "--mechanic",
            "frenzy-charge",
            "--limit",
            "6",
            "--db",
            db_path.to_str().expect("utf8 path"),
            "--json",
        ])
        .output()
        .expect("run poe2lab synergy --json");

    assert!(
        output.status.success(),
        "poe2lab synergy failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cli_report: SynergyReport =
        serde_json::from_slice(&output.stdout).expect("parse synergy CLI JSON");

    assert_eq!(
        cli_report.resolved_saved_query,
        expected.resolved_saved_query
    );
    assert_eq!(cli_report.total_pairs_found, expected.total_pairs_found);
    assert_eq!(cli_report.pairs, expected.pairs);
    assert_eq!(cli_report.filtered_unverified, expected.filtered_unverified);
}

// ---------------------------------------------------------------------------
// 4. Radar offline mode, snapshot parsing, and clean graceful degradation
// ---------------------------------------------------------------------------

#[test]
fn radar_offline_degrades_cleanly_and_cross_references_local_db() {
    let paths = common::workspace_paths();
    let db_path = ensure_index_db_path();
    let db = open_db();

    let report = run_radar(
        &paths,
        &RadarOptions {
            league: DEFAULT_LEAGUE.to_string(),
            skill: Some("Combat Frenzy".to_string()),
            unique: Some("Apron of Emiran".to_string()),
            offline: true,
            db_path: Some(db_path.to_path_buf()),
            ..Default::default()
        },
    )
    .expect("offline radar should succeed cleanly");

    assert_eq!(report.status, RadarStatus::Offline);
    assert_eq!(report.league, DEFAULT_LEAGUE);
    assert!(report.build_ladder.is_none());
    assert!(report.economy.is_none());
    assert!(!report.warnings.is_empty());
    assert!(!report.api_shape_notes.is_empty());
    assert!(report.local_matches.db_available);
    assert!(
        report
            .local_matches
            .skill_matches
            .iter()
            .any(|m| m.id == "Metadata/Items/Gem/SkillGemCombatFrenzy"
                && m.coverage_status == CoverageOverallStatus::Full),
        "expected Combat Frenzy resolved locally, got {:?}",
        report.local_matches.skill_matches
    );
    assert!(
        report
            .local_matches
            .unique_matches
            .iter()
            .any(|m| m.id == "Apron of Emiran, Hermit Garb"
                && m.coverage_status == CoverageOverallStatus::Full),
        "expected Apron of Emiran resolved locally, got {:?}",
        report.local_matches.unique_matches
    );

    // Every local match must resolve cleanly in data/poe2.db.
    for m in report
        .local_matches
        .skill_matches
        .iter()
        .chain(report.local_matches.unique_matches.iter())
    {
        assert!(
            db.get_entity(&m.kind, &m.id, &m.scope)
                .expect("get entity")
                .is_some(),
            "radar local match {}:{}:{} must resolve in data/poe2.db",
            m.kind,
            m.id,
            m.scope
        );
    }

    // Verify CLI `poe2lab radar --offline --json` exits 0 and emits matching structured JSON.
    let cli_out = Command::new(common::poe2lab_bin())
        .args([
            "radar",
            "--league",
            DEFAULT_LEAGUE,
            "--skill",
            "Combat Frenzy",
            "--unique",
            "Apron of Emiran",
            "--offline",
            "--db",
            db_path.to_str().expect("utf8 path"),
            "--json",
        ])
        .output()
        .expect("run poe2lab radar --offline --json");
    assert!(
        cli_out.status.success(),
        "poe2lab radar --offline failed: {}",
        String::from_utf8_lossy(&cli_out.stderr)
    );
    let parsed: RadarReport = serde_json::from_slice(&cli_out.stdout).expect("parse radar JSON");
    assert_eq!(parsed.status, RadarStatus::Offline);
    assert_eq!(parsed.local_matches, report.local_matches);
}

#[test]
fn radar_snapshot_parses_verified_poe_ninja_poe2_payloads_offline() {
    let paths = common::workspace_paths();
    let db_path = ensure_index_db_path();
    let dir = tempdir().expect("tempdir");
    let snap_path = dir.path().join("poe_ninja_snapshot.json");

    fs::write(
        &snap_path,
        r#"{
            "build_index_state": {
                "leagueBuilds": [
                    {
                        "leagueName": "Conquerors of Wraeclast",
                        "leagueUrl": "conquerorsofwraeclast",
                        "total": 108140,
                        "hardcore": false,
                        "frozen": false,
                        "statistics": [
                            { "class": "Duelist", "percentage": 9.257, "trend": 0.0 },
                            { "class": "Infiltrator", "percentage": 8.699, "trend": 0.4 },
                            { "class": "Acolyte of Chayula", "percentage": 5.644, "trend": -0.2 },
                            { "class": "Chronomancer", "percentage": 1.12, "trend": 0.1 }
                        ]
                    }
                ]
            },
            "exchange_overviews": {
                "Currency": {
                    "core": {
                        "primary": "divine",
                        "secondary": "exalted",
                        "rates": { "exalted": 60.57, "chaos": 18.31 },
                        "items": []
                    },
                    "lines": [
                        {
                            "id": "exalted",
                            "primaryValue": 0.01651,
                            "volumePrimaryValue": 4977.0,
                            "sparkline": { "totalChange": -10.5 }
                        }
                    ],
                    "items": [
                        { "id": "exalted", "name": "Exalted Orb", "category": "Currency" }
                    ]
                },
                "LineageSupportGems": {
                    "core": {
                        "primary": "divine",
                        "secondary": "exalted",
                        "rates": { "exalted": 60.57, "chaos": 18.31 },
                        "items": []
                    },
                    "lines": [
                        {
                            "id": "ahns-citadel",
                            "primaryValue": 2.68,
                            "volumePrimaryValue": 32.67,
                            "sparkline": { "totalChange": -6.12 }
                        }
                    ],
                    "items": [
                        { "id": "ahns-citadel", "name": "Ahn's Citadel", "category": "LineageSupportGems" }
                    ]
                },
                "UniqueArmour": {
                    "core": { "primary": "chaos", "secondary": "divine", "rates": {}, "items": [] },
                    "lines": [],
                    "items": []
                }
            }
        }"#,
    )
    .expect("write snapshot");

    let report = run_radar(
        &paths,
        &RadarOptions {
            league: DEFAULT_LEAGUE.to_string(),
            skill: Some("Chronomancer".to_string()),
            unique: Some("Ahn's Citadel".to_string()),
            snapshot: Some(snap_path.clone()),
            db_path: Some(db_path.to_path_buf()),
            ..Default::default()
        },
    )
    .expect("snapshot radar run");

    assert_eq!(report.status, RadarStatus::Snapshot);
    let ladder = report.build_ladder.as_ref().expect("ladder snapshot");
    assert_eq!(ladder.total_characters, 108_140);
    assert_eq!(ladder.class_distribution.len(), 4);
    assert_eq!(ladder.class_distribution[0].class_name, "Duelist");
    assert_eq!(ladder.class_distribution[0].rarity_tier, "meta");
    assert_eq!(ladder.matching_classes.len(), 1);
    assert_eq!(ladder.matching_classes[0].class_name, "Chronomancer");
    assert_eq!(ladder.matching_classes[0].rarity_tier, "niche");

    let econ = report.economy.as_ref().expect("economy snapshot");
    assert_eq!(econ.primary_currency, "divine");
    assert_eq!(econ.rates.get("exalted"), Some(&60.57));
    assert_eq!(econ.unique_pricing_status, "unpopulated_on_poe2_exchange");
    assert_eq!(econ.matched_items.len(), 1);
    assert_eq!(econ.matched_items[0].name, "Ahn's Citadel");
    assert_eq!(econ.matched_items[0].primary_value, 2.68);

    // Unpopulated league degrades cleanly with a warning instead of failing.
    let missing_league = run_radar(
        &paths,
        &RadarOptions {
            league: "Nonexistent Test League".to_string(),
            unique: Some("Apron of Emiran".to_string()),
            snapshot: Some(snap_path),
            db_path: Some(db_path.to_path_buf()),
            ..Default::default()
        },
    )
    .expect("missing league should degrade cleanly");
    assert!(missing_league.build_ladder.is_none());
    assert!(
        missing_league
            .warnings
            .iter()
            .any(|w| w.contains("Nonexistent Test League")),
        "expected warning for missing league, got {:?}",
        missing_league.warnings
    );
}

#[cfg(feature = "radar-live")]
#[test]
fn radar_live_unreachable_endpoint_degrades_gracefully() {
    let paths = common::workspace_paths();
    let db_path = ensure_index_db_path();
    let dir = tempdir().expect("tempdir");

    // Point to an unroutable/closed local port to verify clean HTTP error degradation without
    // making any external network call in tests.
    let report = run_radar(
        &paths,
        &RadarOptions {
            league: DEFAULT_LEAGUE.to_string(),
            skill: Some("Combat Frenzy".to_string()),
            unique: Some("Apron of Emiran".to_string()),
            offline: false,
            base_url: Some("http://127.0.0.1:1".to_string()),
            timeout_secs: 1,
            cache_dir: Some(dir.path().to_path_buf()),
            no_cache: true,
            snapshot: None,
            db_path: Some(db_path.to_path_buf()),
        },
    )
    .expect("unreachable live endpoint must degrade cleanly rather than fail");

    assert_eq!(report.status, RadarStatus::Degraded);
    assert!(report.live_feature_enabled);
    assert!(report.build_ladder.is_none());
    assert!(report.economy.is_none());
    assert!(
        !report.warnings.is_empty(),
        "degraded live radar must report explicit warnings"
    );
    assert!(report.local_matches.db_available);
}

// ---------------------------------------------------------------------------
// 5. F5 regressions: H9, H10, M8, L1
// ---------------------------------------------------------------------------

#[test]
fn synergy_h9_blocks_anti_synergy_direct_supports_and_tightens_matchers() {
    let db = open_db();

    // Anti-synergy direct support links must never get `direct_support_compatible == Some(true)`.
    let cases = [
        ("bleed", false, "Rake", "Bloodlust"),
        ("armour-break", true, "Armour Breaker", "Exploit Weakness"),
        ("ignite", false, "Perfect Strike", "Immolate"),
        ("ignite", false, "Fireball", "Solerai's Spite"),
        ("freeze", false, "Glacial Lance", "Biting Frost I"),
    ];
    for (mech, include_unverified, gem_name, sup_name) in cases {
        let rep = query_synergies(
            &db,
            &SynergyOptions {
                mechanic: Some(mech.to_string()),
                include_unverified,
                limit: 100,
            },
        )
        .unwrap_or_else(|e| panic!("query {mech}: {e}"));
        for pair in rep.pairs.iter().filter(|p| {
            (p.enabler.name == gem_name && p.payoff.name == sup_name)
                || (p.enabler.name == sup_name && p.payoff.name == gem_name)
        }) {
            assert_eq!(
                pair.direct_support_compatible,
                Some(false),
                "{mech}: anti-synergy pair {gem_name} <-> {sup_name} must not receive direct_support_compatible=true"
            );
        }
    }

    // Frenzy Charge: Spear Throw, Glacial Lance, and Spiral Volley are Payoffs (not Enablers).
    let frenzy = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: Some("frenzy-charge".to_string()),
            include_unverified: false,
            limit: 20,
        },
    )
    .expect("frenzy-charge");
    for consumer in ["Spear Throw", "Glacial Lance", "Spiral Volley"] {
        assert!(
            !frenzy.enablers.iter().any(|e| e.name == consumer),
            "Frenzy charge consumer '{consumer}' must not be classified as enabler"
        );
        assert!(
            frenzy
                .payoffs
                .iter()
                .any(|p| p.name == consumer && p.role == SynergyRole::Payoff),
            "Frenzy charge consumer '{consumer}' should be a Payoff"
        );
    }
    assert!(
        frenzy
            .pairs
            .iter()
            .any(|p| p.enabler.name == "Combat Frenzy" && p.payoff.name == "Spiral Volley"),
        "expected Combat Frenzy -> Spiral Volley pair"
    );

    // Charm: Oasis ("Cannot use Charms") must be completely excluded from `charm`.
    for unv in [false, true] {
        let charm = query_synergies(
            &db,
            &SynergyOptions {
                mechanic: Some("charm".to_string()),
                include_unverified: unv,
                limit: 50,
            },
        )
        .expect("charm");
        assert!(
            !charm.enablers.iter().any(|e| e.name == "Oasis")
                && !charm.payoffs.iter().any(|p| p.name == "Oasis")
                && !charm
                    .pairs
                    .iter()
                    .any(|p| p.enabler.name == "Oasis" || p.payoff.name == "Oasis"),
            "Oasis ('Cannot use Charms') must be excluded from charm (unv={unv})"
        );
    }

    // Block: Saffell's Frame ("Cannot Block") must be excluded from `block`.
    let block = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: Some("block".to_string()),
            include_unverified: false,
            limit: 50,
        },
    )
    .expect("block");
    assert!(
        !block
            .pairs
            .iter()
            .any(|p| p.enabler.name == "Saffell's Frame" || p.payoff.name == "Saffell's Frame"),
        "Saffell's Frame ('Cannot Block') must be excluded from block"
    );

    // Freeze: Biting Frost I & Frost Darts must not be Freeze enablers.
    let freeze = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: Some("freeze".to_string()),
            include_unverified: true,
            limit: 50,
        },
    )
    .expect("freeze unv");
    for name in ["Biting Frost I", "Biting Frost II", "Frost Darts"] {
        assert!(
            !freeze.enablers.iter().any(|e| e.name == name),
            "'{name}' ('cannot cause Freeze buildup') must not be a Freeze enabler"
        );
    }

    // Stun: Boneshatter, Wing Blast, Pin, and Kaltenhalt must not be Stun enablers.
    let stun = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: Some("stun".to_string()),
            include_unverified: true,
            limit: 50,
        },
    )
    .expect("stun unv");
    for name in ["Boneshatter", "Wing Blast", "Pin", "Kaltenhalt"] {
        assert!(
            !stun.enablers.iter().any(|e| e.name == name),
            "'{name}' must not be a Stun enabler"
        );
    }
    assert!(
        !stun
            .pairs
            .iter()
            .any(|p| p.enabler.name == "Kaltenhalt" || p.payoff.name == "Kaltenhalt"),
        "Kaltenhalt (Stun->Freeze conversion) must be excluded from stun"
    );
}

#[test]
fn synergy_h9_verified_first_ranking_and_gem_family_dedup() {
    let db = open_db();

    // Multi-mechanic overview under `--include-unverified` must put verified pairs first.
    let overview_unv = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: None,
            include_unverified: true,
            limit: 20,
        },
    )
    .expect("overview include_unverified");
    assert_eq!(overview_unv.pairs.len(), 20);
    assert!(
        overview_unv.pairs.iter().take(5).all(|p| p.verified),
        "top 5 overview pairs under --include-unverified must be verified, got: {:?}",
        overview_unv
            .pairs
            .iter()
            .take(5)
            .map(|p| (
                &p.mechanic,
                &p.enabler.name,
                &p.payoff.name,
                p.verified,
                p.score
            ))
            .collect::<Vec<_>>()
    );
    let mut saw_unverified = false;
    for p in &overview_unv.pairs {
        if !p.verified {
            saw_unverified = true;
        } else {
            assert!(
                !saw_unverified,
                "verified pair {} -> {} appeared after unverified pair",
                p.enabler.name, p.payoff.name
            );
        }
    }

    // Single-mechanic `--include-unverified` also preserves verified-first ordering.
    for mech in ["bleed", "armour-break", "poison", "freeze", "ignite"] {
        let rep = query_synergies(
            &db,
            &SynergyOptions {
                mechanic: Some(mech.to_string()),
                include_unverified: true,
                limit: 30,
            },
        )
        .expect("single mech unverified");
        let mut seen_unv = false;
        for p in &rep.pairs {
            if !p.verified {
                seen_unv = true;
            } else {
                assert!(
                    !seen_unv,
                    "{mech}: verified pair {} -> {} appeared after unverified pair",
                    p.enabler.name, p.payoff.name
                );
            }
        }
    }

    // Tiered `gem_family` supports must be deduplicated per partner (`Barbs I/II/III`, `Concoct I/II`).
    let thorns = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: Some("thorns".to_string()),
            include_unverified: false,
            limit: 25,
        },
    )
    .expect("thorns");
    let briar_barbs_count = thorns
        .pairs
        .iter()
        .filter(|p| p.enabler.name == "Briarpatch" && p.payoff.name.starts_with("Barbs"))
        .count();
    assert!(
        briar_barbs_count <= 1,
        "tiered Barbs I/II/III must deduplicate per partner, got {briar_barbs_count}"
    );

    let bleed = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: Some("bleed".to_string()),
            include_unverified: false,
            limit: 25,
        },
    )
    .expect("bleed");
    let bone_concoct_count = bleed
        .pairs
        .iter()
        .filter(|p| p.enabler.name == "Bone Blast" && p.payoff.name.starts_with("Concoct"))
        .count();
    assert!(
        bone_concoct_count <= 1,
        "tiered Concoct I/II must deduplicate per partner, got {bone_concoct_count}"
    );
}

#[test]
fn synergy_h10_extracts_overlay_body_and_raw_lines() {
    // 1. Direct DB test: an overlay unique storing only `raw` + `body` (without pre-synthesized
    //    `explicit_lines`) MUST still be extracted and paired by `query_synergies`.
    let dir = tempdir().expect("tempdir");
    let raw_db_path = dir.path().join("raw_overlay_test.db");
    {
        let mut db = IndexDb::create_fresh_for_ingest(&raw_db_path).expect("create temp db");
        let conn = db.connection_mut();
        conn.execute_batch(SCHEMA_TABLES_SQL).ok();
        conn.execute_batch(SCHEMA_INDEXES_SQL)
            .expect("create schema indexes");
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('schema_version', ?1)",
            [SCHEMA_VERSION],
        )
        .expect("insert schema_version");

        let unique_json = serde_json::json!({
            "_overlay": {
                "source_url": "https://poe2db.tw/us/Test_Dirk",
                "verified_on": "2026-12-12"
            },
            "base_name": "Glass Shank",
            "category": "dagger",
            "tags": ["dagger", "unique", "poison"],
            "body": "Increases Poison Magnitude by 25%",
            "raw": "Nightveil Dirk\nGlass Shank\nImplicits: 1\n+10 to Dexterity\n{tags:chaos}Adds 10 to 20 Chaos Damage\nEnemies Poisoned by you take 25% increased Chaos Damage\n"
        })
        .to_string();
        conn.execute(
            "INSERT INTO entities (kind, id, name, scope, json) VALUES ('unique', 'Nightveil Dirk, Glass Shank', 'Nightveil Dirk', '', ?1)",
            [&unique_json],
        )
        .expect("insert overlay unique");
        conn.execute(
            "INSERT INTO coverage (kind, id, scope, line, status) VALUES ('unique', 'Nightveil Dirk, Glass Shank', '', 'Enemies Poisoned by you take 25% increased Chaos Damage', 'full')",
            [],
        )
        .expect("insert unique cov");
        conn.execute(
            "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES ('unique', 'Nightveil Dirk, Glass Shank', '', 'Nightveil Dirk', 'dagger unique poison overlay', 'Increases Poison Magnitude by 25%\nEnemies Poisoned by you take 25% increased Chaos Damage')",
            [],
        )
        .expect("insert unique fts");

        let gem_json = serde_json::json!({
            "id": "Metadata/Items/Gems/SkillGemPoisonArrow",
            "name": "Poisonburst Arrow",
            "tags": ["attack", "projectile", "bow", "chaos"],
            "skill_types": ["Attack", "Projectile", "Bow", "Chaos"],
            "description": "Fires an arrow that hits and Poisons enemies.",
            "stat_sets": [{
                "label": "Poisonburst Arrow",
                "described_lines": ["60% chance to Poison on Hit"]
            }]
        })
        .to_string();
        conn.execute(
            "INSERT INTO entities (kind, id, name, scope, json) VALUES ('gem', 'Metadata/Items/Gems/SkillGemPoisonArrow', 'Poisonburst Arrow', '', ?1)",
            [&gem_json],
        )
        .expect("insert gem");
        conn.execute(
            "INSERT INTO coverage (kind, id, scope, line, status) VALUES ('gem', 'Metadata/Items/Gems/SkillGemPoisonArrow', '', '60% chance to Poison on Hit', 'full')",
            [],
        )
        .expect("insert gem cov");
        conn.execute(
            "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES ('gem', 'Metadata/Items/Gems/SkillGemPoisonArrow', '', 'Poisonburst Arrow', 'attack projectile bow chaos', 'Fires an arrow that hits and Poisons enemies.\n60% chance to Poison on Hit')",
            [],
        )
        .expect("insert gem fts");
    }

    let raw_db = IndexDb::open_readonly(&raw_db_path).expect("open raw overlay db");
    let raw_rep = query_synergies(
        &raw_db,
        &SynergyOptions {
            mechanic: Some("poison".to_string()),
            include_unverified: false,
            limit: 10,
        },
    )
    .expect("query raw overlay db");
    assert!(
        raw_rep
            .pairs
            .iter()
            .any(|p| p.enabler.name == "Poisonburst Arrow" && p.payoff.name == "Nightveil Dirk"),
        "expected raw/body overlay unique Nightveil Dirk to pair with Poisonburst Arrow, got {:?}",
        raw_rep
            .pairs
            .iter()
            .map(|p| (&p.enabler.name, &p.payoff.name, &p.payoff.matched_lines))
            .collect::<Vec<_>>()
    );
}

#[test]
fn radar_l1_sorts_local_hits_by_relevance_and_guards_cross_currency_rates() {
    let paths = common::workspace_paths();
    let db_path = ensure_index_db_path();

    // Exact support/ascendancy names must not be truncated away behind unrelated gem body hits.
    for (query, expected_kind, expected_name) in [
        ("Bloodlust", "support", "Bloodlust"),
        ("Infiltrator", "ascendancy", "Infiltrator"),
        ("Poison", "support", "Poison I"),
    ] {
        let rep = run_radar(
            &paths,
            &RadarOptions {
                league: DEFAULT_LEAGUE.to_string(),
                skill: Some(query.to_string()),
                offline: true,
                db_path: Some(db_path.to_path_buf()),
                ..Default::default()
            },
        )
        .expect("offline radar");
        assert!(
            rep.local_matches
                .skill_matches
                .iter()
                .any(|m| m.kind == expected_kind && m.name == expected_name),
            "query '{query}' should include {expected_kind}:{expected_name}, got {:?}",
            rep.local_matches
                .skill_matches
                .iter()
                .map(|m| (&m.kind, &m.name))
                .collect::<Vec<_>>()
        );
    }

    let bloodlust_rep = run_radar(
        &paths,
        &RadarOptions {
            league: DEFAULT_LEAGUE.to_string(),
            skill: Some("Bloodlust".to_string()),
            offline: true,
            db_path: Some(db_path.to_path_buf()),
            ..Default::default()
        },
    )
    .expect("offline radar Bloodlust");
    assert_eq!(
        bloodlust_rep.local_matches.skill_matches[0].name,
        "Bloodlust"
    );

    // Cross-currency exchange rate guard: Currency is divine-denominated, while UniqueArmour is
    // chaos-denominated; EconomySnapshot must keep divine primary and never overwrite divine rates.
    let currency: ExchangeOverviewPayload = serde_json::from_str(
        r#"{
            "core": {
                "primary": "divine",
                "secondary": "exalted",
                "rates": { "exalted": 60.57, "chaos": 18.31 },
                "items": []
            },
            "lines": [
                { "id": "exalted", "primaryValue": 0.01651, "volumePrimaryValue": 4977.0 }
            ],
            "items": [
                { "id": "exalted", "name": "Exalted Orb", "category": "Currency" }
            ]
        }"#,
    )
    .expect("parse currency");
    let unique_chaos: ExchangeOverviewPayload = serde_json::from_str(
        r#"{
            "core": {
                "primary": "chaos",
                "secondary": "divine",
                "rates": { "divine": 0.055, "exalted": 3.31 },
                "items": []
            },
            "lines": [
                { "id": "kaoms-heart", "primaryValue": 120.0, "volumePrimaryValue": 15.0 }
            ],
            "items": [
                { "id": "kaoms-heart", "name": "Kaom's Heart", "category": "UniqueArmour" }
            ]
        }"#,
    )
    .expect("parse unique_chaos");

    let mut map = BTreeMap::new();
    map.insert("Currency".to_string(), currency);
    map.insert("UniqueArmour".to_string(), unique_chaos);

    let econ = parse_exchange_overviews(&map, None, Some("Kaom's Heart"), "test");
    assert_eq!(econ.primary_currency, "divine");
    assert_eq!(econ.secondary_currency, "exalted");
    assert_eq!(econ.rates.get("exalted"), Some(&60.57));
    assert_eq!(econ.rates.get("chaos"), Some(&18.31));
    assert!(
        !econ.rates.contains_key("divine"),
        "chaos-denominated rates must not merge into divine-denominated EconomySnapshot.rates: {:?}",
        econ.rates
    );
    assert_eq!(econ.matched_items.len(), 1);
    assert_eq!(econ.matched_items[0].primary_currency, "chaos");
}

#[cfg(feature = "radar-live")]
#[test]
fn radar_live_http_500_degrades_and_queries_all_unique_categories() {
    use std::collections::BTreeSet;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    let paths = common::workspace_paths();
    let db_path = ensure_index_db_path();
    let dir = tempdir().expect("tempdir");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock HTTP listener");
    let addr = listener.local_addr().expect("local addr");
    let requested_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&requested_paths);

    // 1 build-index-state + Currency + LineageSupportGems + UncutGems + 5 Unique* categories = 9 requests.
    let expected_requests = 9usize;
    let handle = thread::spawn(move || {
        for _ in 0..expected_requests {
            let (mut stream, _) = listener.accept().expect("accept request");
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).expect("read HTTP request");
            let req = String::from_utf8_lossy(&buf[..n]);
            let req_path = req
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("")
                .to_string();
            recorded
                .lock()
                .expect("lock recorded")
                .push(req_path.clone());

            let (status_line, body) = if req_path.contains("build-index-state") {
                (
                    "200 OK",
                    r#"{"leagueBuilds":[{"leagueName":"Conquerors of Wraeclast","leagueUrl":"conquerorsofwraeclast","total":1000,"hardcore":false,"frozen":false,"statistics":[{"class":"Infiltrator","percentage":8.5,"trend":0.1}]}]}"#,
                )
            } else if req_path.contains("type=UniqueArmour") {
                ("500 Internal Server Error", r#"{"error":"upstream 500"}"#)
            } else if req_path.contains("type=Currency") {
                (
                    "200 OK",
                    r#"{"core":{"primary":"divine","secondary":"exalted","rates":{"exalted":60.0,"chaos":18.0},"items":[]},"lines":[{"id":"exalted","primaryValue":0.0167,"volumePrimaryValue":1000.0}],"items":[{"id":"exalted","name":"Exalted Orb","category":"Currency"}]}"#,
                )
            } else {
                (
                    "200 OK",
                    r#"{"core":{"primary":"divine","secondary":"exalted","rates":{},"items":[]},"lines":[],"items":[]}"#,
                )
            };

            let resp = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream
                .write_all(resp.as_bytes())
                .expect("write HTTP response");
            stream.flush().expect("flush");
        }
    });

    let report = run_radar(
        &paths,
        &RadarOptions {
            league: DEFAULT_LEAGUE.to_string(),
            skill: Some("Infiltrator".to_string()),
            unique: Some("Apron of Emiran".to_string()),
            offline: false,
            base_url: Some(format!("http://{addr}")),
            timeout_secs: 5,
            cache_dir: Some(dir.path().to_path_buf()),
            no_cache: true,
            snapshot: None,
            db_path: Some(db_path.to_path_buf()),
        },
    )
    .expect("mock HTTP radar run");

    handle.join().expect("join mock server");

    assert_eq!(
        report.status,
        RadarStatus::Degraded,
        "M8: partial HTTP 500 failure must degrade status instead of reporting Live; warnings={:?}",
        report.warnings
    );
    assert!(report.build_ladder.is_some());
    assert!(report.economy.is_some());
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("UniqueArmour") && w.contains("500")),
        "expected HTTP 500 warning for UniqueArmour, got {:?}",
        report.warnings
    );

    let paths_seen = requested_paths.lock().expect("lock recorded");
    let unique_cats_seen: BTreeSet<&str> = [
        "UniqueArmour",
        "UniqueWeapon",
        "UniqueAccessory",
        "UniqueFlask",
        "UniqueJewel",
    ]
    .into_iter()
    .filter(|cat| {
        paths_seen
            .iter()
            .any(|p| p.contains(&format!("type={cat}")))
    })
    .collect();
    assert_eq!(
        unique_cats_seen.len(),
        5,
        "M8: expected all 5 unique categories queried, saw paths: {:?}",
        *paths_seen
    );
}

#[test]
fn audit_poe2_1_0_mechanics_and_exact_armour_break_matching() {
    let db = open_db();
    for mech in ["deflection", "electrocute", "ward"] {
        let rep = query_synergies(
            &db,
            &SynergyOptions {
                mechanic: Some(mech.to_string()),
                include_unverified: true,
                limit: 10,
            },
        )
        .unwrap_or_else(|e| panic!("query {mech}: {e}"));
        assert_eq!(
            rep.resolved_saved_query.as_deref(),
            Some(mech),
            "expected saved mechanic '{mech}'"
        );
        assert!(
            !rep.enablers.is_empty() || !rep.payoffs.is_empty(),
            "expected PoE 2 1.0 entities for '{mech}'"
        );
    }

    let ab = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: Some("armour-break".to_string()),
            include_unverified: false,
            limit: 30,
        },
    )
    .expect("armour-break");
    for pair in &ab.pairs {
        for side in [&pair.enabler, &pair.payoff] {
            let joined = side.matched_lines.join(" ").to_ascii_lowercase();
            assert!(
                joined.contains("break") || joined.contains("broken"),
                "armour-break matched non-break line on {}: {:?}",
                side.name,
                side.matched_lines
            );
        }
    }
}

#[test]
fn synergy_excludes_ascendancy_start_and_handles_cov_backfill_without_flags() {
    let real_db = open_db();
    for start_id in ["74", "1583", "5162", "5852", "7120"] {
        let flags: i64 = real_db
            .connection()
            .query_row(
                "SELECT flags FROM entities WHERE kind = 'passive' AND scope = '' AND id = ?1",
                [start_id],
                |r| r.get(0),
            )
            .expect("query ascendancy start flags");
        assert_ne!(
            flags & ENTITY_FLAG_ASCENDANCY_START,
            0,
            "ascendancy start node {start_id} must carry ENTITY_FLAG_ASCENDANCY_START"
        );
    }

    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("cov_without_flags.db");
    {
        let db = IndexDb::create_fresh_for_ingest(&db_path).expect("create temp db");
        let c = db.connection();
        c.execute(
            "INSERT INTO meta (key, value) VALUES ('schema_version', ?1)",
            [SCHEMA_VERSION],
        )
        .expect("meta");
        c.execute_batch(
            "INSERT INTO entities (kind, id, name, scope, json, cov_full) VALUES \
             ('gem', 'g1', 'Ignite Bolt', '', '{\"id\":\"g1\",\"name\":\"Ignite Bolt\",\"tags\":[\"fire\"],\"skill_types\":[\"Spell\",\"Fire\"],\"stat_sets\":[{\"described_lines\":[\"100% chance to Ignite enemies\"]}]}', 1),\
             ('passive', '100', 'Scorching Notable', '', '{\"isNotable\":true,\"clean_stats\":[\"Enemies Ignited by you take 25% increased Fire Damage\"]}', 0),\
             ('passive', '74', 'Fake Asc Start', '', '{\"isAscendancyStart\":true,\"ascendancyId\":\"Monk3\",\"clean_stats\":[\"Enemies Ignited by you take 50% increased Fire Damage\"]}', 0);\
             INSERT INTO coverage (kind, id, scope, line, status) VALUES \
             ('gem', 'g1', '', '100% chance to Ignite enemies', 'full'),\
             ('passive', '100', '', 'Enemies Ignited by you take 25% increased Fire Damage', 'full'),\
             ('passive', '74', '', 'Enemies Ignited by you take 50% increased Fire Damage', 'full');\
             INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES \
             ('gem', 'g1', '', 'Ignite Bolt', 'fire', '100% chance to Ignite enemies'),\
             ('passive', '100', '', 'Scorching Notable', 'notable', 'Enemies Ignited by you take 25% increased Fire Damage'),\
             ('passive', '74', '', 'Fake Asc Start', 'ascendancy', 'Enemies Ignited by you take 50% increased Fire Damage');",
        )
        .expect("seed");
        c.execute_batch(SCHEMA_INDEXES_SQL).expect("indexes");
    }

    let ro = IndexDb::open_readonly(&db_path).expect("open ro");
    let rep = query_synergies(
        &ro,
        &SynergyOptions {
            mechanic: Some("ignite".to_string()),
            include_unverified: false,
            limit: 10,
        },
    )
    .expect("query ignite without flags");
    assert!(
        rep.pairs
            .iter()
            .any(|p| p.enabler.name == "Ignite Bolt" && p.payoff.name == "Scorching Notable"),
        "passives must not be dropped when cov_* is non-zero and flags are zero: {:?}",
        rep.pairs
    );
    assert!(
        !rep.payoffs.iter().any(|p| p.name == "Fake Asc Start"),
        "isAscendancyStart node must be excluded"
    );
    drop(ro);

    let rw = IndexDb::open_readwrite(&db_path).expect("open rw");
    rw.finalize_for_rename().expect("finalize");
    let ro2 = IndexDb::open_readonly(&db_path).expect("open ro2");
    let rep2 = query_synergies(
        &ro2,
        &SynergyOptions {
            mechanic: Some("ignite".to_string()),
            include_unverified: false,
            limit: 10,
        },
    )
    .expect("query ignite after finalize");
    assert!(
        rep2.pairs
            .iter()
            .any(|p| p.enabler.name == "Ignite Bolt" && p.payoff.name == "Scorching Notable"),
        "passives must resolve via materialized path after finalize_for_rename"
    );
    assert!(
        !rep2.payoffs.iter().any(|p| p.name == "Fake Asc Start"),
        "isAscendancyStart node must remain excluded in materialized path"
    );
}
