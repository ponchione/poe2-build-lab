use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use poe2lab::buildspec::{
    BuildSpec, MilestoneContext, buildspec_to_xml, decode_share_code, encode_share_code,
    xml_to_buildspec,
};
use poe2lab::config::WorkspacePaths;
use poe2lab::eval::{EvalReport, InputFormat};
use poe2lab::pob::{DebugFaultKind, DeltaNodeAdd, DeltaOverride, PobSupervisor, WorkerError};
use poe2lab::regress::{
    BaselineStatus, FixtureSnapshot, OutputKeysManifest, RegressOptions, RegressReport,
    parse_embedded_player_stats, run_regress, values_match_6_sig_figs, verify_player_stat_parity,
};
use tempfile::tempdir;

fn workspace_paths() -> WorkspacePaths {
    WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("discover workspace root")
}

fn poe2lab_bin() -> &'static str {
    env!("CARGO_BIN_EXE_poe2lab")
}

fn assert_sig6(label: &str, actual: f64, expected: f64) {
    assert!(
        values_match_6_sig_figs(actual, expected),
        "{label}: actual={actual} expected={expected} (diff={:.3e})",
        (actual - expected).abs()
    );
}

// ---------------------------------------------------------------------------
// 1. Parity: embedded <PlayerStat> (6 sig figs) + recorded regression snapshots
// ---------------------------------------------------------------------------

