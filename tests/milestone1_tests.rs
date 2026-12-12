use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use poe2lab::buildspec::{
    BuildSpec, MilestoneContext, buildspec_to_xml, decode_share_code, encode_share_code,
    xml_to_buildspec,
};
use poe2lab::config::WorkspacePaths;
use poe2lab::eval::{
    EvalOptions, EvalReport, InputFormat, evaluate_with_supervisor,
    resolve_build_input_in_workspace,
};
use poe2lab::pob::{
    DebugFaultKind, DeltaNodeAdd, DeltaOverride, OutputScalar, PobSupervisor, SkillDpsEntry,
    WorkerError,
};
use poe2lab::regress::{
    BaselineStatus, FixtureSnapshot, OutputKeysManifest, RegressOptions, RegressReport,
    diff_snapshots, parse_embedded_minion_stats, parse_embedded_player_stats, run_regress,
    values_match_6_sig_figs, verify_minion_stat_parity, verify_player_stat_parity,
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

// ---------------------------------------------------------------------------
// 7. F2 live PoB2 regressions: C2, H5, H6, M10 (eval side), M4 (regress.rs)
// ---------------------------------------------------------------------------

#[test]
fn f2_c2_h5_h6_m10_live_pob2_regressions() {
    let paths = workspace_paths();
    let mut sup = PobSupervisor::with_defaults(paths.clone()).expect("spawn supervisor");
    let tmp = tempdir().expect("tempdir");

    // --- C2: Withered Wand granting Chaos Bolt (skillId-only) + Arcane Tempo + includeInFullDPS ---
    let wand_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
	<Build level="78" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1" viewMode="TREE" characterLevelAutoMode="false"/>
	<Tree activeSpec="1">
		<Spec treeVersion="1_0" classId="4" ascendClassId="0" classInternalId="4" ascendancyInternalId="" secondaryAscendClassId="0" nodes="44683" masteryEffects="">
			<Sockets/>
			<Overrides>
				<AttributeOverride strNodes="" dexNodes="" intNodes=""/>
			</Overrides>
		</Spec>
	</Tree>
	<Skills activeSkillSet="1">
		<SkillSet id="1">
			<Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true" mainActiveSkill="1" mainActiveSkillCalcs="1" slot="Weapon 1" source="Item:1:Gloom Spire, Withered Wand">
				<Gem skillId="WeaponGrantedChaosboltPlayer" level="18" quality="0" enabled="true" enableGlobal1="true" enableGlobal2="true" count="1"/>
				<Gem gemId="Metadata/Items/Gems/SupportGemArcaneTempo" level="1" quality="0" enabled="true" count="1"/>
			</Skill>
		</SkillSet>
	</Skills>
	<Items activeItemSet="1" weaponSet="1">
		<Item id="1">
Rarity: RARE
Gloom Spire
Withered Wand
Implicits: 1
Grants Skill: Level 18 Chaos Bolt
+25% increased Spell Damage
		</Item>
		<ItemSet id="1" title="Default" weaponSet="1">
			<Slot name="Weapon 1" itemId="1"/>
		</ItemSet>
	</Items>
	<Config activeConfigSet="1">
		<ConfigSet id="1" title="Default">
			<Input name="resistancePenalty" number="-60"/>
			<Input name="enemyIsBoss" string="Boss"/>
		</ConfigSet>
	</Config>
</PathOfBuilding2>
"#;
    let wand_path = tmp.path().join("wand_chaos_bolt.xml");
    fs::write(&wand_path, wand_xml).expect("write wand xml");

    let raw_wand = evaluate_with_supervisor(
        &paths,
        &mut sup,
        &wand_path.display().to_string(),
        &EvalOptions::default(),
    )
    .expect("eval raw wand xml");
    let milestone_wand = evaluate_with_supervisor(
        &paths,
        &mut sup,
        &wand_path.display().to_string(),
        &EvalOptions {
            milestone: Some("early-maps".to_string()),
            ..Default::default()
        },
    )
    .expect("eval wand xml with --milestone early-maps");

    let raw_full_dps = raw_wand.get_f64("FullDPS").expect("raw FullDPS");
    let raw_total_dps = raw_wand.get_f64("TotalDPS").expect("raw TotalDPS");
    let raw_speed = raw_wand.get_f64("Speed").expect("raw Speed");
    let ms_full_dps = milestone_wand.get_f64("FullDPS").expect("milestone FullDPS");
    let ms_total_dps = milestone_wand
        .get_f64("TotalDPS")
        .expect("milestone TotalDPS");
    let ms_speed = milestone_wand.get_f64("Speed").expect("milestone Speed");

    assert!(
        raw_full_dps > 0.0,
        "Chaos Bolt with includeInFullDPS must have positive FullDPS"
    );
    assert!(
        raw_speed > 1.4,
        "Arcane Tempo must raise Chaos Bolt cast speed above base 1/0.75=1.333, got {raw_speed}"
    );
    assert_sig6("c2_wand_full_dps", ms_full_dps, raw_full_dps);
    assert_sig6("c2_wand_total_dps", ms_total_dps, raw_total_dps);
    assert_sig6("c2_wand_speed", ms_speed, raw_speed);

    // --- H5: <CustomModifierBlock> + corrupted/corruptLevel + <StatSetIndex index="2"/> ---
    let h5_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
	<Build level="78" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1" viewMode="TREE" characterLevelAutoMode="false"/>
	<Tree activeSpec="1">
		<Spec treeVersion="1_0" classId="4" ascendClassId="0" classInternalId="4" ascendancyInternalId="" secondaryAscendClassId="0" nodes="44683" masteryEffects="">
			<Sockets/>
			<Overrides>
				<AttributeOverride strNodes="" dexNodes="" intNodes=""/>
			</Overrides>
		</Spec>
	</Tree>
	<Skills activeSkillSet="1">
		<SkillSet id="1">
			<Skill enabled="true" set1="true" set2="true" set3="true" includeInFullDPS="true" mainActiveSkill="1" mainActiveSkillCalcs="1" label="Corrupted Fireball Explosion">
				<Gem gemId="Metadata/Items/Gem/SkillGemFireball" level="18" quality="0" enabled="true" count="1" corrupted="true" corruptLevel="1">
					<StatSetIndex grantedEffect="FireballPlayer" index="2"/>
					<StatSetCalcsIndex grantedEffect="FireballPlayer" index="2"/>
				</Gem>
			</Skill>
		</SkillSet>
	</Skills>
	<Items activeItemSet="1" weaponSet="1">
		<ItemSet id="1" title="Default" weaponSet="1"/>
	</Items>
	<Config activeConfigSet="1">
		<ConfigSet id="1" title="Default">
			<Input name="resistancePenalty" number="-60"/>
			<Input name="enemyIsBoss" string="Boss"/>
			<CustomModifierBlock enabled="true" title="Default">
				+500 to maximum Life
			</CustomModifierBlock>
		</ConfigSet>
	</Config>
</PathOfBuilding2>
"#;
    let h5_path = tmp.path().join("h5_custom_corrupt_statset.xml");
    fs::write(&h5_path, h5_xml).expect("write h5 xml");

    let h5_raw = evaluate_with_supervisor(
        &paths,
        &mut sup,
        &h5_path.display().to_string(),
        &EvalOptions::default(),
    )
    .expect("eval raw h5 xml");
    let h5_ms = evaluate_with_supervisor(
        &paths,
        &mut sup,
        &h5_path.display().to_string(),
        &EvalOptions {
            milestone: Some("early-maps".to_string()),
            ..Default::default()
        },
    )
    .expect("eval h5 xml with --milestone early-maps");

    assert_sig6(
        "h5_custom_mod_life_preserved",
        h5_ms.get_f64("Life").unwrap(),
        h5_raw.get_f64("Life").unwrap(),
    );
    assert_sig6(
        "h5_corrupt_statset_dps_preserved",
        h5_ms.get_f64("TotalDPS").unwrap(),
        h5_raw.get_f64("TotalDPS").unwrap(),
    );

    // Verify CustomModifierBlock actually survived SaveDB and applied_state.custom_mods!
    let saved_h5 = sup.save_xml().expect("save h5 xml");
    let loaded_h5_rt = sup.load_xml(&saved_h5).expect("reload saved h5 xml");
    assert!(
        loaded_h5_rt
            .applied_state
            .custom_mods
            .iter()
            .any(|m| m.contains("+500 to maximum Life")),
        "expected +500 to maximum Life in applied_state.custom_mods, got {:?}",
        loaded_h5_rt.applied_state.custom_mods
    );

    // Confirm stripping custom mod / corruption / statSet actually changes Life and DPS (non-vacuous).
    let mut stripped = xml_to_buildspec(h5_xml).expect("parse h5");
    stripped.custom_modifier_blocks.clear();
    stripped.skills[0].gems[0].corrupted = false;
    stripped.skills[0].gems[0].corrupt_level = 0;
    stripped.skills[0].gems[0].stat_set.clear();
    stripped.skills[0].gems[0].stat_set_calcs.clear();
    let stripped_xml = buildspec_to_xml(
        &stripped,
        &MilestoneContext::for_milestone("early-maps").unwrap(),
    )
    .expect("render stripped h5");
    sup.load_xml(&stripped_xml).expect("load stripped h5");
    let stripped_eval = sup.eval(None, None).expect("eval stripped h5");
    assert!(
        h5_ms.get_f64("Life").unwrap() > stripped_eval.get_f64("Life").unwrap() + 400.0,
        "CustomModifierBlock +500 Life must actually add Life (with={}, without={})",
        h5_ms.get_f64("Life").unwrap(),
        stripped_eval.get_f64("Life").unwrap()
    );
    assert!(
        (h5_ms.get_f64("TotalDPS").unwrap() - stripped_eval.get_f64("TotalDPS").unwrap()).abs()
            > 1.0,
        "corruptLevel=1 + StatSetIndex=2 must change Fireball DPS (with={}, without={})",
        h5_ms.get_f64("TotalDPS").unwrap(),
        stripped_eval.get_f64("TotalDPS").unwrap()
    );

    // --- H6: Act 4/5 choice quest rewards reset under --milestone act1; duelist_maa --milestone endgame ---
    let quest_leak_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
	<Build level="16" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1" viewMode="TREE" characterLevelAutoMode="false"/>
	<Tree activeSpec="1">
		<Spec treeVersion="1_0" classId="4" ascendClassId="0" classInternalId="4" ascendancyInternalId="" secondaryAscendClassId="0" nodes="44683" masteryEffects="">
			<Sockets/>
			<Overrides>
				<AttributeOverride strNodes="" dexNodes="" intNodes=""/>
			</Overrides>
		</Spec>
	</Tree>
	<Skills activeSkillSet="1">
		<SkillSet id="1"/>
	</Skills>
	<Items activeItemSet="1" weaponSet="1">
		<ItemSet id="1" title="Default" weaponSet="1"/>
	</Items>
	<Config activeConfigSet="1">
		<ConfigSet id="1" title="Default">
			<Input name="resistancePenalty" number="-60"/>
			<Input name="enemyIsBoss" string="Pinnacle"/>
			<Input name="questAct 4Halls Of The DeadTawhoa's Test" string="+5% to Lightning Resistance"/>
			<Input name="questAct 4Halls Of The DeadTasalio's Test" string="+5% to Cold Resistance"/>
			<Input name="questAct 4Halls Of The DeadNgamahu's Test" string="+5% to Fire Resistance"/>
			<Input name="questInterlude 2QimahSeven Pillars" string="+5% to all Elemental Resistances"/>
		</ConfigSet>
	</Config>
</PathOfBuilding2>
"#;
    let clean_act1_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
	<Build level="16" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1" viewMode="TREE" characterLevelAutoMode="false"/>
	<Tree activeSpec="1">
		<Spec treeVersion="1_0" classId="4" ascendClassId="0" classInternalId="4" ascendancyInternalId="" secondaryAscendClassId="0" nodes="44683" masteryEffects="">
			<Sockets/>
			<Overrides>
				<AttributeOverride strNodes="" dexNodes="" intNodes=""/>
			</Overrides>
		</Spec>
	</Tree>
	<Skills activeSkillSet="1">
		<SkillSet id="1"/>
	</Skills>
	<Items activeItemSet="1" weaponSet="1">
		<ItemSet id="1" title="Default" weaponSet="1"/>
	</Items>
	<Config activeConfigSet="1">
		<ConfigSet id="1" title="Default"/>
	</Config>
</PathOfBuilding2>
"#;

    let act1_opts = EvalOptions {
        milestone: Some("act1".to_string()),
        ..Default::default()
    };
    let rep_leaked = evaluate_with_supervisor(&paths, &mut sup, quest_leak_xml, &act1_opts)
        .expect("eval quest_leak_xml under act1");
    let rep_clean = evaluate_with_supervisor(&paths, &mut sup, clean_act1_xml, &act1_opts)
        .expect("eval clean_act1_xml under act1");
    for res_key in ["FireResist", "ColdResist", "LightningResist"] {
        assert_sig6(
            &format!("h6_no_act4_5_leak_{res_key}"),
            rep_leaked.get_f64(res_key).unwrap(),
            rep_clean.get_f64(res_key).unwrap(),
        );
    }
    assert!(
        !rep_leaked
            .non_default_config
            .contains_key("questAct 4Halls Of The DeadTawhoa's Test")
    );
    assert!(
        !rep_leaked
            .non_default_config
            .contains_key("questInterlude 2QimahSeven Pillars")
    );

    // duelist_maa_savedb.xml (early-maps enemyIsBoss="Boss") evaluated under --milestone endgame
    // strips "Boss" and applies endgame's "Pinnacle" (which is PoB2's defaultIndex=3, so it is no
    // longer reported as non-default "Boss" and raises enemy boss stats accordingly).
    let duelist_xml_path = paths
        .root
        .join("tests/fixtures/regress/duelist_maa_savedb.xml");
    let rep_duelist_raw = evaluate_with_supervisor(
        &paths,
        &mut sup,
        &duelist_xml_path.display().to_string(),
        &EvalOptions::default(),
    )
    .expect("eval raw duelist_maa_savedb.xml");
    assert_eq!(
        rep_duelist_raw.non_default_config.get("enemyIsBoss"),
        Some(&poe2lab::pob::ConfigValue::String("Boss".to_string()))
    );

    let rep_duelist_endgame = evaluate_with_supervisor(
        &paths,
        &mut sup,
        &duelist_xml_path.display().to_string(),
        &EvalOptions {
            milestone: Some("endgame".to_string()),
            ..Default::default()
        },
    )
    .expect("eval duelist_maa_savedb.xml as endgame");
    assert_eq!(
        rep_duelist_endgame.non_default_config.get("enemyIsBoss"),
        None,
        "endgame milestone must override XML enemyIsBoss=\"Boss\" back to Pinnacle (PoB2 default)"
    );
    assert!(
        rep_duelist_endgame.get_f64("PhysicalEnemyDamage").unwrap()
            > rep_duelist_raw.get_f64("PhysicalEnemyDamage").unwrap(),
        "Pinnacle boss enemy damage ({}) must exceed Standard Boss ({})",
        rep_duelist_endgame.get_f64("PhysicalEnemyDamage").unwrap(),
        rep_duelist_raw.get_f64("PhysicalEnemyDamage").unwrap()
    );

    // --- M10 (eval side): custom workspace profiles/milestones.toml honored by eval resolver ---
    let custom_ws_dir = tmp.path().join("custom_ws");
    fs::create_dir_all(custom_ws_dir.join("profiles")).expect("mkdir custom profiles");
    fs::write(
        custom_ws_dir.join("profiles/milestones.toml"),
        r#"
schema_version = 1
default_milestone = "endgame"

[milestones.act1]
name = "act1"
level = 16
act = 1
quest_weapon_set_points = 4
resistance_penalty = -10
enemy_is_boss = "Boss"
ascendancy_points = 0
"#,
    )
    .expect("write custom milestones.toml");
    let custom_ws = WorkspacePaths {
        root: custom_ws_dir,
    };
    let shadow_toml = paths
        .root
        .join("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    let resolved_custom = resolve_build_input_in_workspace(
        &shadow_toml.display().to_string(),
        Some("act1"),
        Some(&custom_ws),
    )
    .expect("resolve with custom milestones.toml");
    let loaded_custom = sup
        .load_xml(&resolved_custom.xml)
        .expect("load custom milestone XML");
    assert_eq!(
        loaded_custom
            .applied_state
            .non_default_config
            .get("resistancePenalty"),
        Some(&poe2lab::pob::ConfigValue::Number(-10.0))
    );

    sup.shutdown().expect("clean shutdown");
}

#[test]
fn f2_m4_regress_snapshots_diff_skill_dps_minion_outputs_selectors_and_minion_stat_parity() {
    let paths = workspace_paths();
    let mut sup = PobSupervisor::with_defaults(paths.clone()).expect("spawn supervisor");
    let tmp = tempdir().expect("tempdir");

    // 1. Build a real PoE 2 v1.0 Skeletal Sniper minion XML and produce SaveDB XML containing
    //    real embedded `<MinionStat>` elements.
    let minion_seed_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
	<Build level="62" targetVersion="0_1" className="Witch" ascendClassName="None" mainSocketGroup="1" viewMode="TREE" characterLevelAutoMode="false"/>
	<Tree activeSpec="1">
		<Spec treeVersion="1_0" classId="1" ascendClassId="0" classInternalId="1" ascendancyInternalId="" secondaryAscendClassId="0" nodes="54447" masteryEffects="">
			<Sockets/>
			<Overrides>
				<AttributeOverride strNodes="" dexNodes="" intNodes=""/>
			</Overrides>
		</Spec>
	</Tree>
	<Skills activeSkillSet="1">
		<SkillSet id="1">
			<Skill enabled="true" set1="true" set2="true" set3="true" includeInFullDPS="true" mainActiveSkill="1" mainActiveSkillCalcs="1" label="Skeletal Sniper">
				<Gem gemId="Metadata/Items/Gems/SkillGemSkeletalSniper" variantId="SkeletalSniper" level="14" quality="0" enabled="true" count="2"/>
			</Skill>
		</SkillSet>
	</Skills>
	<Items activeItemSet="1" weaponSet="1">
		<ItemSet id="1" title="Default" weaponSet="1"/>
	</Items>
	<Config activeConfigSet="1">
		<ConfigSet id="1" title="Default">
			<Input name="resistancePenalty" number="-50"/>
			<Input name="enemyIsBoss" string="Boss"/>
		</ConfigSet>
	</Config>
</PathOfBuilding2>
"#;
    sup.load_xml(minion_seed_xml).expect("load minion seed");
    let minion_eval = sup.eval(None, None).expect("eval minion seed");
    assert!(
        minion_eval.minion_outputs.is_some(),
        "Skeletal Sniper must produce minion_outputs"
    );
    let minion_savedb_xml = sup.save_xml().expect("save minion SaveDB XML");
    sup.shutdown().expect("clean shutdown");

    let embedded_minions =
        parse_embedded_minion_stats(&minion_savedb_xml).expect("parse MinionStat");
    assert!(
        !embedded_minions.is_empty(),
        "SaveDB XML for Skeletal Sniper must contain <MinionStat> entries"
    );
    let direct_minion_parity = verify_minion_stat_parity(&embedded_minions, &minion_eval);
    assert!(
        direct_minion_parity.ok,
        "direct MinionStat parity failed: {:?}",
        direct_minion_parity.mismatches
    );

    // 2. Run `run_regress` --update-baseline, then verify clean match and recorded snapshot fields.
    let fixture_file = tmp.path().join("witch_skeletal_sniper_savedb.xml");
    fs::write(&fixture_file, &minion_savedb_xml).expect("write minion savedb xml");

    let updated = run_regress(
        &paths,
        &RegressOptions {
            fixtures_dir: Some(tmp.path().to_path_buf()),
            update_baseline: true,
            ..Default::default()
        },
    )
    .expect("record minion baseline");
    assert!(updated.ok, "minion baseline record failed: {:?}", updated.fixtures);
    let m_parity = updated.fixtures[0]
        .minion_stat_parity
        .as_ref()
        .expect("minion_stat_parity present");
    assert!(m_parity.ok);
    assert!(m_parity.checked >= 5);

    let snap_path = tmp
        .path()
        .join("snapshots/witch_skeletal_sniper_savedb.xml.json");
    let recorded_snap: FixtureSnapshot =
        serde_json::from_str(&fs::read_to_string(&snap_path).expect("read snap"))
            .expect("parse recorded snap");
    assert!(recorded_snap.skill_dps.is_some());
    assert!(recorded_snap.minion_outputs.is_some());

    let matched = run_regress(
        &paths,
        &RegressOptions {
            fixtures_dir: Some(tmp.path().to_path_buf()),
            update_baseline: false,
            ..Default::default()
        },
    )
    .expect("verify clean minion regress");
    assert!(matched.ok);
    assert_eq!(matched.fixtures[0].baseline_status, BaselineStatus::Matched);

    // 3. Unit-test `diff_snapshots` drift detection on weapon_set, main_socket_group, skill_dps,
    //    and minion_outputs.
    let mut mutated_snap = recorded_snap.clone();
    mutated_snap.weapon_set = 2;
    mutated_snap.main_socket_group = 3;
    mutated_snap.skill_dps = Some(vec![SkillDpsEntry {
        name: "Tampered Skill".to_string(),
        dps: 999999.0,
        count: 1.0,
        trigger: None,
        skill_part: None,
        source: None,
    }]);
    mutated_snap
        .minion_outputs
        .as_mut()
        .expect("minion_outputs")
        .insert("Life".to_string(), OutputScalar::Number(1.0));

    let diffs = diff_snapshots(&recorded_snap, &mutated_snap);
    let diff_keys: Vec<&str> = diffs.iter().map(|d| d.key.as_str()).collect();
    assert!(
        diff_keys.contains(&"$weapon_set"),
        "expected $weapon_set diff, got {diff_keys:?}"
    );
    assert!(
        diff_keys.contains(&"$main_socket_group"),
        "expected $main_socket_group diff, got {diff_keys:?}"
    );
    assert!(
        diff_keys.iter().any(|k| k.starts_with("skill_dps[")),
        "expected skill_dps diff, got {diff_keys:?}"
    );
    assert!(
        diff_keys.contains(&"minion.Life"),
        "expected minion.Life diff, got {diff_keys:?}"
    );

    // 4. Tamper an embedded `<MinionStat>` value in the XML -> `run_regress` must FAIL!
    let life_stat = embedded_minions.get("Life").expect("MinionStat Life");
    let tampered_minion_xml = minion_savedb_xml.replacen(
        &format!(r#"<MinionStat stat="Life" value="{life_stat}"/>"#),
        r#"<MinionStat stat="Life" value="999999"/>"#,
        1,
    );
    assert_ne!(
        tampered_minion_xml, minion_savedb_xml,
        "failed to tamper MinionStat Life"
    );
    fs::write(&fixture_file, &tampered_minion_xml).expect("write tampered minion xml");

    let failed_minion_parity = run_regress(
        &paths,
        &RegressOptions {
            fixtures_dir: Some(tmp.path().to_path_buf()),
            update_baseline: false,
            ..Default::default()
        },
    )
    .expect("run tampered MinionStat regress");
    assert!(!failed_minion_parity.ok);
    let failed_mp = failed_minion_parity.fixtures[0]
        .minion_stat_parity
        .as_ref()
        .expect("minion_stat_parity");
    assert!(!failed_mp.ok);
    assert!(
        failed_mp.mismatches.iter().any(|m| m.stat == "Life"),
        "expected MinionStat Life mismatch, got {:?}",
        failed_mp.mismatches
    );
}
