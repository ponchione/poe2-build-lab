mod common;

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use common::{fixture_path, poe2lab_cmd, shared_supervisor, workspace_paths};
use poe2lab::buildspec::{
    BuildSpec, InputFormat, ItemSpec, MilestoneContext, buildspec_to_xml, encode_share_code,
};
use poe2lab::config::WorkspacePaths;
use poe2lab::copilot::{
    DEATH_LOG_SCHEMA_VERSION, DeathDamageKind, DeathDamageType, DeathLogEntry, DeathLogOptions,
    DeathLogReport, FloorRelevance, ItemEvalOptions, ItemEvalReport, ItemInputSource,
    LootEvalVerdict, SlotResolutionKind, classify_item_eval_verdict, default_death_log_path,
    evaluate_item_with_supervisor, flag_level_requirement, map_death_to_pass4_floors,
    read_death_entries, read_item_from_file, record_death, record_death_with_supervisor,
};
use poe2lab::guardrails::{
    AilmentAnswerCheck, AuditOptions, AuditReport, AuditResources, MaxHitCheck,
    Pass4SurvivabilityReport, RecoverySummary, ResistCheck, audit_spec_with_supervisor,
};
use tempfile::tempdir;

fn shared_shadow_audit() -> &'static AuditReport {
    static AUDIT: OnceLock<AuditReport> = OnceLock::new();
    AUDIT.get_or_init(|| {
        let paths = workspace_paths();
        let spec_path = fixture_path("regress/shadow_infiltrator_endgame.toml");
        let spec = BuildSpec::from_file(&spec_path).expect("load shadow spec");
        let db = common::open_db();
        let mut sup = shared_supervisor()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        audit_spec_with_supervisor(
            &mut sup,
            AuditResources {
                paths: &paths,
                graph: common::shared_graph(),
                db: &db,
                keys: common::shared_keys(),
                milestones: common::shared_milestones(),
                guardrails: common::shared_guardrails(),
                starter_profiles: common::shared_starter_profiles(),
            },
            spec_path.display().to_string(),
            InputFormat::BuildSpecToml,
            &spec,
            &AuditOptions {
                profile: Some("balanced".to_string()),
                milestone: Some("endgame".to_string()),
                strict_ws_pool: true,
                skip_starter_gear: true,
            },
        )
        .expect("run shared shadow audit")
    })
}

fn approx_eq(a: f64, b: f64, rel_tol: f64) -> bool {
    if a == b {
        return true;
    }
    let scale = a.abs().max(b.abs()).max(1.0);
    (a - b).abs() <= scale * rel_tol
}

// ===========================================================================
// 1. item-eval: Tier A == Tier C parity across every active weapon set
// ===========================================================================

#[test]
fn item_eval_helmet_upgrade_matches_tier_c_across_all_weapon_sets() {
    let paths = workspace_paths();
    let spec_path = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let item_path = fixture_path("items/rare_helmet_upgrade.txt");
    let (raw_item, source) = read_item_from_file(&item_path).expect("read helmet fixture");

    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let report = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &spec_path.display().to_string(),
        &raw_item,
        source,
        &ItemEvalOptions::default(),
    )
    .expect("item-eval helmet upgrade");

    assert_eq!(report.resolved_slot, "Helmet");
    assert_eq!(report.slot_resolution, SlotResolutionKind::ItemClassHeader);
    assert_eq!(report.active_weapon_sets, vec![1, 2]);
    assert_eq!(report.weapon_sets.len(), 2);
    assert!(report.alternate_slot_comparisons.is_empty());
    assert!(
        !report.has_unparsed_lines,
        "clean PoE 2 1.0 clipboard helmet should have 0 unparsed lines; got unparsed={:?} partial={:?}",
        report.unparsed_lines, report.partial_lines
    );

    // Every active weapon set must reflect positive Life, ES, MaxHit, Int, and Resist Overcap gains.
    for ws in &report.weapon_sets {
        assert_eq!(ws.slot, "Helmet");
        assert!(
            ws.max_hits.life.delta > 30.0,
            "WS{} Life should increase (+45 flat Life), got delta={}",
            ws.weapon_set,
            ws.max_hits.life.delta
        );
        assert!(
            ws.max_hits.energy_shield.delta > 0.0,
            "WS{} ES should increase (+30% inc Eva/ES), got delta={}",
            ws.weapon_set,
            ws.max_hits.energy_shield.delta
        );
        assert!(
            ws.max_hits.physical.delta > 0.0,
            "WS{} Phys Max Hit should increase, got {}",
            ws.weapon_set,
            ws.max_hits.physical.delta
        );
        assert!(
            ws.attributes.int_val.delta >= 7.0,
            "WS{} Int should increase (+8 Int on helmet), got {}",
            ws.weapon_set,
            ws.attributes.int_val.delta
        );
        assert!(
            ws.resists.fire_overcap.delta >= 7.0,
            "WS{} Fire overcap should increase (+8% Fire Res), got {}",
            ws.weapon_set,
            ws.resists.fire_overcap.delta
        );
        assert!(
            ws.resists.lightning_overcap.delta >= 29.0,
            "WS{} Lightning overcap should increase (+30% Light Res), got {}",
            ws.weapon_set,
            ws.resists.lightning_overcap.delta
        );
        if ws.weapon_set == 1 {
            assert!(
                ws.attributes.requirements_met_after,
                "WS1 attributes should be met (wand-ws1 grants +24 Int)"
            );
        } else {
            // WS2 wand lacks +24 Int so WS2 remains short of ReqInt 157 (137 -> 145).
            assert!(
                !ws.attributes.requirements_met_after,
                "WS2 should surface pre-existing Int deficit (145 < 157)"
            );
            assert!(
                ws.attributes
                    .deficits_after
                    .iter()
                    .any(|d| d.contains("Int")),
                "WS2 deficit must identify Int, got {:?}",
                ws.attributes.deficits_after
            );
        }
        assert!(!ws.spirit.spirit_deficit_after);
    }

    // Cross-check Tier A candidate values against a Tier C full reload with the helmet swapped in.
    let mut tier_c_spec = BuildSpec::from_file(&spec_path).expect("load spec");
    let helm_item = tier_c_spec
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Helmet"))
        .expect("spec has Helmet");
    helm_item.raw = raw_item.clone();

    let ctx = MilestoneContext::for_milestone(&tier_c_spec.meta.milestone).expect("milestone ctx");
    let tier_c_xml = buildspec_to_xml(&tier_c_spec, &ctx).expect("render tier C XML");
    sup.load_xml(&tier_c_xml).expect("load tier C build");

    for ws_delta in &report.weapon_sets {
        let tier_c_eval = sup
            .eval(Some(ws_delta.weapon_set), Some(ws_delta.main_socket_group))
            .expect("eval tier C ws");

        let checks: &[(&str, f64)] = &[
            ("FullDPS", ws_delta.dps.full_dps.candidate),
            ("CombinedDPS", ws_delta.dps.combined_dps.candidate),
            ("TotalDPS", ws_delta.dps.total_dps.candidate),
            ("TotalEHP", ws_delta.max_hits.total_ehp.candidate),
            ("Life", ws_delta.max_hits.life.candidate),
            ("EnergyShield", ws_delta.max_hits.energy_shield.candidate),
            (
                "PhysicalMaximumHitTaken",
                ws_delta.max_hits.physical.candidate,
            ),
            ("FireMaximumHitTaken", ws_delta.max_hits.fire.candidate),
            ("ColdMaximumHitTaken", ws_delta.max_hits.cold.candidate),
            (
                "LightningMaximumHitTaken",
                ws_delta.max_hits.lightning.candidate,
            ),
            ("ChaosMaximumHitTaken", ws_delta.max_hits.chaos.candidate),
            ("FireResist", ws_delta.resists.fire.candidate),
            ("FireResistOverCap", ws_delta.resists.fire_overcap.candidate),
            ("Int", ws_delta.attributes.int_val.candidate),
            ("Spirit", ws_delta.spirit.spirit.candidate),
            (
                "SpiritUnreserved",
                ws_delta.spirit.spirit_unreserved.candidate,
            ),
        ];

        for &(key, tier_a_val) in checks {
            let tier_c_val = tier_c_eval
                .get_f64(key)
                .unwrap_or_else(|| panic!("tier C missing {key}"));
            assert!(
                approx_eq(tier_a_val, tier_c_val, 1e-5),
                "WS{} key {key}: Tier A ({tier_a_val}) != Tier C ({tier_c_val})",
                ws_delta.weapon_set
            );
        }
    }
}

// ===========================================================================
// 2. item-eval: Multi-weapon-set weapons (auto WS slot mapping vs explicit --slot)
// ===========================================================================