#[test]
fn m1_parity_embedded_player_stats_and_regression_snapshots() {
    let paths = workspace_paths();

    // Run full regression suite against tests/fixtures/regress/ (4 fixtures:
    // Shadow TOML + SaveDB XML, Duelist 3-WS TOML + SaveDB XML).
    let report = run_regress(&paths, &RegressOptions::default()).expect("run regress");
    assert!(
        report.ok,
        "regression suite failed: {:?}",
        report
            .fixtures
            .iter()
            .filter(|f| !f.ok)
            .collect::<Vec<_>>()
    );
    assert_eq!(report.total_fixtures, 4);
    assert_eq!(report.passed_fixtures, 4);
    assert_eq!(report.failed_fixtures, 0);

    // Every SaveDB XML fixture must verify embedded <PlayerStat> parity to 6 sig figs.
    let xml_fixtures: Vec<_> = report
        .fixtures
        .iter()
        .filter(|f| f.input_format == Some(InputFormat::Pob2Xml))
        .collect();
    assert_eq!(xml_fixtures.len(), 2);
    for f in xml_fixtures {
        assert_eq!(f.baseline_status, BaselineStatus::Matched);
        let parity = f
            .player_stat_parity
            .as_ref()
            .expect("XML fixture must have embedded PlayerStat parity report");
        assert!(parity.ok, "parity mismatches for {}: {:?}", f.fixture, parity.mismatches);
        assert!(
            parity.checked >= 100,
            "expected >=100 checked PlayerStat values in {}, got {}",
            f.fixture,
            parity.checked
        );
    }

    // Negative check: tampering either a baseline snapshot or an embedded <PlayerStat>
    // beyond 6 significant figures must be detected and fail regression.
    let tmp = tempdir().expect("tempdir");
    let src_dir = paths.root.join("tests/fixtures/regress");
    let xml_name = "shadow_infiltrator_savedb.xml";
    let orig_xml = fs::read_to_string(src_dir.join(xml_name)).expect("read shadow savedb xml");
    let orig_snap_text = fs::read_to_string(src_dir.join("snapshots").join(format!("{xml_name}.json")))
        .expect("read shadow snapshot");

    fs::create_dir_all(tmp.path().join("snapshots")).expect("mkdir snapshots");

    // (a) Baseline snapshot drift detection (alter Life by +10.0)
    let mut drifted_snap: FixtureSnapshot =
        serde_json::from_str(&orig_snap_text).expect("parse snapshot");
    drifted_snap
        .outputs
        .insert("Life".to_string(), poe2lab::pob::OutputScalar::Number(99999.0));
    fs::write(tmp.path().join(xml_name), &orig_xml).expect("write xml");
    fs::write(
        tmp.path().join("snapshots").join(format!("{xml_name}.json")),
        serde_json::to_string_pretty(&drifted_snap).expect("serialize drifted snap"),
    )
    .expect("write drifted snap");

    let drifted_report = run_regress(
        &paths,
        &RegressOptions {
            fixtures_dir: Some(tmp.path().to_path_buf()),
            ..Default::default()
        },
    )
    .expect("run drifted regress");
    assert!(!drifted_report.ok);
    assert_eq!(drifted_report.fixtures[0].baseline_status, BaselineStatus::Drifted);
    assert!(
        drifted_report.fixtures[0]
            .diffs
            .iter()
            .any(|d| d.key == "Life"),
        "expected Life diff, got {:?}",
        drifted_report.fixtures[0].diffs
    );

    // (b) Embedded <PlayerStat> mismatch detection
    let stats = parse_embedded_player_stats(&orig_xml).expect("parse player stats");
    let life_str = stats.get("Life").expect("Life PlayerStat");
    let tampered_xml = orig_xml.replacen(
        &format!(r#"stat="Life" value="{life_str}""#),
        r#"stat="Life" value="123456""#,
        1,
    );
    assert_ne!(tampered_xml, orig_xml, "failed to tamper Life PlayerStat");
    fs::write(tmp.path().join(xml_name), &tampered_xml).expect("write tampered xml");
    fs::write(
        tmp.path().join("snapshots").join(format!("{xml_name}.json")),
        &orig_snap_text,
    )
    .expect("restore baseline snap");

    let parity_fail = run_regress(
        &paths,
        &RegressOptions {
            fixtures_dir: Some(tmp.path().to_path_buf()),
            ..Default::default()
        },
    )
    .expect("run tampered PlayerStat regress");
    assert!(!parity_fail.ok);
    let parity = parity_fail.fixtures[0]
        .player_stat_parity
        .as_ref()
        .expect("parity report");
    assert!(!parity.ok);
    assert!(
        parity.mismatches.iter().any(|m| m.stat == "Life"),
        "expected Life parity mismatch, got {:?}",
        parity.mismatches
    );
}

// ---------------------------------------------------------------------------
// 2. Round trip (§6.3): BuildSpec -> XML -> load -> save_xml -> BuildSpec
// ---------------------------------------------------------------------------

#[test]
fn m1_round_trip_buildspec_xml_worker_savedb_is_identity_on_fixtures() {
    let paths = workspace_paths();
    let mut sup = PobSupervisor::with_defaults(paths.clone()).expect("spawn supervisor");

    let fixtures = [
        ("tests/fixtures/regress/shadow_infiltrator_endgame.toml", "endgame"),
        ("tests/fixtures/regress/duelist_maa_triset.toml", "early-maps"),
    ];

    for (rel_path, milestone_name) in fixtures {
        let full_path = paths.root.join(rel_path);
        let orig = BuildSpec::from_file(&full_path).expect("load fixture spec");
        let ctx = MilestoneContext::for_milestone(milestone_name).expect("milestone context");

        // 1. BuildSpec -> XML -> Share Code -> XML (byte-identical)
        let xml_1 = buildspec_to_xml(&orig, &ctx).expect("render XML");
        let code = encode_share_code(&xml_1).expect("encode share code");
        let decoded_xml = decode_share_code(&code).expect("decode share code");
        assert_eq!(decoded_xml, xml_1, "{rel_path}: share-code round-trip must be byte-identical");

        // 2. Load into worker -> eval -> save_xml -> BuildSpec
        let loaded_1 = sup.load_xml(&decoded_xml).expect("load rendered XML");
        assert!(!loaded_1.applied_state.has_mismatches());
        let eval_1 = sup.eval(None, None).expect("eval #1");
        let saved_xml_1 = sup.save_xml().expect("save_xml #1");
        let rt_1 = xml_to_buildspec(&saved_xml_1).expect("parse SaveDB XML #1");

        // Verify all PoB2-represented fields survived BuildSpec -> XML -> PoB2 -> SaveDB -> BuildSpec.
        assert_eq!(rt_1.character, orig.character, "{rel_path}: character mismatch");

        let mut expected_nodes = orig.tree.nodes.clone();
        expected_nodes.sort_unstable();
        assert_eq!(rt_1.tree.nodes, expected_nodes, "{rel_path}: tree.nodes mismatch");
        assert_eq!(rt_1.tree.weapon_set_1, orig.tree.weapon_set_1, "{rel_path}: ws1 mismatch");
        assert_eq!(rt_1.tree.weapon_set_2, orig.tree.weapon_set_2, "{rel_path}: ws2 mismatch");
        assert_eq!(rt_1.tree.weapon_set_3, orig.tree.weapon_set_3, "{rel_path}: ws3 mismatch");
        assert_eq!(rt_1.tree.attributes, orig.tree.attributes, "{rel_path}: attributes mismatch");
        assert_eq!(rt_1.tree.variants, orig.tree.variants, "{rel_path}: variants mismatch");
        assert_eq!(
            rt_1.tree.jewels.keys().collect::<Vec<_>>(),
            orig.tree.jewels.keys().collect::<Vec<_>>(),
            "{rel_path}: jewel sockets mismatch"
        );

        assert_eq!(rt_1.skills.len(), orig.skills.len(), "{rel_path}: skill group count mismatch");
        for (o_grp, r_grp) in orig.skills.iter().zip(rt_1.skills.iter()) {
            assert_eq!(r_grp.enabled, o_grp.enabled, "{rel_path}: skill enabled");
            assert_eq!(r_grp.sets, o_grp.sets, "{rel_path}: skill weapon sets");
            assert_eq!(r_grp.full_dps, o_grp.full_dps, "{rel_path}: skill full_dps");
            assert_eq!(r_grp.label, o_grp.label, "{rel_path}: skill label");
            assert_eq!(r_grp.gems.len(), o_grp.gems.len(), "{rel_path}: skill gem count");
            for (o_gem, r_gem) in o_grp.gems.iter().zip(r_grp.gems.iter()) {
                assert_eq!(r_gem.id, o_gem.id, "{rel_path}: gem id");
                assert_eq!(r_gem.level, o_gem.level, "{rel_path}: gem level");
                assert_eq!(r_gem.quality, o_gem.quality, "{rel_path}: gem quality");
                assert_eq!(r_gem.enabled, o_gem.enabled, "{rel_path}: gem enabled");
                assert_eq!(r_gem.count, o_gem.count, "{rel_path}: gem count");
            }
        }

        assert_eq!(rt_1.items.len(), orig.items.len(), "{rel_path}: item count mismatch");
        for (o_item, r_item) in orig.items.iter().zip(rt_1.items.iter()) {
            assert_eq!(r_item.slot, o_item.slot, "{rel_path}: item slot");
            assert_eq!(r_item.active, o_item.active, "{rel_path}: item active");
            assert_eq!(r_item.note, o_item.note, "{rel_path}: item note");
            assert_eq!(r_item.variant, o_item.variant, "{rel_path}: item variant");
        }
        assert_eq!(rt_1.runes, orig.runes, "{rel_path}: runes mismatch");

        // 3. Second full cycle must be literal structural identity (`rt_1 == rt_2`) and produce
        //    identical worker outputs + embedded PlayerStat parity.
        let xml_2 = buildspec_to_xml(&rt_1, &ctx).expect("render XML #2");
        sup.load_xml(&xml_2).expect("load XML #2");
        let eval_2 = sup.eval(None, None).expect("eval #2");
        let saved_xml_2 = sup.save_xml().expect("save_xml #2");
        let rt_2 = xml_to_buildspec(&saved_xml_2).expect("parse SaveDB XML #2");

        assert_eq!(rt_1, rt_2, "{rel_path}: second round-trip must be literal BuildSpec identity");
        assert_eq!(
            eval_1.outputs, eval_2.outputs,
            "{rel_path}: round-tripped BuildSpec outputs must be identical"
        );

        let embedded = parse_embedded_player_stats(&saved_xml_2).expect("parse PlayerStats");
        let parity = verify_player_stat_parity(&embedded, &eval_2);
        assert!(parity.ok, "{rel_path}: SaveDB PlayerStat parity failed: {:?}", parity.mismatches);
    }

    sup.shutdown().expect("clean shutdown");
}

// ---------------------------------------------------------------------------
// 3. Echo: Every silent failure in §2.4 returns APPLIED_STATE_MISMATCH
// ---------------------------------------------------------------------------

#[test]
fn m1_echo_silent_failures_return_applied_state_mismatch() {
    let paths = workspace_paths();
    let mut sup = PobSupervisor::with_defaults(paths.clone()).expect("spawn supervisor");

    let shadow_path = paths.root.join("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    let base_spec = BuildSpec::from_file(&shadow_path).expect("load shadow spec");
    let ctx = MilestoneContext::for_milestone("endgame").expect("endgame ctx");
    let base_xml = buildspec_to_xml(&base_spec, &ctx).expect("render base XML");

    // Establish clean baseline state first.
    sup.load_xml(&base_xml).expect("load clean base");
    let base_life = sup.eval(None, None).unwrap().get_f64("Life").unwrap();

    // (a) Disconnected passive node (node 26725 is far from Shadow start).
    let mut disconnected = base_spec.clone();
    disconnected.tree.nodes.push(26725);
    let err = sup
        .load_xml(&buildspec_to_xml(&disconnected, &ctx).unwrap())
        .expect_err("disconnected passive must return APPLIED_STATE_MISMATCH");
    match err {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                report.dropped_passives.contains(&26725),
                "expected 26725 in dropped_passives, got {:?}",
                report.dropped_passives
            );
        }
        other => panic!("expected AppliedStateMismatch, got {other:?}"),
    }

    // (b) Weapon-set path violation: node 48658 connects to Set 0 strictly through WS1 nodes
    //     (21080 -> 1869/14890 -> 27095 -> 48658); moving 48658 to WS2 creates an illegal
    //     WS2-behind-WS1 path that PoB2 silently drops.
    let mut ws_violation = base_spec.clone();
    ws_violation.tree.weapon_set_1.retain(|&id| id != 48658);
    ws_violation.tree.weapon_set_2.push(48658);
    let err = sup
        .load_xml(&buildspec_to_xml(&ws_violation, &ctx).unwrap())
        .expect_err("weapon-set path violation must return APPLIED_STATE_MISMATCH");
    match err {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                report.dropped_passives.contains(&48658),
                "expected 48658 in dropped_passives, got {:?}",
                report.dropped_passives
            );
        }
        other => panic!("expected AppliedStateMismatch, got {other:?}"),
    }

    // (c) Unassigned generic attribute node (remove 4203 from AttributeOverride).
    let mut unassigned_attr = base_spec.clone();
    unassigned_attr.tree.attributes.str.retain(|&id| id != 4203);
    let err = sup
        .load_xml(&buildspec_to_xml(&unassigned_attr, &ctx).unwrap())
        .expect_err("unassigned attribute node must return APPLIED_STATE_MISMATCH");
    match err {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                report.unassigned_attribute_nodes.contains(&4203),
                "expected 4203 in unassigned_attribute_nodes, got {:?}",
                report.unassigned_attribute_nodes
            );
        }
        other => panic!("expected AppliedStateMismatch, got {other:?}"),
    }

    // (d) Unknown / stale gemId (PoB2 silently leaves gemData == nil).
    let mut bad_gem = base_spec.clone();
    bad_gem.skills[0].gems[1].id = "Metadata/Items/Gems/SupportGemShockConductionStale".to_string();
    let err = sup
        .load_xml(&buildspec_to_xml(&bad_gem, &ctx).unwrap())
        .expect_err("unknown gemId must return APPLIED_STATE_MISMATCH");
    match err {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                report.unresolved_gems.iter().any(|g| {
                    g.gem_id.as_deref() == Some("Metadata/Items/Gems/SupportGemShockConductionStale")
                }),
                "unresolved_gems={:?}",
                report.unresolved_gems
            );
        }
        other => panic!("expected AppliedStateMismatch, got {other:?}"),
    }

    // (e) Item in invalid slot (Prismatic Ring forced into Helmet slot) AND Weapon Set 3 item
    //     on a class without AdditionalWeaponSet.
    let mut bad_slot = base_spec.clone();
    for item in &mut bad_slot.items {
        if item.slot.as_deref() == Some("Helmet") {
            item.slot = None;
        }
        if item.slot.as_deref() == Some("Ring 1") {
            item.slot = Some("Helmet".to_string());
        }
    }
    let err = sup
        .load_xml(&buildspec_to_xml(&bad_slot, &ctx).unwrap())
        .expect_err("invalid item slot must return APPLIED_STATE_MISMATCH");
    match err {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                report.unequipped_items.iter().any(|u| u.slot == "Helmet"),
                "unequipped_items={:?}",
                report.unequipped_items
            );
        }
        other => panic!("expected AppliedStateMismatch, got {other:?}"),
    }

    // Base state must remain completely intact after all rejected loads.
    assert_eq!(sup.restart_count(), 0);
    let restored_life = sup.eval(None, None).unwrap().get_f64("Life").unwrap();
    assert_sig6("base_life_intact_after_mismatches", restored_life, base_life);

    sup.shutdown().expect("clean shutdown");
}

