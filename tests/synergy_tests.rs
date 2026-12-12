use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use poe2lab::config::WorkspacePaths;
use poe2lab::db::{CoverageOverallStatus, IndexDb, default_db_path, summarize_coverage};
use poe2lab::ingest::{IngestOptions, run_ingest};
use poe2lab::synergy::radar::{DEFAULT_LEAGUE, RadarOptions, RadarReport, RadarStatus, run_radar};
use poe2lab::synergy::{
    SynergyEntity, SynergyOptions, SynergyReport, query_synergies, saved_mechanic_queries,
};
use tempfile::{TempDir, tempdir};

struct TestDbHandle {
    _temp_dir: Option<TempDir>,
    db_path: PathBuf,
}

static TEST_DB: OnceLock<TestDbHandle> = OnceLock::new();

fn workspace_paths() -> WorkspacePaths {
    WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("discover workspace root")
}

fn poe2lab_bin() -> &'static str {
    env!("CARGO_BIN_EXE_poe2lab")
}

fn ensure_index_db_path() -> &'static Path {
    TEST_DB
        .get_or_init(|| {
            let paths = workspace_paths();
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

    for (idx, pair) in report.pairs.iter().enumerate() {
        assert_eq!(pair.rank, idx + 1, "{context}: non-sequential rank");
        assert!(
            !(pair.enabler.kind == pair.payoff.kind
                && pair.enabler.id == pair.payoff.id
                && pair.enabler.scope == pair.payoff.scope),
            "{context}: entity paired with itself: {}:{}",
            pair.enabler.kind,
            pair.enabler.id
        );

        assert_entity_resolves_in_db(db, context, &pair.enabler);
        assert_entity_resolves_in_db(db, context, &pair.payoff);

        let both_full = pair.enabler.coverage_status == CoverageOverallStatus::Full
            && pair.payoff.coverage_status == CoverageOverallStatus::Full;
        assert_eq!(pair.verified, both_full, "{context}: verified flag mismatch");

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

    assert_eq!(ab1.pairs, ab2.pairs, "synergy ranking must be deterministic");
    assert!(!ab1.pairs.is_empty());
    assert!(
        ab1.pairs.iter().any(|p| {
            matches!(
                p.enabler.name.as_str(),
                "Armour Breaker" | "Armour Piercing Rounds" | "Uul-Netol's Embrace"
            ) && matches!(
                p.payoff.name.as_str(),
                "High Velocity Rounds" | "Exploit Weakness" | "Runeforged Blades"
            )
        }),
        "expected genuine verified PoE 2 Armour Break enabler->payoff pair"
    );

    // Freeze: self-mitigation passives like Chillproof must NOT appear, and The Three Dragons
    // should show its Lightning-to-Freeze enabler line rather than its "instead of Freeze" Cold line.
    let freeze = query_synergies(
        &db,
        &SynergyOptions {
            mechanic: Some("freeze".to_string()),
            include_unverified: false,
            limit: 20,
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
    if let Some(td_pair) = freeze
        .pairs
        .iter()
        .find(|p| p.enabler.name == "The Three Dragons")
    {
        assert!(
            td_pair
                .enabler
                .matched_lines
                .iter()
                .any(|l| l.contains("Lightning Damage") && l.contains("Freeze")),
            "The Three Dragons freeze line should match Lightning->Freeze, got {:?}",
            td_pair.enabler.matched_lines
        );
    }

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
            matches!(p.enabler.name.as_str(), "Rake" | "Bone Blast" | "Edyrn's Tusks" | "Bleed I")
                && matches!(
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

    let output = Command::new(poe2lab_bin())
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

    assert_eq!(cli_report.resolved_saved_query, expected.resolved_saved_query);
    assert_eq!(cli_report.total_pairs_found, expected.total_pairs_found);
    assert_eq!(cli_report.pairs, expected.pairs);
    assert_eq!(cli_report.filtered_unverified, expected.filtered_unverified);
}

// ---------------------------------------------------------------------------
// 4. Radar offline mode, snapshot parsing, and clean graceful degradation
// ---------------------------------------------------------------------------

#[test]
fn radar_offline_degrades_cleanly_and_cross_references_local_db() {
    let paths = workspace_paths();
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
    let cli_out = Command::new(poe2lab_bin())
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
    let paths = workspace_paths();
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
    let paths = workspace_paths();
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