#[test]
fn item_eval_wand_auto_weapon_sets_vs_explicit_slot() {
    let paths = workspace_paths();
    let spec_path = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let item_path = fixture_path("items/rare_wand_upgrade.txt");
    let (raw_item, source) = read_item_from_file(&item_path).expect("read wand fixture");

    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    // Auto-slot mode: WS1 compares against Weapon 1, WS2 compares against Weapon 1 Swap.
    let auto_report = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &spec_path.display().to_string(),
        &raw_item,
        source.clone(),
        &ItemEvalOptions::default(),
    )
    .expect("auto-slot wand item-eval");

    assert_eq!(
        auto_report.slot_resolution,
        SlotResolutionKind::ItemClassHeader
    );
    assert_eq!(auto_report.weapon_sets.len(), 2);
    assert_eq!(auto_report.weapon_sets[0].weapon_set, 1);
    assert_eq!(auto_report.weapon_sets[0].slot, "Weapon 1");
    assert_eq!(auto_report.weapon_sets[1].weapon_set, 2);
    assert_eq!(auto_report.weapon_sets[1].slot, "Weapon 1 Swap");

    assert_eq!(auto_report.level_requirement, 61);
    let level_warning = |r: &ItemEvalReport| {
        r.warnings
            .iter()
            .find(|w| w.starts_with("Requires Level"))
            .cloned()
    };
    assert_eq!(level_warning(&auto_report), None);
    let mut underlevelled = auto_report.clone();
    flag_level_requirement(&mut underlevelled, 16);
    assert_eq!(
        level_warning(&underlevelled).as_deref(),
        Some("Requires Level 61; character is level 16")
    );
    assert_eq!(
        classify_item_eval_verdict(&underlevelled),
        LootEvalVerdict::Warning
    );
    flag_level_requirement(&mut underlevelled, 61);
    assert_eq!(level_warning(&underlevelled), None);

    // WS1 Fireball gets a big DPS boost (+1 Fire Spell gem level, higher Spell/Fire dmg & Cast Speed).
    assert!(
        auto_report.weapon_sets[0].dps.combined_dps.delta > 0.0,
        "WS1 Fireball CombinedDPS should rise with Fire wand upgrade; got {}",
        auto_report.weapon_sets[0].dps.combined_dps.delta
    );
    // WS2 Ice Nova loses +3 Cold Spell Levels when swapping Cold wand for Fire wand!
    assert!(
        auto_report.weapon_sets[1].dps.combined_dps.delta < 0.0,
        "WS2 Ice Nova CombinedDPS should drop when replacing Cold wand with Fire wand; got {}",
        auto_report.weapon_sets[1].dps.combined_dps.delta
    );

    // Explicit --slot "Weapon 1": only replaces WS1 main-hand; WS2 stats stay unchanged.
    let explicit_report = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &spec_path.display().to_string(),
        &raw_item,
        source,
        &ItemEvalOptions {
            slot: Some("weapon 1".to_string()),
            milestone: None,
        },
    )
    .expect("explicit-slot wand item-eval");

    assert_eq!(
        explicit_report.slot_resolution,
        SlotResolutionKind::Explicit
    );
    assert_eq!(explicit_report.resolved_slot, "Weapon 1");
    assert_eq!(explicit_report.weapon_sets[0].slot, "Weapon 1");
    assert_eq!(explicit_report.weapon_sets[1].slot, "Weapon 1");
    assert!(approx_eq(
        explicit_report.weapon_sets[0].dps.combined_dps.delta,
        auto_report.weapon_sets[0].dps.combined_dps.delta,
        1e-6
    ));
    assert!(
        explicit_report.weapon_sets[1].dps.combined_dps.delta.abs() < 1e-6,
        "replacing WS1-only Weapon 1 must leave WS2 Ice Nova CombinedDPS unchanged; got {}",
        explicit_report.weapon_sets[1].dps.combined_dps.delta
    );
}

// ===========================================================================
// 3. item-eval: Ring auto-compares Ring 1 + Ring 2; explicit --slot pins one slot
// ===========================================================================

#[test]
fn item_eval_ring_auto_multi_slot_and_explicit_ring2() {
    let paths = workspace_paths();
    let spec_path = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let item_path = fixture_path("items/rare_ring_clipboard.txt");
    let (raw_item, source) = read_item_from_file(&item_path).expect("read ring fixture");

    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let auto_report = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &spec_path.display().to_string(),
        &raw_item,
        source.clone(),
        &ItemEvalOptions::default(),
    )
    .expect("auto ring eval");

    assert_eq!(auto_report.resolved_slot, "Ring 1");
    assert_eq!(auto_report.weapon_sets.len(), 2);
    assert_eq!(auto_report.alternate_slot_comparisons.len(), 1);
    assert_eq!(auto_report.alternate_slot_comparisons[0].slot, "Ring 2");
    assert_eq!(
        auto_report.alternate_slot_comparisons[0].weapon_sets.len(),
        2
    );

    // On WS1 Shadow Infiltrator is already Chaos-capped (85% total -> 75% cap, +10% overcap).
    // Replacing Ring 1 (Prismatic, 0 Chaos Res) adds +24% Chaos overcap while keeping cap 75%,
    // whereas replacing Ring 2 (Amethyst, +38% total Chaos Res) drops Chaos Res below cap!
    let r1_chaos_overcap_delta = auto_report.weapon_sets[0].resists.chaos_overcap.delta;
    let r2_chaos_delta = auto_report.alternate_slot_comparisons[0].weapon_sets[0]
        .resists
        .chaos
        .delta;
    assert!(
        r1_chaos_overcap_delta >= 23.0,
        "replacing Ring 1 should increase Chaos overcap by +24%, got {r1_chaos_overcap_delta}"
    );
    assert!(
        r2_chaos_delta < 0.0,
        "replacing Amethyst Ring 2 should drop Chaos Res below cap, got {r2_chaos_delta}"
    );

    // Explicit --slot "Ring 2" evaluates ONLY Ring 2 with identical numbers.
    let explicit_r2 = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &spec_path.display().to_string(),
        &raw_item,
        source,
        &ItemEvalOptions {
            slot: Some("Ring 2".to_string()),
            milestone: None,
        },
    )
    .expect("explicit Ring 2 eval");

    assert_eq!(explicit_r2.resolved_slot, "Ring 2");
    assert!(explicit_r2.alternate_slot_comparisons.is_empty());
    assert!(approx_eq(
        explicit_r2.weapon_sets[0].resists.chaos.delta,
        r2_chaos_delta,
        1e-6
    ));
}

// ===========================================================================
// 4. item-eval: Surfaces unparsed & partial item lines + Spirit delta + 3 weapon sets
// ===========================================================================

#[test]
fn item_eval_surfaces_unparsed_lines_spirit_delta_and_triset_weapon_eval() {
    let paths = workspace_paths();
    let shadow_spec = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let body_item = fixture_path("items/rare_body_spirit_and_unparsed.txt");
    let (body_raw, body_src) = read_item_from_file(&body_item).expect("read body fixture");

    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let body_report = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &shadow_spec.display().to_string(),
        &body_raw,
        body_src,
        &ItemEvalOptions::default(),
    )
    .expect("body armour item-eval");

    assert_eq!(body_report.resolved_slot, "Body Armour");
    assert!(
        body_report.has_unparsed_lines,
        "must flag unparsed PoE 2 1.0 item mod lines"
    );
    assert!(
        body_report
            .unparsed_lines
            .iter()
            .any(|l| { l.contains("Lightning Damage from Hits also Contributes to Flammability") }),
        "expected unparsed Lightning-Ignite line, got unparsed={:?} partial={:?}",
        body_report.unparsed_lines,
        body_report.partial_lines
    );
    assert!(
        body_report
            .unparsed_lines
            .iter()
            .any(|l| l.contains("maximum number of Elemental Infusions")),
        "expected unparsed Elemental Infusions line, got {:?}",
        body_report.unparsed_lines
    );

    // Equipped body has +45 Spirit; candidate has +15 Spirit -> exact -30 Spirit delta on every WS!
    for ws in &body_report.weapon_sets {
        assert!(
            (ws.spirit.spirit.delta - (-30.0)).abs() < 1e-6,
            "WS{} Spirit delta should be -30, got {}",
            ws.weapon_set,
            ws.spirit.spirit.delta
        );
        assert!(
            (ws.spirit.spirit_unreserved.delta - (-30.0)).abs() < 1e-6,
            "WS{} SpiritUnreserved delta should be -30, got {}",
            ws.weapon_set,
            ws.spirit.spirit_unreserved.delta
        );
    }

    // Now test 3-weapon-set Duelist (Master at Arms) with a Bow carrying a real PoE 2 1.0 partial/unparsed mod.
    let duelist_spec = fixture_path("regress/duelist_maa_triset.toml");
    let bow_item = fixture_path("items/rare_bow_partial_mod.txt");
    let (bow_raw, bow_src) = read_item_from_file(&bow_item).expect("read bow fixture");

    let bow_report = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &duelist_spec.display().to_string(),
        &bow_raw,
        bow_src,
        &ItemEvalOptions::default(),
    )
    .expect("triset bow item-eval");

    assert_eq!(bow_report.active_weapon_sets, vec![1, 2, 3]);
    assert_eq!(bow_report.weapon_sets.len(), 3);
    assert_eq!(bow_report.weapon_sets[0].slot, "Weapon 1");
    assert_eq!(bow_report.weapon_sets[1].slot, "Weapon 1 Swap");
    assert_eq!(bow_report.weapon_sets[2].slot, "Weapon 1 Set 3");

    // Upgraded Fanatic Bow increases WS1 Lightning Arrow CombinedDPS.
    assert!(
        bow_report.weapon_sets[0].dps.combined_dps.delta > 0.0,
        "WS1 Lightning Arrow DPS should increase with upgraded bow; got {}",
        bow_report.weapon_sets[0].dps.combined_dps.delta
    );
    // Surpassing additional projectile line is partially/unparsed in PoB2 -> surfaced!
    assert!(
        bow_report.has_unparsed_lines,
        "expected Surpassing projectile mod line to be surfaced in coverage"
    );
    let mentions_surpassing = bow_report
        .unparsed_lines
        .iter()
        .any(|l| l.contains("Surpassing"))
        || bow_report
            .partial_lines
            .iter()
            .any(|p| p.line.contains("Surpassing"));
    assert!(
        mentions_surpassing,
        "expected Surpassing line in unparsed={:?} or partial={:?}",
        bow_report.unparsed_lines, bow_report.partial_lines
    );
}

// ===========================================================================
// 5. item-eval: BaseLookup (no Item Class header) for Jewel + clean invalid-item error
// ===========================================================================

#[test]
fn item_eval_base_lookup_jewel_and_invalid_item_handling() {
    let paths = workspace_paths();
    let shadow_spec = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let jewel_item = fixture_path("items/pob_format_sapphire_jewel.txt");
    let (jewel_raw, jewel_src) = read_item_from_file(&jewel_item).expect("read jewel fixture");

    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let jewel_report = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &shadow_spec.display().to_string(),
        &jewel_raw,
        jewel_src,
        &ItemEvalOptions::default(),
    )
    .expect("jewel item-eval");

    assert_eq!(jewel_report.slot_resolution, SlotResolutionKind::BaseLookup);
    assert_eq!(jewel_report.resolved_slot, "Jewel 32671");
    assert_eq!(jewel_report.weapon_sets.len(), 2);
    assert!(!jewel_report.has_unparsed_lines);
    for ws in &jewel_report.weapon_sets {
        assert!(
            ws.max_hits.energy_shield.delta > 0.0,
            "upgraded Sapphire jewel (+14% ES vs +10% ES) should raise ES on WS{}",
            ws.weapon_set
        );
    }

    // Invalid item text with explicit slot must return a clean PoB2 INVALID_ITEM error without poisoning.
    let restarts_before = sup.restart_count();
    let err = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &shadow_spec.display().to_string(),
        "Rarity: RARE\nNot A Real Item\nNonexistent Base 9999\n+10 to maximum Life\n",
        ItemInputSource::Inline,
        &ItemEvalOptions {
            slot: Some("Helmet".to_string()),
            milestone: None,
        },
    )
    .expect_err("invalid base must fail in PoB2 parser");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("INVALID_ITEM") || msg.contains("failed to parse"),
        "expected PoB2 INVALID_ITEM error, got: {msg}"
    );
    assert_eq!(
        sup.restart_count(),
        restarts_before,
        "INVALID_ITEM must not poison/restart the persistent worker"
    );
}