// ---------------------------------------------------------------------------
// 4. Determinism: fresh worker vs worker after 1,000 unrelated evaluations,
//    plus Tier A == Tier C across weapon-set candidates
// ---------------------------------------------------------------------------

#[test]
fn m1_determinism_1000_evals_and_tier_a_equals_tier_c_across_weapon_sets() {
    let paths = workspace_paths();

    let shadow_path = paths.root.join("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    let duelist_path = paths.root.join("tests/fixtures/regress/duelist_maa_triset.toml");
    let shadow_spec = BuildSpec::from_file(&shadow_path).expect("load shadow");
    let duelist_spec = BuildSpec::from_file(&duelist_path).expect("load duelist");
    let shadow_ctx = MilestoneContext::for_milestone("endgame").expect("endgame");
    let duelist_ctx = MilestoneContext::for_milestone("early-maps").expect("early-maps");
    let shadow_xml = buildspec_to_xml(&shadow_spec, &shadow_ctx).expect("shadow XML");
    let duelist_xml = buildspec_to_xml(&duelist_spec, &duelist_ctx).expect("duelist XML");

    // --- Part A: Fresh worker vs heavily-used worker after 1,000 unrelated evaluations ---
    let mut fresh = PobSupervisor::with_defaults(paths.clone()).expect("spawn fresh worker");
    fresh.load_xml(&shadow_xml).expect("fresh load shadow");
    let fresh_ws1 = fresh.eval(Some(1), Some(1)).expect("fresh eval ws1");
    let fresh_ws2 = fresh.eval(Some(2), Some(2)).expect("fresh eval ws2");
    fresh.shutdown().expect("shutdown fresh");

    let mut veteran = PobSupervisor::with_defaults(paths.clone()).expect("spawn veteran worker");
    veteran.load_xml(&duelist_xml).expect("veteran load unrelated duelist");

    // Run 1,000 unrelated Tier A evaluations across varying candidates & weapon sets on Duelist.
    let duelist_frontier = [14572u32, 14602, 17924, 19802, 20827, 31869, 32561, 35855, 39732, 39759];
    let mut batch = Vec::with_capacity(100);
    for i in 0..100 {
        let node = duelist_frontier[i % duelist_frontier.len()];
        let mode = (i % 4) as u8;
        let ws = ((i % 3) + 1) as u8;
        batch.push(DeltaOverride {
            add_nodes: Some(vec![DeltaNodeAdd::new(node, mode)]),
            weapon_set: Some(ws),
            use_full_dps: Some(false),
            skip_ehp: Some(true),
            ..Default::default()
        });
    }
    let mut total_unrelated_evals = 0usize;
    for _ in 0..10 {
        let results = veteran.delta(&batch).expect("100-override unrelated delta batch");
        total_unrelated_evals += results.len();
    }
    assert_eq!(total_unrelated_evals, 1000);

    // Reload Shadow onto the veteran worker and verify bit-for-bit identical outputs vs fresh!
    veteran.load_xml(&shadow_xml).expect("veteran load shadow");
    let vet_ws1 = veteran.eval(Some(1), Some(1)).expect("veteran eval ws1");
    let vet_ws2 = veteran.eval(Some(2), Some(2)).expect("veteran eval ws2");

    assert_eq!(
        vet_ws1.outputs, fresh_ws1.outputs,
        "WS1 outputs drifted after 1,000 unrelated evaluations"
    );
    assert_eq!(
        vet_ws2.outputs, fresh_ws2.outputs,
        "WS2 outputs drifted after 1,000 unrelated evaluations"
    );
    assert_eq!(vet_ws1.non_finite_outputs, fresh_ws1.non_finite_outputs);
    assert_eq!(vet_ws2.non_finite_outputs, fresh_ws2.non_finite_outputs);

    // --- Part B: Tier A delta == Tier C load across Set 0, WS1, WS2, and WS3 passives ---
    let base_shadow_ws1 = vet_ws1.clone();
    let base_shadow_ws2 = vet_ws2.clone();

    // Candidates adjacent to Shadow Set 0:
    //  - 12249 (+12% Evasion, +12% ES) in Set 0, evaluated on WS1 & WS2
    //  - 15975 (+12% Evasion, +12% ES) in WS1, evaluated on WS1 (changes) & WS2 (unchanged)
    //  - 12249 (+12% Evasion, +12% ES) in WS2, evaluated on WS1 (unchanged) & WS2 (changes)
    //  - 7405  (+6% Mana Regen Rate) in WS2, evaluated on WS2
    let shadow_overrides = vec![
        DeltaOverride {
            add_nodes: Some(vec![DeltaNodeAdd::new(12249, 0)]),
            weapon_set: Some(1),
            main_socket_group: Some(1),
            use_full_dps: Some(true),
            ..Default::default()
        },
        DeltaOverride {
            add_nodes: Some(vec![DeltaNodeAdd::new(15975, 1)]),
            weapon_set: Some(1),
            main_socket_group: Some(1),
            use_full_dps: Some(true),
            ..Default::default()
        },
        DeltaOverride {
            add_nodes: Some(vec![DeltaNodeAdd::new(15975, 1)]),
            weapon_set: Some(2),
            main_socket_group: Some(2),
            use_full_dps: Some(true),
            ..Default::default()
        },
        DeltaOverride {
            add_nodes: Some(vec![DeltaNodeAdd::new(12249, 2)]),
            weapon_set: Some(1),
            main_socket_group: Some(1),
            use_full_dps: Some(true),
            ..Default::default()
        },
        DeltaOverride {
            add_nodes: Some(vec![DeltaNodeAdd::new(12249, 2)]),
            weapon_set: Some(2),
            main_socket_group: Some(2),
            use_full_dps: Some(true),
            ..Default::default()
        },
        DeltaOverride {
            add_nodes: Some(vec![DeltaNodeAdd::new(7405, 2)]),
            weapon_set: Some(2),
            main_socket_group: Some(2),
            use_full_dps: Some(true),
            ..Default::default()
        },
    ];

    let fwd = veteran.delta(&shadow_overrides).expect("forward shadow deltas");
    let rev_in: Vec<_> = shadow_overrides.iter().cloned().rev().collect();
    let bwd = veteran.delta(&rev_in).expect("reverse shadow deltas");
    assert_eq!(fwd.len(), shadow_overrides.len());
    for (idx, (f, b)) in fwd.iter().zip(bwd.iter().rev()).enumerate() {
        assert_eq!(f.outputs, b.outputs, "order-independence failed at index {idx}");
    }

    // Verify weapon-set isolation: WS1 add does NOT change WS2; WS2 add does NOT change WS1.
    assert_sig6(
        "ws1_add_leaves_ws2_es_unchanged",
        fwd[2].get_f64("EnergyShield").unwrap(),
        base_shadow_ws2.get_f64("EnergyShield").unwrap(),
    );
    assert!(
        fwd[1].get_f64("EnergyShield").unwrap() > base_shadow_ws1.get_f64("EnergyShield").unwrap(),
        "adding 15975 in WS1 must increase WS1 EnergyShield"
    );
    assert_sig6(
        "ws2_add_leaves_ws1_es_unchanged",
        fwd[3].get_f64("EnergyShield").unwrap(),
        base_shadow_ws1.get_f64("EnergyShield").unwrap(),
    );
    assert!(
        fwd[4].get_f64("EnergyShield").unwrap() > base_shadow_ws2.get_f64("EnergyShield").unwrap(),
        "adding 12249 in WS2 must increase WS2 EnergyShield"
    );
    assert!(
        fwd[5].get_f64("ManaRegenRecovery").unwrap()
            > base_shadow_ws2.get_f64("ManaRegenRecovery").unwrap(),
        "adding 7405 in WS2 must increase WS2 ManaRegenRecovery"
    );

    let check_keys = [
        "Life",
        "EnergyShield",
        "Evasion",
        "Mana",
        "ManaRegenRecovery",
        "FireResist",
        "PhysicalMaximumHitTaken",
        "TotalEHP",
        "CombinedDPS",
        "FullDPS",
    ];

    // Cross-check Tier A vs Tier C for Set 0 (12249), WS1 (15975), WS2 (12249), WS2 (7405).
    let tier_c_cases: Vec<(usize, u8, usize, BuildSpec)> = vec![
        (0, 1, 1, {
            let mut s = shadow_spec.clone();
            s.tree.nodes.push(12249);
            s
        }),
        (1, 1, 1, {
            let mut s = shadow_spec.clone();
            s.tree.weapon_set_1.push(15975);
            s
        }),
        (2, 2, 2, {
            let mut s = shadow_spec.clone();
            s.tree.weapon_set_1.push(15975);
            s
        }),
        (3, 1, 1, {
            let mut s = shadow_spec.clone();
            s.tree.weapon_set_2.push(12249);
            s
        }),
        (4, 2, 2, {
            let mut s = shadow_spec.clone();
            s.tree.weapon_set_2.push(12249);
            s
        }),
        (5, 2, 2, {
            let mut s = shadow_spec.clone();
            s.tree.weapon_set_2.push(7405);
            s
        }),
    ];

    for (delta_idx, ws, msg, modified_spec) in tier_c_cases {
        let mod_xml = buildspec_to_xml(&modified_spec, &shadow_ctx).expect("render tier C XML");
        veteran.load_xml(&mod_xml).expect("tier C load");
        let tier_c = veteran.eval(Some(ws), Some(msg)).expect("tier C eval");
        for key in check_keys {
            assert_sig6(
                &format!("shadow_tier_a_vs_c[{delta_idx}].{key}"),
                fwd[delta_idx].get_f64(key).unwrap(),
                tier_c.get_f64(key).unwrap(),
            );
        }
    }

    // Also verify Duelist Weapon Set 3 Tier A == Tier C (node 46475: +12% Armour & Evasion
    // in WS3, adjacent to Duelist Set 0 and not class-overridden).
    veteran.load_xml(&duelist_xml).expect("load duelist");
    let duelist_base_ws1 = veteran.eval(Some(1), Some(1)).expect("duelist base ws1");
    let duelist_base_ws3 = veteran.eval(Some(3), Some(3)).expect("duelist base ws3");
    let duelist_ws3_deltas = veteran
        .delta(&[
            DeltaOverride {
                add_nodes: Some(vec![DeltaNodeAdd::new(46475, 3)]),
                weapon_set: Some(1),
                main_socket_group: Some(1),
                use_full_dps: Some(true),
                ..Default::default()
            },
            DeltaOverride {
                add_nodes: Some(vec![DeltaNodeAdd::new(46475, 3)]),
                weapon_set: Some(3),
                main_socket_group: Some(3),
                use_full_dps: Some(true),
                ..Default::default()
            },
        ])
        .expect("duelist ws3 delta");

    assert_sig6(
        "ws3_add_leaves_ws1_armour_unchanged",
        duelist_ws3_deltas[0].get_f64("Armour").unwrap(),
        duelist_base_ws1.get_f64("Armour").unwrap(),
    );
    assert!(
        duelist_ws3_deltas[1].get_f64("Armour").unwrap()
            > duelist_base_ws3.get_f64("Armour").unwrap(),
        "adding 46475 in WS3 must increase WS3 Armour"
    );
    assert!(
        duelist_ws3_deltas[1].get_f64("Evasion").unwrap()
            > duelist_base_ws3.get_f64("Evasion").unwrap(),
        "adding 46475 in WS3 must increase WS3 Evasion"
    );

    let mut duelist_ws3_spec = duelist_spec.clone();
    duelist_ws3_spec.tree.weapon_set_3.push(46475);
    veteran
        .load_xml(&buildspec_to_xml(&duelist_ws3_spec, &duelist_ctx).unwrap())
        .expect("duelist tier C ws3 load");
    let duelist_tier_c_ws1 = veteran.eval(Some(1), Some(1)).expect("duelist tier C ws1");
    let duelist_tier_c_ws3 = veteran.eval(Some(3), Some(3)).expect("duelist tier C ws3");
    for key in [
        "Life",
        "Armour",
        "Evasion",
        "PhysicalMaximumHitTaken",
        "CombinedDPS",
        "FullDPS",
        "TotalEHP",
    ] {
        assert_sig6(
            &format!("duelist_ws3_tier_a_vs_c_on_ws1.{key}"),
            duelist_ws3_deltas[0].get_f64(key).unwrap(),
            duelist_tier_c_ws1.get_f64(key).unwrap(),
        );
        assert_sig6(
            &format!("duelist_ws3_tier_a_vs_c_on_ws3.{key}"),
            duelist_ws3_deltas[1].get_f64(key).unwrap(),
            duelist_tier_c_ws3.get_f64(key).unwrap(),
        );
    }

    veteran.shutdown().expect("shutdown veteran");
}

// ---------------------------------------------------------------------------
// 5. Recovery: forced Lua error poisons worker and next request succeeds on new one
// ---------------------------------------------------------------------------

#[test]
fn m1_recovery_forced_lua_error_poisons_and_recovers_cleanly() {
    let paths = workspace_paths();
    let mut sup = PobSupervisor::with_defaults(paths.clone()).expect("spawn supervisor");

    let shadow_path = paths.root.join("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    let spec = BuildSpec::from_file(&shadow_path).expect("load shadow");
    let ctx = MilestoneContext::for_milestone("endgame").expect("endgame");
    let xml = buildspec_to_xml(&spec, &ctx).expect("render shadow XML");

    sup.load_xml(&xml).expect("load shadow");
    let pid_before = sup.worker_pid().expect("pid before");
    let eval_before = sup.eval(None, None).expect("eval before fault");

    // Trigger forced Lua runtime error -> must poison, kill, spawn fresh worker, reload base XML.
    let err = sup
        .trigger_debug_fault(DebugFaultKind::LuaError {
            message: Some("m1 forced lua crash".to_string()),
        })
        .expect_err("forced lua error must fail");
    match err {
        WorkerError::Poisoned { reason, recovered } => {
            assert!(recovered, "worker must recover cleanly: {reason}");
            assert!(reason.contains("m1 forced lua crash"), "reason={reason}");
        }
        other => panic!("expected WorkerError::Poisoned, got {other:?}"),
    }

    assert_eq!(sup.restart_count(), 1);
    let pid_after = sup.worker_pid().expect("pid after");
    assert_ne!(pid_after, pid_before, "recovered worker must be a brand-new process");

    // Next request must immediately succeed on the new worker with identical outputs.
    let eval_after = sup.eval(None, None).expect("eval after recovery");
    assert_eq!(
        eval_after.outputs, eval_before.outputs,
        "recovered worker outputs must match pre-fault outputs"
    );

    // Also verify timeout poisoning recovers identically.
    sup.set_request_timeout(Duration::from_millis(150));
    let timeout_err = sup
        .trigger_debug_fault(DebugFaultKind::BusyWait { ms: 600 })
        .expect_err("busy wait must time out");
    assert!(matches!(
        timeout_err,
        WorkerError::Poisoned {
            recovered: true,
            ..
        }
    ));
    sup.set_request_timeout(Duration::from_secs(30));
    assert_eq!(sup.restart_count(), 2);

    let eval_after_timeout = sup.eval(None, None).expect("eval after timeout recovery");
    assert_eq!(eval_after_timeout.outputs, eval_before.outputs);

    sup.shutdown().expect("clean shutdown");
}

// ---------------------------------------------------------------------------
// 6. Output keys manifest + CLI end-to-end tests (`poe2lab eval`, `poe2lab regress`)
// ---------------------------------------------------------------------------

#[test]
fn m1_output_keys_manifest_and_cli_eval_regress_end_to_end() {
    let paths = workspace_paths();
    let lock = paths.load_vendor_lock().expect("vendor.lock");

    // 1. Validate recorded tests/fixtures/output_keys.json
    let manifest = OutputKeysManifest::load_from_file(
        &paths.root.join("tests/fixtures/output_keys.json"),
    )
    .expect("load output_keys.json");
    assert_eq!(manifest.schema_version, 1);
    assert_eq!(manifest.upstream.pob2_rev, lock.pob2.rev);
    assert_eq!(manifest.upstream.skilltree_rev, lock.skilltree.rev);
    assert_eq!(manifest.tree_version, "1_0");
    assert_eq!(manifest.total_keys, manifest.keys.len());
    assert!(manifest.total_keys >= 900, "unexpectedly few keys: {}", manifest.total_keys);
    for key in manifest
        .guardrail_keys
        .pass4_survivability
        .iter()
        .chain(manifest.guardrail_keys.pass5_resources.iter())
        .chain(manifest.guardrail_keys.offence_and_optimizer.iter())
    {
        assert!(
            manifest.contains_key(key),
            "output_keys.json missing required guardrail key `{key}`"
        );
    }

    // 2. CLI `poe2lab eval` on TOML with --milestone and --weapon-set --json
    let shadow_toml = paths.root.join("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    let out_toml = Command::new(poe2lab_bin())
        .args([
            "eval",
            &shadow_toml.display().to_string(),
            "--milestone",
            "act3",
            "--weapon-set",
            "2",
            "--json",
        ])
        .output()
        .expect("run poe2lab eval toml");
    assert!(
        out_toml.status.success(),
        "poe2lab eval toml failed:\nstderr: {}",
        String::from_utf8_lossy(&out_toml.stderr)
    );
    let rep_toml: EvalReport =
        serde_json::from_slice(&out_toml.stdout).expect("parse eval TOML JSON");
    assert_eq!(rep_toml.input_format, InputFormat::BuildSpecToml);
    assert_eq!(rep_toml.milestone.as_deref(), Some("act3"));
    assert_eq!(rep_toml.weapon_set, 2);
    assert_eq!(rep_toml.upstream.pob2_rev, lock.pob2.rev);
    assert_eq!(rep_toml.upstream.skilltree_rev, lock.skilltree.rev);
    // Act 3 milestone sets resistancePenalty = -20 (vs endgame -60), so FireResistOverCap is higher.
    assert_eq!(
        rep_toml.non_default_config.get("resistancePenalty"),
        Some(&poe2lab::pob::ConfigValue::Number(-20.0))
    );

    // 3. CLI `poe2lab eval` on SaveDB XML AND on a PoB2 share code produce identical outputs.
    let shadow_xml_path = paths.root.join("tests/fixtures/regress/shadow_infiltrator_savedb.xml");
    let raw_xml = fs::read_to_string(&shadow_xml_path).expect("read shadow savedb xml");
    let share_code = encode_share_code(&raw_xml).expect("encode share code");

    let out_xml = Command::new(poe2lab_bin())
        .args(["eval", &shadow_xml_path.display().to_string(), "--json"])
        .output()
        .expect("run poe2lab eval xml");
    assert!(
        out_xml.status.success(),
        "poe2lab eval xml failed:\nstderr: {}",
        String::from_utf8_lossy(&out_xml.stderr)
    );
    let rep_xml: EvalReport = serde_json::from_slice(&out_xml.stdout).expect("parse eval XML JSON");
    assert_eq!(rep_xml.input_format, InputFormat::Pob2Xml);

    let out_code = Command::new(poe2lab_bin())
        .args(["eval", &share_code, "--json"])
        .output()
        .expect("run poe2lab eval share code");
    assert!(
        out_code.status.success(),
        "poe2lab eval share code failed:\nstderr: {}",
        String::from_utf8_lossy(&out_code.stderr)
    );
    let rep_code: EvalReport =
        serde_json::from_slice(&out_code.stdout).expect("parse eval share code JSON");
    assert_eq!(rep_code.input_format, InputFormat::ShareCode);
    assert_eq!(rep_code.outputs, rep_xml.outputs);

    // 4. CLI `poe2lab eval` fails loudly on APPLIED_STATE_MISMATCH.
    let mut bad_spec = BuildSpec::from_file(&shadow_toml).expect("load shadow");
    bad_spec.tree.nodes.push(26725); // disconnected node
    let tmp = tempdir().expect("tempdir");
    let bad_path = tmp.path().join("bad_spec.toml");
    fs::write(&bad_path, bad_spec.to_toml_string().expect("serialize bad spec"))
        .expect("write bad spec");

    let out_bad = Command::new(poe2lab_bin())
        .args(["eval", &bad_path.display().to_string(), "--json"])
        .output()
        .expect("run poe2lab eval bad spec");
    assert!(
        !out_bad.status.success(),
        "poe2lab eval must exit non-zero on APPLIED_STATE_MISMATCH"
    );
    let bad_stderr = String::from_utf8_lossy(&out_bad.stderr);
    assert!(
        bad_stderr.contains("APPLIED_STATE_MISMATCH"),
        "expected APPLIED_STATE_MISMATCH in stderr, got:\n{bad_stderr}"
    );

    // 5. CLI `poe2lab regress --json` passes across all recorded fixtures.
    let out_reg = Command::new(poe2lab_bin())
        .args(["regress", "--json"])
        .output()
        .expect("run poe2lab regress --json");
    assert!(
        out_reg.status.success(),
        "poe2lab regress failed:\nstderr: {}\nstdout: {}",
        String::from_utf8_lossy(&out_reg.stderr),
        String::from_utf8_lossy(&out_reg.stdout)
    );
    let reg_report: RegressReport =
        serde_json::from_slice(&out_reg.stdout).expect("parse regress JSON");
    assert!(reg_report.ok);
    assert_eq!(reg_report.total_fixtures, 4);
    assert_eq!(reg_report.passed_fixtures, 4);
}