// ===========================================================================
// 6. death-log: Damage types + Hit/DoT + Area Mods -> Pass 4 floor mapping
// ===========================================================================

fn synthetic_pass4(phys_pass: bool, chaos_pass: bool, bleed_ok: bool) -> Pass4SurvivabilityReport {
    Pass4SurvivabilityReport {
        passed: phys_pass && chaos_pass && bleed_ok,
        total_ehp: 25_000.0,
        armour: 4_000.0,
        evasion: 8_000.0,
        chaos_inoculation: false,
        resists: vec![
            ResistCheck {
                damage_type: "Fire".to_string(),
                resist: 75.0,
                cap: 75.0,
                missing_resist: 0.0,
                overcap: 35.0,
                capped: true,
            },
            ResistCheck {
                damage_type: "Cold".to_string(),
                resist: 75.0,
                cap: 75.0,
                missing_resist: 0.0,
                overcap: 20.0,
                capped: true,
            },
            ResistCheck {
                damage_type: "Lightning".to_string(),
                resist: 75.0,
                cap: 75.0,
                missing_resist: 0.0,
                overcap: 32.0,
                capped: true,
            },
            ResistCheck {
                damage_type: "Chaos".to_string(),
                resist: if chaos_pass { 75.0 } else { 35.0 },
                cap: 75.0,
                missing_resist: if chaos_pass { 0.0 } else { 40.0 },
                overcap: 0.0,
                capped: chaos_pass,
            },
        ],
        max_hits: vec![
            MaxHitCheck {
                damage_type: "Physical".to_string(),
                max_hit: if phys_pass { 9_200.0 } else { 5_200.0 },
                enemy_damage: 2_500.0,
                max_hit_to_enemy_damage_ratio: if phys_pass { 3.68 } else { 2.08 },
                floor: 8_000.0,
                passed: phys_pass,
            },
            MaxHitCheck {
                damage_type: "Fire".to_string(),
                max_hit: 24_000.0,
                enemy_damage: 2_500.0,
                max_hit_to_enemy_damage_ratio: 9.6,
                floor: 20_000.0,
                passed: true,
            },
            MaxHitCheck {
                damage_type: "Cold".to_string(),
                max_hit: 22_000.0,
                enemy_damage: 2_500.0,
                max_hit_to_enemy_damage_ratio: 8.8,
                floor: 20_000.0,
                passed: true,
            },
            MaxHitCheck {
                damage_type: "Lightning".to_string(),
                max_hit: 23_000.0,
                enemy_damage: 2_500.0,
                max_hit_to_enemy_damage_ratio: 9.2,
                floor: 20_000.0,
                passed: true,
            },
            MaxHitCheck {
                damage_type: "Chaos".to_string(),
                max_hit: if chaos_pass { 9_000.0 } else { 4_100.0 },
                enemy_damage: 1_500.0,
                max_hit_to_enemy_damage_ratio: if chaos_pass { 6.0 } else { 2.73 },
                floor: 8_000.0,
                passed: chaos_pass,
            },
        ],
        recovery: RecoverySummary {
            primary_pool: 4_000.0,
            life: 2_500.0,
            energy_shield: 1_500.0,
            chaos_inoculation: false,
            life_regen_recovery: 350.0,
            es_regen_recovery: 150.0,
            net_regen: 500.0,
            life_leech_rate: 150.0,
            es_leech_rate: 0.0,
            es_recharge: 200.0,
            life_recharge: 0.0,
            life_flask_recovery: 400.0,
            total_recovery_per_sec: 850.0,
            recovery_pct_of_pool: 21.25,
        },
        ailment_answers: vec![
            AilmentAnswerCheck {
                ailment: "stun".to_string(),
                answered: true,
                source: "threshold:engine".to_string(),
                detail: "invested stun threshold".to_string(),
            },
            AilmentAnswerCheck {
                ailment: "freeze".to_string(),
                answered: true,
                source: "charm:charm-1".to_string(),
                detail: "Thawing Charm".to_string(),
            },
            AilmentAnswerCheck {
                ailment: "bleed".to_string(),
                answered: bleed_ok,
                source: if bleed_ok { "charm:charm-2" } else { "missing" }.to_string(),
                detail: if bleed_ok {
                    "Staunching Charm"
                } else {
                    "missing bleed answer"
                }
                .to_string(),
            },
            AilmentAnswerCheck {
                ailment: "poison".to_string(),
                answered: false,
                source: "missing".to_string(),
                detail: "missing poison answer".to_string(),
            },
        ],
        findings: vec![],
    }
}

#[test]
fn death_log_maps_damage_types_and_area_mods_to_pass4_floors() {
    let guardrails = common::shared_guardrails();
    let floors = guardrails
        .get("balanced")
        .unwrap()
        .survivability_for_milestone("endgame")
        .unwrap();

    // 1. Physical Hit when build FAILS phys_max_hit floor -> BUILD_BELOW_FLOOR recommendation
    let p4_fail = synthetic_pass4(false, false, false);
    let (imp_phys_fail, _, rec_phys_fail) = map_death_to_pass4_floors(
        DeathDamageType::Physical,
        DeathDamageKind::Hit,
        &[],
        "balanced",
        "endgame",
        floors,
        Some(&p4_fail),
    );
    assert_eq!(imp_phys_fail[0].floor_key, "phys_max_hit");
    assert_eq!(imp_phys_fail[0].relevance, FloorRelevance::Primary);
    assert_eq!(imp_phys_fail[0].floor_passed, Some(false));
    assert!(
        imp_phys_fail[0]
            .finding_codes
            .contains(&"BELOW_PHYS_MAX_HIT_FLOOR".to_string())
    );
    assert!(rec_phys_fail.contains("FAILS implicated Pass 4 floor"));

    // 2. Physical Hit when build PASSES phys_max_hit floor -> suggests raising provisional threshold
    let p4_pass = synthetic_pass4(true, true, true);
    let (imp_phys_pass, _, rec_phys_pass) = map_death_to_pass4_floors(
        DeathDamageType::Physical,
        DeathDamageKind::Hit,
        &[],
        "balanced",
        "endgame",
        floors,
        Some(&p4_pass),
    );
    assert_eq!(imp_phys_pass[0].floor_key, "phys_max_hit");
    assert_eq!(imp_phys_pass[0].floor_passed, Some(true));
    assert!(
        rec_phys_pass.contains("PASSED provisional Pass 4 floor")
            && rec_phys_pass.contains("profiles/guardrails.toml"),
        "expected threshold-revision guidance, got: {rec_phys_pass}"
    );

    // 3. Cold Hit with Elemental Weakness / -max res -> promotes elem_overcap to Primary
    let (imp_cold_curse, factors_cold, _) = map_death_to_pass4_floors(
        DeathDamageType::Cold,
        DeathDamageKind::Hit,
        &[
            "Players are Cursed with Elemental Weakness".to_string(),
            "-12% maximum Player Resistances".to_string(),
        ],
        "balanced",
        "endgame",
        floors,
        Some(&p4_fail),
    );
    assert!(!factors_cold.is_empty());
    let overcap = imp_cold_curse
        .iter()
        .find(|f| f.floor_key == "elem_overcap")
        .expect("elem_overcap implicated");
    assert_eq!(overcap.relevance, FloorRelevance::Primary);
    assert_eq!(
        overcap.floor_passed,
        Some(false),
        "Cold overcap +20% < +30% endgame floor must fail"
    );
    assert!(
        imp_cold_curse
            .iter()
            .any(|f| f.floor_key == "ailment:freeze")
    );

    // 4. Chaos Hit -> implicates chaos_max_hit + chaos_resist and includes PoE 2 2x Chaos-to-ES note
    let (imp_chaos_hit, _, _) = map_death_to_pass4_floors(
        DeathDamageType::Chaos,
        DeathDamageKind::Hit,
        &[],
        "balanced",
        "endgame",
        floors,
        Some(&p4_fail),
    );
    assert!(
        imp_chaos_hit
            .iter()
            .any(|f| f.floor_key == "chaos_max_hit" && f.relevance == FloorRelevance::Primary)
    );
    assert!(
        imp_chaos_hit
            .iter()
            .any(|f| f.floor_key == "chaos_resist" && f.relevance == FloorRelevance::Primary)
    );
    assert!(
        imp_chaos_hit[0].rationale.contains("2x Chaos damage"),
        "expected PoE 2 2x Chaos-to-ES rationale for non-CI ES build, got: {}",
        imp_chaos_hit[0].rationale
    );

    // 5. Physical DoT / Bleed -> implicates recovery + ailment:bleed as Primary
    let (imp_bleed, _, _) = map_death_to_pass4_floors(
        DeathDamageType::Physical,
        DeathDamageKind::Dot,
        &[],
        "balanced",
        "endgame",
        floors,
        Some(&p4_fail),
    );
    assert!(
        imp_bleed
            .iter()
            .any(|f| f.floor_key == "recovery" && f.relevance == FloorRelevance::Primary)
    );
    assert!(imp_bleed.iter().any(|f| f.floor_key == "ailment:bleed"
        && f.relevance == FloorRelevance::Primary
        && f.floor_passed == Some(false)));

    // 6. Chaos DoT / Poison -> implicates recovery + chaos_resist + ailment:poison as Primary
    let (imp_poison, _, _) = map_death_to_pass4_floors(
        DeathDamageType::Chaos,
        DeathDamageKind::Dot,
        &[],
        "balanced",
        "endgame",
        floors,
        Some(&p4_fail),
    );
    assert!(
        imp_poison
            .iter()
            .any(|f| f.floor_key == "recovery" && f.relevance == FloorRelevance::Primary)
    );
    assert!(
        imp_poison
            .iter()
            .any(|f| f.floor_key == "chaos_resist" && f.relevance == FloorRelevance::Primary)
    );
    assert!(imp_poison.iter().any(|f| f.floor_key == "ailment:poison"
        && f.relevance == FloorRelevance::Primary
        && f.floor_passed == Some(false)));

    // 7. Area mod recovery penalty adds recovery floor even on Fire Hit
    let (imp_no_regen, factors_no_regen, _) = map_death_to_pass4_floors(
        DeathDamageType::Fire,
        DeathDamageKind::Hit,
        &["Players cannot Regenerate Life, Mana or Energy Shield".to_string()],
        "balanced",
        "endgame",
        floors,
        Some(&p4_pass),
    );
    assert!(
        factors_no_regen
            .iter()
            .any(|s| s.contains("recovery penalty"))
    );
    assert!(imp_no_regen.iter().any(|f| f.floor_key == "recovery"));
}

// ===========================================================================
// 7. death-log: JSONL persistence + live Pass 4 + cached --audit-file cross-reference
// ===========================================================================

#[test]
fn death_log_appends_jsonl_with_live_pass4_and_audit_file() {
    let paths = workspace_paths();
    let spec_path = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let dir = tempdir().expect("tempdir");
    let log_file = dir.path().join("deaths.jsonl");

    // 1. Live Pass 4 cross-reference using shared PoB2 supervisor.
    {
        let mut sup = shared_supervisor()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let opts1 = DeathLogOptions {
            build_input: spec_path.display().to_string(),
            damage_type: DeathDamageType::Physical,
            kind: DeathDamageKind::Hit,
            source: "Pinnacle Boss Slam".to_string(),
            area_mods: vec!["Monsters have 40% increased Critical Strike Chance".to_string()],
            notes: Some("Missed dodge timing during phase 2".to_string()),
            profile: Some("balanced".to_string()),
            milestone: Some("endgame".to_string()),
            slug: None,
            audit_file: None,
            log_file: Some(log_file.clone()),
            no_eval: false,
        };

        let rep1 = record_death_with_supervisor(&paths, Some(&mut sup), &opts1)
            .expect("record live Pass 4 death");

        assert_eq!(rep1.entry.schema_version, DEATH_LOG_SCHEMA_VERSION);
        assert_eq!(rep1.entry.build_slug, "shadow-infiltrator-endgame");
        assert_eq!(rep1.entry.audit_source, "live_pass4");
        assert!(rep1.entry.timestamp_utc.ends_with('Z'));
        assert_eq!(rep1.entry.implicated_floors[0].floor_key, "phys_max_hit");
        assert!(
            rep1.entry.implicated_floors[0].current_value.is_some(),
            "live Pass 4 must populate measured PhysicalMaximumHitTaken"
        );
        assert_eq!(rep1.history.total_deaths, 1);
    }

    // 2. Write a real AuditReport JSON file and cross-reference via --audit-file (no worker boot!).
    let audit_report = shared_shadow_audit();
    let audit_json_path = dir.path().join("latest_audit.json");
    fs::write(
        &audit_json_path,
        serde_json::to_string_pretty(audit_report).unwrap(),
    )
    .expect("write audit json");

    let opts2 = DeathLogOptions {
        build_input: spec_path.display().to_string(),
        damage_type: DeathDamageType::Chaos,
        kind: DeathDamageKind::Dot,
        source: "Ritual Poison Clouds".to_string(),
        area_mods: vec!["Monsters Poison on Hit, -10% maximum Resistances".to_string()],
        notes: None,
        profile: None,
        milestone: None,
        slug: None,
        audit_file: Some(audit_json_path),
        log_file: Some(log_file.clone()),
        no_eval: false,
    };
    let rep2 = record_death(
        &paths,
        &opts2,
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("record death using cached audit file");

    assert_eq!(rep2.entry.audit_source, "audit_file");
    assert_eq!(rep2.entry.area_mods.len(), 2);
    assert_eq!(rep2.history.total_deaths, 2);
    assert_eq!(rep2.history.by_damage_type.get("physical"), Some(&1));
    assert_eq!(rep2.history.by_damage_type.get("chaos"), Some(&1));
    assert_eq!(rep2.history.by_kind.get("hit"), Some(&1));
    assert_eq!(rep2.history.by_kind.get("dot"), Some(&1));

    // Verify default_death_log_path resolves cleanly to <root>/builds/<slug>/deaths.jsonl.
    let expected_default = default_death_log_path(&paths, "shadow-infiltrator-endgame").unwrap();
    assert!(
        expected_default.ends_with(Path::new("builds/shadow-infiltrator-endgame/deaths.jsonl"))
    );

    // Verify raw JSONL file integrity: exactly 2 non-empty lines, each valid single-line JSON.
    let raw = fs::read_to_string(&log_file).expect("read deaths.jsonl");
    let lines: Vec<&str> = raw.lines().collect();
    assert_eq!(
        lines.len(),
        2,
        "deaths.jsonl must contain exactly 2 JSONL lines"
    );
    for line in &lines {
        let parsed: DeathLogEntry =
            serde_json::from_str(line).expect("each JSONL line must parse as DeathLogEntry");
        assert_eq!(parsed.build_slug, "shadow-infiltrator-endgame");
    }

    let entries = read_death_entries(&log_file).expect("read_death_entries");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].source, "Pinnacle Boss Slam");
    assert_eq!(entries[1].source, "Ritual Poison Clouds");
}

// ===========================================================================
// 8. CLI end-to-end: `poe2lab item-eval` (--item + stdin) and `poe2lab death-log`
// ===========================================================================

#[test]
fn cli_item_eval_and_death_log_end_to_end() {
    let spec_path = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let body_path = fixture_path("items/rare_body_spirit_and_unparsed.txt");

    let body_raw = fs::read_to_string(&body_path).expect("read body item text");
    let mut child = poe2lab_cmd()
        .args([
            "item-eval",
            "--build",
            &spec_path.display().to_string(),
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn poe2lab item-eval stdin");
    child
        .stdin
        .take()
        .expect("stdin pipe")
        .write_all(body_raw.as_bytes())
        .expect("write item to stdin");
    let out_stdin = child.wait_with_output().expect("wait item-eval stdin");
    assert!(
        out_stdin.status.success(),
        "item-eval stdin failed: stderr={}",
        String::from_utf8_lossy(&out_stdin.stderr)
    );
    let rep_stdin: ItemEvalReport =
        serde_json::from_slice(&out_stdin.stdout).expect("parse stdin item-eval JSON");
    assert_eq!(rep_stdin.item_source, ItemInputSource::Stdin);
    assert_eq!(rep_stdin.resolved_slot, "Body Armour");
    assert!(rep_stdin.has_unparsed_lines);
    assert!(!rep_stdin.unparsed_lines.is_empty());

    // 3. CLI `death-log --json` writing into a temp workspace root (`builds/<slug>/deaths.jsonl`)
    let dir = tempdir().expect("tempdir for death-log CLI");
    let log_file = dir
        .path()
        .join("builds/shadow-infiltrator-endgame/deaths.jsonl");
    let out_death = poe2lab_cmd()
        .args([
            "death-log",
            "--build",
            &spec_path.display().to_string(),
            "--damage-type",
            "fire",
            "--kind",
            "hit",
            "--source",
            "Boss Meteor Slam",
            "--area-mods",
            "Elemental Weakness, +90% Extra Fire Damage",
            "--notes",
            "One-shot through full ES",
            "--log-file",
            &log_file.display().to_string(),
            "--no-eval",
            "--json",
        ])
        .output()
        .expect("run poe2lab death-log --json");
    assert!(
        out_death.status.success(),
        "death-log failed: stderr={}",
        String::from_utf8_lossy(&out_death.stderr)
    );
    let rep_death: DeathLogReport =
        serde_json::from_slice(&out_death.stdout).expect("parse death-log JSON");
    assert_eq!(rep_death.entry.damage_type, DeathDamageType::Fire);
    assert_eq!(rep_death.entry.kind, DeathDamageKind::Hit);
    assert_eq!(rep_death.entry.build_slug, "shadow-infiltrator-endgame");
    assert_eq!(rep_death.entry.area_mods.len(), 2);
    assert_eq!(rep_death.history.total_deaths, 1);
    assert!(
        rep_death
            .entry
            .implicated_floors
            .iter()
            .any(|f| f.floor_key == "elem_max_hit" && f.relevance == FloorRelevance::Primary)
    );
    assert!(
        rep_death
            .entry
            .implicated_floors
            .iter()
            .any(|f| f.floor_key == "elem_overcap" && f.relevance == FloorRelevance::Primary),
        "Elemental Weakness area mod must elevate elem_overcap to Primary"
    );

    // 4. CLI `death-log` pretty-print mode (appends second JSONL entry to the same file)
    let out_death_pretty = poe2lab_cmd()
        .args([
            "death-log",
            "--build",
            &spec_path.display().to_string(),
            "--damage-type",
            "bleed",
            "--kind",
            "dot",
            "--source",
            "Map Boss Bleed",
            "--log-file",
            &log_file.display().to_string(),
            "--no-eval",
        ])
        .output()
        .expect("run poe2lab death-log pretty");
    assert!(
        out_death_pretty.status.success(),
        "death-log pretty failed: stderr={}",
        String::from_utf8_lossy(&out_death_pretty.stderr)
    );
    let pretty_stdout = String::from_utf8_lossy(&out_death_pretty.stdout);
    assert!(pretty_stdout.contains("poe2lab death-log:"));
    assert!(pretty_stdout.contains("ailment:bleed"));
    assert!(pretty_stdout.contains("2 total death(s) logged"));

    let entries = read_death_entries(&log_file).expect("read appended JSONL entries");
    assert_eq!(entries.len(), 2);
}

// ===========================================================================
// 9. F6 / H22: Sceptre on Wand+Focus (Weapon 2 primary + Tier C parity + Weapon 1 warning)
// ===========================================================================

#[test]
fn item_eval_sceptre_on_wand_focus_routes_weapon2_and_warns_on_weapon1() {
    let paths = workspace_paths();
    let spec_path = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let sceptre_raw = "\
Item Class: Sceptres
Rarity: RARE
Aura Baton
Rattling Sceptre
Quality: 20
LevelReq: 60
Implicits: 1
Grants Skill: Level 16 Skeletal Warrior Minion
+32% to Fire Resistance
+28% to Cold Resistance
+22 to Intelligence
";

    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let report = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &spec_path.display().to_string(),
        sceptre_raw,
        ItemInputSource::Inline,
        &ItemEvalOptions::default(),
    )
    .expect("item-eval sceptre on wand+focus");

    // Primary must route to Weapon 2 (off-hand) to pair cleanly with Wand in Weapon 1 without
    // triggering PoB2's CalcSetup.lua:1267 Sceptre-in-Weapon-1 off-hand unequip bug!
    assert_eq!(report.resolved_slot, "Weapon 2");
    assert_eq!(report.weapon_sets.len(), 2);
    assert_eq!(report.weapon_sets[0].weapon_set, 1);
    assert_eq!(report.weapon_sets[0].slot, "Weapon 2");
    assert_eq!(
        report.weapon_sets[0].replaced_item.as_deref(),
        Some("Aegis Prism, Tasalian Focus")
    );
    assert!(
        report.weapon_sets[0].warnings.is_empty(),
        "Weapon 2 Sceptre evaluation must have zero off-hand unequip warnings, got {:?}",
        report.weapon_sets[0].warnings
    );
    assert_eq!(report.weapon_sets[1].weapon_set, 2);
    assert_eq!(report.weapon_sets[1].slot, "Weapon 2 Swap");
    assert!(report.weapon_sets[1].warnings.is_empty());

    // Rattling Sceptre grants +100 base Spirit on both weapon sets.
    for ws in &report.weapon_sets {
        assert!(
            approx_eq(ws.spirit.spirit.delta, 100.0, 1e-6),
            "WS{} Sceptre in Weapon 2 should grant +100 Spirit, got {}",
            ws.weapon_set,
            ws.spirit.spirit.delta
        );
    }

    // Alternate comparison evaluates Weapon 1 / Weapon 1 Swap AND warns that PoB2's Tier A delta
    // falsely unequipped Weapon 2 Focus because `Sceptre` is missing from `weaponTypeInfo`.
    assert_eq!(report.alternate_slot_comparisons.len(), 1);
    let w1_alt = &report.alternate_slot_comparisons[0];
    assert_eq!(w1_alt.slot, "Weapon 1");
    assert_eq!(w1_alt.weapon_sets.len(), 2);
    assert!(
        w1_alt.weapon_sets[0]
            .warnings
            .iter()
            .any(|w| w.contains("Sceptre") && w.contains("Weapon 2") && w.contains("Focus")),
        "expected Sceptre Weapon 1 off-hand unequip warning on WS1, got {:?}",
        w1_alt.weapon_sets[0].warnings
    );
    assert!(
        w1_alt.weapon_sets[1]
            .warnings
            .iter()
            .any(|w| w.contains("Sceptre") && w.contains("Weapon 2 Swap") && w.contains("Focus")),
        "expected Sceptre Weapon 1 Swap off-hand unequip warning on WS2, got {:?}",
        w1_alt.weapon_sets[1].warnings
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("Sceptre") && w.contains("Weapon 2")),
        "report-level warnings must surface Sceptre off-hand unequip warning, got {:?}",
        report.warnings
    );

    // Explicit --slot "Weapon 1" must warn ONLY on WS1 (not WS2, where Weapon 1 is inactive).
    let explicit_w1 = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &spec_path.display().to_string(),
        sceptre_raw,
        ItemInputSource::Inline,
        &ItemEvalOptions {
            slot: Some("Weapon 1".to_string()),
            milestone: None,
        },
    )
    .expect("explicit Weapon 1 sceptre eval");
    assert_eq!(explicit_w1.resolved_slot, "Weapon 1");
    assert!(!explicit_w1.weapon_sets[0].warnings.is_empty());
    assert!(
        explicit_w1.weapon_sets[1].warnings.is_empty(),
        "WS2 must not emit a WS1-only off-hand warning, got {:?}",
        explicit_w1.weapon_sets[1].warnings
    );

    // Cross-check primary Weapon 2 candidate against a Tier C full reload with Sceptre in Weapon 2.
    let mut tier_c_spec = BuildSpec::from_file(&spec_path).expect("load shadow spec");
    for it in &mut tier_c_spec.items {
        if it.slot.as_deref() == Some("Weapon 2") || it.slot.as_deref() == Some("Weapon 2 Swap") {
            it.raw = sceptre_raw.to_string();
        }
    }
    let ctx = MilestoneContext::resolve_for_workspace(&tier_c_spec.meta.milestone, Some(&paths))
        .expect("resolve milestone ctx");
    let tier_c_xml = buildspec_to_xml(&tier_c_spec, &ctx).expect("render tier C XML");
    sup.load_xml(&tier_c_xml).expect("load tier C build");
    for ws_delta in &report.weapon_sets {
        let tier_c = sup
            .eval(Some(ws_delta.weapon_set), Some(ws_delta.main_socket_group))
            .expect("eval tier C ws");
        for (key, tier_a_val) in [
            ("Spirit", ws_delta.spirit.spirit.candidate),
            ("EnergyShield", ws_delta.max_hits.energy_shield.candidate),
            ("Life", ws_delta.max_hits.life.candidate),
            ("CombinedDPS", ws_delta.dps.combined_dps.candidate),
            ("FireResistOverCap", ws_delta.resists.fire_overcap.candidate),
        ] {
            let tier_c_val = tier_c.get_f64(key).expect("tier C key");
            assert!(
                approx_eq(tier_a_val, tier_c_val, 1e-5),
                "WS{} Sceptre Weapon 2 key {key}: Tier A ({tier_a_val}) != Tier C ({tier_c_val})",
                ws_delta.weapon_set
            );
        }
    }
}

// ===========================================================================
// 10. F6 / H22: Dual-wieldable 1H weapon (Weapon 2 alt) & Wand+Quiver remnant warning
// ===========================================================================

#[test]
fn item_eval_dual_wield_1h_weapon2_and_wand_quiver_remnant_warning() {
    let paths = workspace_paths();
    let duelist_spec = fixture_path("regress/duelist_maa_triset.toml");
    let sword_raw = "\
Item Class: One Hand Swords
Rarity: RARE
Duelist Fang
Imperial Sword
Quality: 20
LevelReq: 78
Implicits: 1
Rallies for 11% of Weapon Damage
125% increased Physical Damage
Adds 24 to 48 Physical Damage
18% increased Attack Speed
+28 to Strength
";

    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    // Duelist triset has WS1=Bow+Quiver, WS2=1H Sword+Shield, WS3=1H Mace (empty offhand).
    let sword_report = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &duelist_spec.display().to_string(),
        sword_raw,
        ItemInputSource::Inline,
        &ItemEvalOptions::default(),
    )
    .expect("item-eval 1H sword on duelist triset");

    // Primary is Hand 1 across all 3 weapon sets; WS1 warns about remnant Visceral Quiver.
    assert_eq!(sword_report.resolved_slot, "Weapon 1");
    assert_eq!(sword_report.weapon_sets.len(), 3);
    assert!(
        sword_report.weapon_sets[0]
            .warnings
            .iter()
            .any(|w| w.contains("Quiver") && w.contains("Weapon 2")),
        "replacing Bow on WS1 with 1H Sword must warn on remnant Quiver, got {:?}",
        sword_report.weapon_sets[0].warnings
    );
    assert!(sword_report.weapon_sets[1].warnings.is_empty());
    assert!(sword_report.weapon_sets[2].warnings.is_empty());

    // Alternate comparison includes dual-wield Weapon 2 ONLY on valid sets (WS2 & WS3, skipping WS1 Bow!).
    assert_eq!(sword_report.alternate_slot_comparisons.len(), 1);
    let dw_alt = &sword_report.alternate_slot_comparisons[0];
    let dw_slots: Vec<(u8, &str)> = dw_alt
        .weapon_sets
        .iter()
        .map(|w| (w.weapon_set, w.slot.as_str()))
        .collect();
    assert_eq!(
        dw_slots,
        vec![(2, "Weapon 2 Swap"), (3, "Weapon 2 Set 3")],
        "dual-wield alternate must target Weapon 2 Swap and Weapon 2 Set 3 (skipping WS1 Bow)"
    );

    // Wand replacing Bow on Duelist WS1 must warn about incompatible Quiver remnant (H22 #3).
    let wand_path = fixture_path("items/rare_wand_upgrade.txt");
    let (wand_raw, wand_src) = read_item_from_file(&wand_path).expect("read wand fixture");
    let wand_report = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &duelist_spec.display().to_string(),
        &wand_raw,
        wand_src,
        &ItemEvalOptions::default(),
    )
    .expect("item-eval wand on duelist triset");

    assert_eq!(wand_report.resolved_slot, "Weapon 1");
    assert!(
        wand_report.alternate_slot_comparisons.is_empty(),
        "Wand without Arcane Archery must not offer Weapon 2 alternate"
    );
    assert!(
        wand_report.weapon_sets[0]
            .warnings
            .iter()
            .any(|w| w.contains("Quiver") && w.contains("Wand") && w.contains("Weapon 2")),
        "Wand replacing Bow on WS1 must emit Wand+Quiver remnant warning, got {:?}",
        wand_report.weapon_sets[0].warnings
    );
    assert!(
        wand_report.weapon_sets[1].warnings.is_empty(),
        "Wand + Shield on WS2 is legal and must not warn, got {:?}",
        wand_report.weapon_sets[1].warnings
    );
    assert!(wand_report.weapon_sets[2].warnings.is_empty());
}

// ===========================================================================
// 11. F6 / H22: Empty allocated jewel socket discovered & prioritized over filled socket
// ===========================================================================

#[test]
fn item_eval_prioritizes_empty_allocated_jewel_socket_and_scans_all_sockets() {
    let paths = workspace_paths();
    let spec_path = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let jewel_path = fixture_path("items/pob_format_sapphire_jewel.txt");
    let (jewel_raw, jewel_src) = read_item_from_file(&jewel_path).expect("read sapphire jewel");

    // Clone Shadow spec and allocate the legal 6-node path to empty jewel socket 38296
    // (16387 -> 24958[Int] -> 41877[Int] -> 53958 -> 63517 -> 48974 -> 38296) while keeping
    // jewel socket 32671 filled with `jewel-sapphire-1`.
    let mut spec = BuildSpec::from_file(&spec_path).expect("load shadow spec");
    spec.tree
        .nodes
        .extend([24958, 41877, 53958, 63517, 48974, 38296]);
    spec.tree.attributes.int.extend([24958, 41877]);

    let dir = tempdir().expect("tempdir");
    let tmp_spec_path = dir.path().join("shadow_two_sockets.toml");
    fs::write(
        &tmp_spec_path,
        spec.to_toml_string().expect("serialize two-socket spec"),
    )
    .expect("write two-socket spec");

    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let report = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &tmp_spec_path.display().to_string(),
        &jewel_raw,
        jewel_src,
        &ItemEvalOptions::default(),
    )
    .expect("item-eval jewel with filled + empty sockets");

    // Empty allocated socket 38296 must be selected as primary, with filled socket 32671 as alternate!
    assert_eq!(report.slot_resolution, SlotResolutionKind::BaseLookup);
    assert_eq!(report.resolved_slot, "Jewel 38296");
    assert_eq!(
        report.replaced_item, None,
        "primary empty jewel socket must show replaced_item = None"
    );
    assert_eq!(report.alternate_slot_comparisons.len(), 1);
    assert_eq!(report.alternate_slot_comparisons[0].slot, "Jewel 32671");
    assert_eq!(
        report.alternate_slot_comparisons[0].weapon_sets[0]
            .replaced_item
            .as_deref(),
        Some("Dread Eye, Sapphire")
    );

    // Socketing into empty Jewel 38296 must yield strictly larger ES & DPS gains than replacing 32671.
    let empty_es_delta = report.weapon_sets[0].max_hits.energy_shield.delta;
    let filled_es_delta = report.alternate_slot_comparisons[0].weapon_sets[0]
        .max_hits
        .energy_shield
        .delta;
    let empty_dps_delta = report.weapon_sets[0].dps.combined_dps.delta;
    let filled_dps_delta = report.alternate_slot_comparisons[0].weapon_sets[0]
        .dps
        .combined_dps
        .delta;
    assert!(
        empty_es_delta > filled_es_delta && filled_es_delta > 0.0,
        "empty socket ES gain ({empty_es_delta}) must exceed filled replacement ({filled_es_delta})"
    );
    assert!(
        empty_dps_delta > filled_dps_delta && filled_dps_delta > 0.0,
        "empty socket DPS gain ({empty_dps_delta}) must exceed filled replacement ({filled_dps_delta})"
    );
}

// ===========================================================================
// 12. F6 / H22: Inactive Charm & empty Charm 1..3 slots + active-state deltas
// ===========================================================================

#[test]
fn item_eval_inactive_charm_scans_empty_slots_and_computes_active_deltas() {
    let paths = workspace_paths();
    let spec_path = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let ruby_charm_raw = "\
Item Class: Charms
Rarity: NORMAL
Ruby Charm
LevelReq: 5
Implicits: 1
Used when you take Fire damage from a Hit
";
    let sapphire_charm_raw = "\
Item Class: Charms
Rarity: NORMAL
Sapphire Charm
LevelReq: 5
Implicits: 1
Used when you take Cold damage from a Hit
";

    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    // 1. Shadow has inactive Charm 1 (Thawing), inactive Charm 2 (Staunching), and EMPTY Charm 3.
    let report = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &spec_path.display().to_string(),
        ruby_charm_raw,
        ItemInputSource::Inline,
        &ItemEvalOptions::default(),
    )
    .expect("item-eval inactive Ruby Charm");

    // Empty Charm 3 is prioritized first, and Charm 1 & Charm 2 are scanned as alternates.
    assert_eq!(report.resolved_slot, "Charm 3");
    assert_eq!(report.replaced_item, None);
    let alt_slots: Vec<&str> = report
        .alternate_slot_comparisons
        .iter()
        .map(|a| a.slot.as_str())
        .collect();
    assert_eq!(alt_slots, vec!["Charm 1", "Charm 2"]);

    // Every Charm slot must evaluate in active-state mode (`+25% FireRes` overcap, NOT 0.0!).
    for ws in &report.weapon_sets {
        assert!(
            ws.evaluated_active,
            "empty Charm 3 must set evaluated_active"
        );
        assert!(
            approx_eq(ws.resists.fire_overcap.delta, 25.0, 1e-6),
            "WS{} Ruby Charm in Charm 3 must add +25% Fire overcap, got {}",
            ws.weapon_set,
            ws.resists.fire_overcap.delta
        );
    }
    for alt in &report.alternate_slot_comparisons {
        for ws in &alt.weapon_sets {
            assert!(
                ws.evaluated_active,
                "inactive {} must set evaluated_active",
                alt.slot
            );
            assert!(
                approx_eq(ws.resists.fire_overcap.delta, 25.0, 1e-6),
                "WS{} Ruby Charm in {} must add +25% Fire overcap, got {}",
                ws.weapon_set,
                alt.slot,
                ws.resists.fire_overcap.delta
            );
        }
    }

    // 2. Replacing an INACTIVE Ruby Charm in Charm 1 with a Sapphire Charm must compute a true
    //    active-vs-active delta (-25% Fire overcap, +25% Cold overcap), NOT 0.0 or +25%/0%!
    let mut spec = BuildSpec::from_file(&spec_path).expect("load shadow spec");
    let c1 = spec
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Charm 1"))
        .expect("Charm 1 exists");
    c1.active = false;
    c1.raw = ruby_charm_raw.to_string();

    let dir = tempdir().expect("tempdir");
    let tmp_spec = dir.path().join("shadow_inactive_ruby_charm.toml");
    fs::write(
        &tmp_spec,
        spec.to_toml_string().expect("serialize ruby charm spec"),
    )
    .expect("write ruby charm spec");

    let swap_report = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &tmp_spec.display().to_string(),
        sapphire_charm_raw,
        ItemInputSource::Inline,
        &ItemEvalOptions {
            slot: Some("Charm 1".to_string()),
            milestone: None,
        },
    )
    .expect("item-eval Sapphire replacing inactive Ruby Charm 1");

    assert_eq!(swap_report.resolved_slot, "Charm 1");
    assert!(swap_report.weapon_sets[0].evaluated_active);
    assert!(
        approx_eq(
            swap_report.weapon_sets[0].resists.fire_overcap.delta,
            -25.0,
            1e-6
        ),
        "replacing inactive Ruby Charm with Sapphire must show -25% Fire overcap, got {}",
        swap_report.weapon_sets[0].resists.fire_overcap.delta
    );
    assert!(
        approx_eq(
            swap_report.weapon_sets[0].resists.cold_overcap.delta,
            25.0,
            1e-6
        ),
        "replacing inactive Ruby Charm with Sapphire must show +25% Cold overcap, got {}",
        swap_report.weapon_sets[0].resists.cold_overcap.delta
    );

    // 3. Inactive Flask (Flask 1) also evaluates in active-state mode (`evaluated_active = true`)
    //    using a PoB2-parsed `UsingFlask` mod line so the active delta is non-zero.
    let active_buff_life_flask_raw = "\
Item Class: Life Flasks
Rarity: MAGIC
Ultimate Life Flask
Quality: 20
+50% to Elemental Resistances during Effect
";
    let flask_report = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &spec_path.display().to_string(),
        active_buff_life_flask_raw,
        ItemInputSource::Inline,
        &ItemEvalOptions::default(),
    )
    .expect("item-eval inactive life flask");
    assert_eq!(flask_report.resolved_slot, "Flask 1");
    assert!(flask_report.weapon_sets[0].evaluated_active);
    assert!(
        approx_eq(
            flask_report.weapon_sets[0].resists.fire_overcap.delta,
            50.0,
            1e-6
        ) && approx_eq(
            flask_report.weapon_sets[0].resists.cold_overcap.delta,
            50.0,
            1e-6
        ) && approx_eq(
            flask_report.weapon_sets[0].resists.lightning_overcap.delta,
            50.0,
            1e-6
        ),
        "active-state inactive Flask 1 must reflect +50% elemental overcap (not 0.0), got fire={} cold={} light={}",
        flask_report.weapon_sets[0].resists.fire_overcap.delta,
        flask_report.weapon_sets[0].resists.cold_overcap.delta,
        flask_report.weapon_sets[0].resists.lightning_overcap.delta,
    );
}

// ===========================================================================
// 13. F6 / M10: item-eval honors workspace `profiles/milestones.toml` via shared loader
// ===========================================================================

#[test]
fn item_eval_honors_workspace_milestones_toml() {
    let real_paths = workspace_paths();
    let spec_path = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let helm_path = fixture_path("items/rare_helmet_upgrade.txt");
    let (helm_raw, helm_src) = read_item_from_file(&helm_path).expect("read helmet fixture");

    // Create a temp workspace with a custom `profiles/milestones.toml` setting early-maps
    // `resistance_penalty = -30` (instead of default `-60`).
    let tmp = tempdir().expect("temp workspace");
    fs::copy(real_paths.vendor_lock(), tmp.path().join("vendor.lock")).expect("copy vendor.lock");
    fs::create_dir_all(tmp.path().join("profiles")).expect("create profiles");
    fs::create_dir_all(tmp.path().join("tests/fixtures")).expect("create fixtures");
    fs::copy(
        real_paths.root.join("tests/fixtures/output_keys.json"),
        tmp.path().join("tests/fixtures/output_keys.json"),
    )
    .expect("copy output_keys.json");
    let raw_milestones = fs::read_to_string(real_paths.root.join("profiles/milestones.toml"))
        .expect("read milestones");
    let custom_milestones = raw_milestones.replacen(
        "[milestones.early-maps]\nname = \"early-maps\"\nlevel = 78\nact = 6\nquest_weapon_set_points = 24\nresistance_penalty = -60",
        "[milestones.early-maps]\nname = \"early-maps\"\nlevel = 78\nact = 6\nquest_weapon_set_points = 24\nresistance_penalty = -30",
        1,
    );
    assert_ne!(
        raw_milestones, custom_milestones,
        "milestone penalty replacement must match profiles/milestones.toml"
    );
    fs::write(
        tmp.path().join("profiles/milestones.toml"),
        custom_milestones,
    )
    .expect("write custom milestones.toml");
    let tmp_paths = WorkspacePaths::discover(Some(tmp.path())).expect("discover temp workspace");

    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let opts = ItemEvalOptions {
        slot: None,
        milestone: Some("early-maps".to_string()),
    };

    let default_rep = evaluate_item_with_supervisor(
        &real_paths,
        &mut sup,
        &spec_path.display().to_string(),
        &helm_raw,
        helm_src.clone(),
        &opts,
    )
    .expect("item-eval default early-maps");
    let custom_rep = evaluate_item_with_supervisor(
        &tmp_paths,
        &mut sup,
        &spec_path.display().to_string(),
        &helm_raw,
        helm_src,
        &opts,
    )
    .expect("item-eval custom early-maps");

    let base_fire_oc_diff = custom_rep.weapon_sets[0].resists.fire_overcap.base
        - default_rep.weapon_sets[0].resists.fire_overcap.base;
    assert!(
        approx_eq(base_fire_oc_diff, 30.0, 1e-6),
        "custom workspace milestones.toml (-30 vs -60 res penalty) must shift FireResistOverCap by +30, got {base_fire_oc_diff}"
    );
}

// ===========================================================================
// 14. F6 / H23 & L4: death-log stale active->relaxed cache, milestone validation,
//     XML file_stem worker-skip, share-code --build, and CLI `--area-mods "-12%..."`
// ===========================================================================

fn setup_isolated_death_log_workspace(
    real_paths: &WorkspacePaths,
) -> (tempfile::TempDir, WorkspacePaths) {
    let tmp = tempdir().expect("temp death-log workspace");
    fs::copy(real_paths.vendor_lock(), tmp.path().join("vendor.lock")).expect("copy vendor.lock");
    fs::create_dir_all(tmp.path().join("profiles")).expect("create profiles");
    for file in ["guardrails.toml", "milestones.toml"] {
        fs::copy(
            real_paths.root.join("profiles").join(file),
            tmp.path().join("profiles").join(file),
        )
        .expect("copy profile");
    }
    let tmp_paths = WorkspacePaths::discover(Some(tmp.path())).expect("discover temp workspace");
    (tmp, tmp_paths)
}

#[test]
fn death_log_recomputes_stale_active_to_relaxed_cache_and_rejects_milestone_mismatch() {
    let real_paths = workspace_paths();
    let spec_path = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let (tmp, tmp_paths) = setup_isolated_death_log_workspace(&real_paths);

    // Generate a real AuditReport baseline, then customize its Pass 4 snapshot to match the
    // exact H23 repro: `active/endgame` cache with Chaos Max Hit = 11010 (`passed: true` under
    // `active` 7000 floor), Phys Max Hit = 9200 (`passed: true` under `active` 6000 floor), and
    // Fire Max Hit = 22000 (`passed: true` under `active` 18000 floor).
    let mut audit_report = shared_shadow_audit().clone();
    audit_report.profile = "active".to_string();
    let p4 = audit_report
        .pass4_survivability
        .as_mut()
        .expect("pass4 present");
    p4.chaos_inoculation = false;
    for mh in &mut p4.max_hits {
        match mh.damage_type.as_str() {
            "Physical" => {
                mh.max_hit = 9_200.0;
                mh.floor = 6_000.0;
                mh.passed = true;
            }
            "Fire" => {
                mh.max_hit = 22_000.0;
                mh.floor = 18_000.0;
                mh.passed = true;
            }
            "Chaos" => {
                mh.max_hit = 11_010.0;
                mh.floor = 7_000.0;
                mh.passed = true;
            }
            _ => {}
        }
    }

    let slug_dir = tmp.path().join("builds/shadow-infiltrator-endgame");
    fs::create_dir_all(&slug_dir).expect("create slug dir");
    fs::write(
        slug_dir.join("latest_audit.json"),
        serde_json::to_string_pretty(&audit_report).unwrap(),
    )
    .expect("write active/endgame latest_audit.json");

    // 1. Evaluate Chaos Hit under `--profile relaxed` (Chaos floor = 12000):
    //    Must reuse matching-milestone cache (no LuaJIT boot!) AND recompute `floor_passed = false`!
    let chaos_rep = record_death(
        &tmp_paths,
        &DeathLogOptions {
            build_input: spec_path.display().to_string(),
            damage_type: DeathDamageType::Chaos,
            kind: DeathDamageKind::Hit,
            source: "Chaos Burst".to_string(),
            area_mods: vec![],
            notes: None,
            profile: Some("relaxed".to_string()),
            milestone: Some("endgame".to_string()),
            slug: None,
            audit_file: None,
            log_file: None,
            no_eval: false,
        },
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("record chaos death with stale active->relaxed cache");

    assert_eq!(chaos_rep.entry.audit_source, "cached_audit");
    assert_eq!(chaos_rep.entry.profile, "relaxed");
    let chaos_floor = chaos_rep
        .entry
        .implicated_floors
        .iter()
        .find(|f| f.floor_key == "chaos_max_hit")
        .expect("chaos_max_hit implicated");
    assert_eq!(chaos_floor.floor_value, Some(12_000.0));
    assert_eq!(chaos_floor.current_value, Some(11_010.0));
    assert_eq!(
        chaos_floor.floor_passed,
        Some(false),
        "11010 Chaos Max Hit must FAIL relaxed 12000 floor even though cached active audit had passed=true"
    );
    assert!(
        chaos_floor
            .finding_codes
            .contains(&"BELOW_CHAOS_MAX_HIT_FLOOR".to_string())
    );
    assert!(
        chaos_rep
            .entry
            .recommendation
            .contains("FAILS implicated Pass 4 floor"),
        "expected failing-floor recommendation, got: {}",
        chaos_rep.entry.recommendation
    );

    // Also verify Physical (9200 < 10000) and Fire (22000 < 25000) recompute to FAIL under relaxed.
    let phys_rep = record_death(
        &tmp_paths,
        &DeathLogOptions {
            build_input: spec_path.display().to_string(),
            damage_type: DeathDamageType::Physical,
            kind: DeathDamageKind::Hit,
            source: "Slam".to_string(),
            area_mods: vec![],
            notes: None,
            profile: Some("relaxed".to_string()),
            milestone: Some("endgame".to_string()),
            slug: None,
            audit_file: None,
            log_file: None,
            no_eval: false,
        },
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("record phys death under relaxed");
    let phys_floor = phys_rep
        .entry
        .implicated_floors
        .iter()
        .find(|f| f.floor_key == "phys_max_hit")
        .expect("phys_max_hit");
    assert_eq!(phys_floor.floor_passed, Some(false));
    assert!(
        phys_floor
            .finding_codes
            .contains(&"BELOW_PHYS_MAX_HIT_FLOOR".to_string())
    );

    let fire_rep = record_death(
        &tmp_paths,
        &DeathLogOptions {
            build_input: spec_path.display().to_string(),
            damage_type: DeathDamageType::Fire,
            kind: DeathDamageKind::Hit,
            source: "Meteor".to_string(),
            area_mods: vec![],
            notes: None,
            profile: Some("relaxed".to_string()),
            milestone: Some("endgame".to_string()),
            slug: None,
            audit_file: None,
            log_file: None,
            no_eval: false,
        },
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("record fire death under relaxed");
    let fire_floor = fire_rep
        .entry
        .implicated_floors
        .iter()
        .find(|f| f.floor_key == "elem_max_hit")
        .expect("elem_max_hit");
    assert_eq!(fire_floor.floor_passed, Some(false));
    assert!(
        fire_floor
            .finding_codes
            .contains(&"BELOW_ELEM_MAX_HIT_FLOOR".to_string())
    );

    // 2. Milestone mismatch: requesting `--milestone act6` against an `endgame` cached audit must
    //    reject the stale cache (never attaching endgame Pass 4 stats to an act6 death).
    let mismatch_rep = record_death_with_supervisor(
        &tmp_paths,
        None,
        &DeathLogOptions {
            build_input: spec_path.display().to_string(),
            damage_type: DeathDamageType::Chaos,
            kind: DeathDamageKind::Hit,
            source: "Act 6 Boss".to_string(),
            area_mods: vec![],
            notes: None,
            profile: Some("balanced".to_string()),
            milestone: Some("act6".to_string()),
            slug: None,
            audit_file: None,
            log_file: None,
            no_eval: true,
        },
    )
    .expect("milestone mismatch fallback");
    assert_eq!(mismatch_rep.entry.milestone, "act6");
    assert_eq!(mismatch_rep.entry.audit_source, "profile_floors_only");
    assert_eq!(mismatch_rep.entry.implicated_floors[0].current_value, None);
    assert_eq!(mismatch_rep.entry.implicated_floors[0].floor_passed, None);

    // 3. L4: XML build file (no `meta.slug`) with cached `builds/<file_stem>/latest_audit.json`
    //    must skip LuaJIT worker boot inside `record_death` (temp workspace has no `.runtime/`!).
    let xml_slug_dir = tmp.path().join("builds/xml-cached-build");
    fs::create_dir_all(&xml_slug_dir).expect("create xml slug dir");
    let xml_path = xml_slug_dir.join("xml-cached-build.xml");
    fs::copy(
        fixture_path("regress/shadow_infiltrator_savedb.xml"),
        &xml_path,
    )
    .expect("copy savedb xml");
    fs::write(
        xml_slug_dir.join("latest_audit.json"),
        serde_json::to_string_pretty(&audit_report).unwrap(),
    )
    .expect("write xml cached audit");

    let xml_rep = record_death(
        &tmp_paths,
        &DeathLogOptions {
            build_input: xml_path.display().to_string(),
            damage_type: DeathDamageType::Chaos,
            kind: DeathDamageKind::Hit,
            source: "Cached XML Boss".to_string(),
            area_mods: vec![],
            notes: None,
            profile: Some("relaxed".to_string()),
            milestone: None,
            slug: None,
            audit_file: None,
            log_file: None,
            no_eval: false,
        },
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("record_death with XML file_stem cache must skip LuaJIT boot");
    assert_eq!(xml_rep.entry.build_slug, "xml-cached-build");
    assert_eq!(xml_rep.entry.audit_source, "cached_audit");
    assert_eq!(
        xml_rep
            .entry
            .implicated_floors
            .iter()
            .find(|f| f.floor_key == "chaos_max_hit")
            .and_then(|f| f.floor_passed),
        Some(false)
    );
}

#[test]
fn death_log_share_code_build_and_cli_hyphen_area_mods() {
    let real_paths = workspace_paths();
    let (tmp, tmp_paths) = setup_isolated_death_log_workspace(&real_paths);

    // 1. H23 #4: `--build <share_code>` without `--slug` must NOT pass the long share code to
    //    `file_stem()` (which previously crashed with `ENAMETOOLONG` / os error 36).
    let xml_raw = fs::read_to_string(fixture_path("regress/shadow_infiltrator_savedb.xml"))
        .expect("read savedb xml");
    let share_code = encode_share_code(&xml_raw).expect("encode share code");
    assert!(
        share_code.len() > 300,
        "share code should exceed Linux NAME_MAX (255) to exercise ENAMETOOLONG guard; len={}",
        share_code.len()
    );

    let share_rep = record_death(
        &tmp_paths,
        &DeathLogOptions {
            build_input: share_code.clone(),
            damage_type: DeathDamageType::Fire,
            kind: DeathDamageKind::Hit,
            source: "Share Code Slam".to_string(),
            area_mods: vec!["-12% maximum resistances".to_string()],
            notes: None,
            profile: Some("balanced".to_string()),
            milestone: Some("endgame".to_string()),
            slug: None,
            audit_file: None,
            log_file: None,
            no_eval: true,
        },
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("record_death with raw share code and no --slug");

    assert_eq!(share_rep.entry.build_slug, "unnamed-build");
    assert_eq!(share_rep.entry.build_input, "<share_code>");
    assert!(
        tmp.path()
            .join("builds/unnamed-build/deaths.jsonl")
            .is_file(),
        "default log path for share-code build must be builds/unnamed-build/deaths.jsonl"
    );

    // 2. H23 #5: CLI `poe2lab death-log --area-mods "-12% maximum resistances"` must parse cleanly
    //    without clap rejecting leading-hyphen modifier values (plus share-code --build via CLI).
    let cli_log_file = tmp.path().join("cli_hyphen_deaths.jsonl");
    let out = poe2lab_cmd()
        .args([
            "death-log",
            "--build",
            &share_code,
            "--damage-type",
            "cold",
            "--kind",
            "hit",
            "--source",
            "Pinnacle Cold Nova",
            "--area-mods",
            "-12% maximum resistances",
            "--area-mods",
            "-10% to all maximum Resistances",
            "--log-file",
            &cli_log_file.display().to_string(),
            "--no-eval",
            "--json",
        ])
        .output()
        .expect("run poe2lab death-log with hyphenated --area-mods");

    assert!(
        out.status.success(),
        "death-log with leading-hyphen --area-mods failed (exit {:?}): stderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    let rep: DeathLogReport =
        serde_json::from_slice(&out.stdout).expect("parse death-log JSON output");
    assert_eq!(rep.entry.build_slug, "unnamed-build");
    assert_eq!(
        rep.entry.area_mods,
        vec![
            "-12% maximum resistances".to_string(),
            "-10% to all maximum Resistances".to_string(),
        ]
    );
    assert!(
        rep.entry
            .implicated_floors
            .iter()
            .any(|f| f.floor_key == "elem_overcap" && f.relevance == FloorRelevance::Primary),
        "-12% maximum resistances must elevate elem_overcap to Primary"
    );
}

#[test]
fn item_eval_active_charm_in_spec_does_not_double_toggle() {
    // Sanity check: when Charm 1 is ALREADY active=true in spec, replacing it with Sapphire Charm
    // evaluates active-vs-active directly without toggling it off.
    let paths = workspace_paths();
    let spec_path = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let mut spec = BuildSpec::from_file(&spec_path).expect("load shadow spec");
    spec.items
        .retain(|it| it.slot.as_deref() != Some("Charm 1"));
    spec.items.push(ItemSpec {
        key: "active-ruby-charm".to_string(),
        slot: Some("Charm 1".to_string()),
        active: true,
        build_enabler: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        mod_ranges: Default::default(),
        raw: "Rarity: NORMAL\nRuby Charm\nLevelReq: 5\nImplicits: 1\nUsed when you take Fire damage from a Hit\n".to_string(),
    });
    let dir = tempdir().expect("tempdir");
    let tmp_spec = dir.path().join("shadow_active_ruby.toml");
    fs::write(
        &tmp_spec,
        spec.to_toml_string().expect("serialize active ruby spec"),
    )
    .expect("write active ruby spec");

    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let rep = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &tmp_spec.display().to_string(),
        "Item Class: Charms\nRarity: NORMAL\nSapphire Charm\nLevelReq: 5\nImplicits: 1\nUsed when you take Cold damage from a Hit\n",
        ItemInputSource::Inline,
        &ItemEvalOptions::default(),
    )
    .expect("eval Sapphire on build with active Ruby Charm 1");

    // Because active_charm_count > 0, active Charm 1 is prioritized as primary (never silently
    // capped by a 1/2-charm belt limit), evaluated_active=false (already active in build),
    // and delta is exact -25% Fire / +25% Cold overcap!
    assert_eq!(rep.resolved_slot, "Charm 1");
    assert!(!rep.weapon_sets[0].evaluated_active);
    assert!(approx_eq(
        rep.weapon_sets[0].resists.fire_overcap.delta,
        -25.0,
        1e-6
    ));
    assert!(approx_eq(
        rep.weapon_sets[0].resists.cold_overcap.delta,
        25.0,
        1e-6
    ));
}

#[test]
fn audit_relic_rarity_and_shock_electrocute_death_types() {
    let relic_text = "Item Class: Amulets\nRarity: Relic\nAstramentis\nStellar Amulet\n--------\n+100 to all Attributes\n";
    assert!(
        matches!(
            poe2lab::copilot::classify_clipboard_payload(None, relic_text),
            poe2lab::copilot::ClipboardPayload::Poe2Item(_)
        ),
        "Relic rarity clipboard text must be accepted"
    );

    let floors = common::shared_guardrails()
        .get("balanced")
        .expect("balanced")
        .survivability_for_milestone("endgame")
        .expect("endgame floors");
    let (shock_implicated, _, _) = poe2lab::copilot::map_death_to_pass4_floors(
        poe2lab::copilot::DeathDamageType::Shock,
        poe2lab::copilot::DeathDamageKind::Hit,
        &[],
        "balanced",
        "endgame",
        floors,
        None,
    );
    assert!(
        shock_implicated
            .iter()
            .any(|f| f.floor_key == "ailment:shock" && f.relevance == FloorRelevance::Primary),
        "Shock death must implicate ailment:shock as Primary, got {shock_implicated:?}"
    );
    let (electro_implicated, _, _) = poe2lab::copilot::map_death_to_pass4_floors(
        poe2lab::copilot::DeathDamageType::Electrocute,
        poe2lab::copilot::DeathDamageKind::Hit,
        &[],
        "balanced",
        "endgame",
        floors,
        None,
    );
    assert!(
        electro_implicated.iter().any(|f| {
            f.floor_key == "ailment:electrocute" && f.relevance == FloorRelevance::Primary
        }),
        "Electrocute death must implicate ailment:electrocute as Primary, got {electro_implicated:?}"
    );
}

#[test]
fn item_eval_zero_charm_limit_warns_and_does_not_activate_charm() {
    let paths = workspace_paths();
    let spec_path = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let mut spec = BuildSpec::from_file(&spec_path).expect("load shadow spec");
    spec.items.retain(|it| it.slot.as_deref() != Some("Belt"));

    let dir = tempdir().expect("tempdir");
    let tmp_spec = dir.path().join("shadow_no_belt.toml");
    fs::write(
        &tmp_spec,
        spec.to_toml_string().expect("serialize no-belt spec"),
    )
    .expect("write no-belt spec");

    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let rep = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &tmp_spec.display().to_string(),
        "Item Class: Charms\nRarity: NORMAL\nRuby Charm\nLevelReq: 5\nImplicits: 1\nUsed when you take Fire damage from a Hit\n",
        ItemInputSource::Inline,
        &ItemEvalOptions::default(),
    )
    .expect("eval Ruby Charm on build with CharmLimit == 0");

    assert!(
        !rep.weapon_sets[0].evaluated_active,
        "CharmLimit == 0 must not toggle on a charm slot"
    );
    assert!(
        approx_eq(rep.weapon_sets[0].resists.fire_overcap.delta, 0.0, 1e-6),
        "inactive charm at CharmLimit == 0 must yield 0.0 fire overcap delta, got {}",
        rep.weapon_sets[0].resists.fire_overcap.delta
    );
    assert!(
        rep.warnings.iter().any(|w| w.contains("charm limit is 0")),
        "expected CharmLimit == 0 warning, got {:?}",
        rep.warnings
    );
    assert!(
        !rep.warnings
            .iter()
            .any(|w| w.contains("compare against an active charm slot")),
        "CharmLimit == 0 warning must not advise comparing against an active charm slot: {:?}",
        rep.warnings
    );
}

#[test]
fn death_log_implicate_recovery_accepts_life_flask_for_non_ci_and_rejects_for_ci() {
    let guardrails = common::shared_guardrails();
    let act2_floors = guardrails
        .get("balanced")
        .expect("balanced")
        .survivability_for_milestone("act2")
        .expect("act2 floors");

    let mut p4_flask = synthetic_pass4(true, true, true);
    p4_flask.chaos_inoculation = false;
    p4_flask.recovery.life_regen_recovery = 0.0;
    p4_flask.recovery.es_regen_recovery = 0.0;
    p4_flask.recovery.net_regen = 0.0;
    p4_flask.recovery.life_leech_rate = 0.0;
    p4_flask.recovery.es_leech_rate = 0.0;
    p4_flask.recovery.total_recovery_per_sec = 0.0;
    p4_flask.recovery.recovery_pct_of_pool = 0.0;
    p4_flask.recovery.life_flask_recovery = 400.0;

    let (imp_flask, _, _) = map_death_to_pass4_floors(
        DeathDamageType::Bleed,
        DeathDamageKind::Dot,
        &[],
        "balanced",
        "act2",
        act2_floors,
        Some(&p4_flask),
    );
    let rec_flask = imp_flask
        .iter()
        .find(|f| f.floor_key == "recovery")
        .expect("recovery floor implicated for Bleed DoT");
    assert_eq!(rec_flask.floor_passed, Some(true));
    assert!(
        !rec_flask
            .finding_codes
            .iter()
            .any(|c| c == "MISSING_RECOVERY_PLAN"),
        "non-CI build with life_flask_recovery > 0 must not emit MISSING_RECOVERY_PLAN: {:?}",
        rec_flask.finding_codes
    );

    let mut p4_ci = p4_flask.clone();
    p4_ci.chaos_inoculation = true;
    let (imp_ci, _, _) = map_death_to_pass4_floors(
        DeathDamageType::Bleed,
        DeathDamageKind::Dot,
        &[],
        "balanced",
        "act2",
        act2_floors,
        Some(&p4_ci),
    );
    let rec_ci = imp_ci
        .iter()
        .find(|f| f.floor_key == "recovery")
        .expect("recovery floor implicated for CI Bleed DoT");
    assert_eq!(rec_ci.floor_passed, Some(false));
    assert!(
        rec_ci
            .finding_codes
            .iter()
            .any(|c| c == "MISSING_RECOVERY_PLAN"),
        "CI build with zero continuous recovery and only life_flask_recovery must emit MISSING_RECOVERY_PLAN"
    );

    let mut p4_no_flask = p4_flask;
    p4_no_flask.recovery.life_flask_recovery = 0.0;
    let (imp_none, _, _) = map_death_to_pass4_floors(
        DeathDamageType::Bleed,
        DeathDamageKind::Dot,
        &[],
        "balanced",
        "act2",
        act2_floors,
        Some(&p4_no_flask),
    );
    let rec_none = imp_none
        .iter()
        .find(|f| f.floor_key == "recovery")
        .expect("recovery floor implicated when no flask");
    assert_eq!(rec_none.floor_passed, Some(false));
    assert!(
        rec_none
            .finding_codes
            .iter()
            .any(|c| c == "MISSING_RECOVERY_PLAN")
    );
}
