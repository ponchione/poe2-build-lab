use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use poe2lab::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml};
use poe2lab::config::WorkspacePaths;
use poe2lab::copilot::{
    DEATH_LOG_SCHEMA_VERSION, DeathDamageKind, DeathDamageType, DeathLogEntry, DeathLogOptions,
    DeathLogReport, FloorRelevance, ItemEvalOptions, ItemEvalReport, ItemInputSource,
    SlotResolutionKind, default_death_log_path, evaluate_item_with_supervisor,
    map_death_to_pass4_floors, read_death_entries, read_item_from_file, record_death,
    record_death_with_supervisor,
};
use poe2lab::guardrails::{
    AilmentAnswerCheck, AuditOptions, GuardrailsFile, MaxHitCheck, Pass4SurvivabilityReport,
    RecoverySummary, ResistCheck, run_audit,
};
use poe2lab::pob::PobSupervisor;
use tempfile::tempdir;

fn workspace_paths() -> WorkspacePaths {
    WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("discover workspace paths")
}

fn fixture_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(rel)
}

fn shared_supervisor() -> &'static Mutex<PobSupervisor> {
    static SUP: OnceLock<Mutex<PobSupervisor>> = OnceLock::new();
    SUP.get_or_init(|| {
        let sup = PobSupervisor::new(
            workspace_paths(),
            Duration::from_secs(30),
            Duration::from_secs(30),
        )
        .expect("spawn shared PoB2 supervisor");
        Mutex::new(sup)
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

    let mut sup = shared_supervisor().lock().unwrap_or_else(|e| e.into_inner());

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
                ws.attributes.deficits_after.iter().any(|d| d.contains("Int")),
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
            ("PhysicalMaximumHitTaken", ws_delta.max_hits.physical.candidate),
            ("FireMaximumHitTaken", ws_delta.max_hits.fire.candidate),
            ("ColdMaximumHitTaken", ws_delta.max_hits.cold.candidate),
            ("LightningMaximumHitTaken", ws_delta.max_hits.lightning.candidate),
            ("ChaosMaximumHitTaken", ws_delta.max_hits.chaos.candidate),
            ("FireResist", ws_delta.resists.fire.candidate),
            ("FireResistOverCap", ws_delta.resists.fire_overcap.candidate),
            ("Int", ws_delta.attributes.int_val.candidate),
            ("Spirit", ws_delta.spirit.spirit.candidate),
            ("SpiritUnreserved", ws_delta.spirit.spirit_unreserved.candidate),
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

    let mut sup = shared_supervisor().lock().unwrap_or_else(|e| e.into_inner());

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

    assert_eq!(auto_report.slot_resolution, SlotResolutionKind::ItemClassHeader);
    assert_eq!(auto_report.weapon_sets.len(), 2);
    assert_eq!(auto_report.weapon_sets[0].weapon_set, 1);
    assert_eq!(auto_report.weapon_sets[0].slot, "Weapon 1");
    assert_eq!(auto_report.weapon_sets[1].weapon_set, 2);
    assert_eq!(auto_report.weapon_sets[1].slot, "Weapon 1 Swap");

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

    assert_eq!(explicit_report.slot_resolution, SlotResolutionKind::Explicit);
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

    let mut sup = shared_supervisor().lock().unwrap_or_else(|e| e.into_inner());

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
    assert_eq!(auto_report.alternate_slot_comparisons[0].weapon_sets.len(), 2);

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

    let mut sup = shared_supervisor().lock().unwrap_or_else(|e| e.into_inner());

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
        body_report.unparsed_lines.iter().any(|l| {
            l.contains("Lightning Damage from Hits also Contributes to Flammability")
        }),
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

    let mut sup = shared_supervisor().lock().unwrap_or_else(|e| e.into_inner());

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
                detail: if bleed_ok { "Staunching Charm" } else { "missing bleed answer" }.to_string(),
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
    let paths = workspace_paths();
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails");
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
    assert!(imp_phys_fail[0].finding_codes.contains(&"BELOW_PHYS_MAX_HIT_FLOOR".to_string()));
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
    assert!(imp_cold_curse.iter().any(|f| f.floor_key == "ailment:freeze"));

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
    assert!(imp_chaos_hit.iter().any(|f| f.floor_key == "chaos_max_hit" && f.relevance == FloorRelevance::Primary));
    assert!(imp_chaos_hit.iter().any(|f| f.floor_key == "chaos_resist" && f.relevance == FloorRelevance::Primary));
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
    assert!(imp_bleed.iter().any(|f| f.floor_key == "recovery" && f.relevance == FloorRelevance::Primary));
    assert!(imp_bleed.iter().any(|f| f.floor_key == "ailment:bleed" && f.relevance == FloorRelevance::Primary && f.floor_passed == Some(false)));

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
    assert!(imp_poison.iter().any(|f| f.floor_key == "recovery" && f.relevance == FloorRelevance::Primary));
    assert!(imp_poison.iter().any(|f| f.floor_key == "chaos_resist" && f.relevance == FloorRelevance::Primary));
    assert!(imp_poison.iter().any(|f| f.floor_key == "ailment:poison" && f.relevance == FloorRelevance::Primary && f.floor_passed == Some(false)));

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
    assert!(factors_no_regen.iter().any(|s| s.contains("recovery penalty")));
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
        let mut sup = shared_supervisor().lock().unwrap_or_else(|e| e.into_inner());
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
    let audit_report = run_audit(
        &paths,
        &spec_path.display().to_string(),
        &AuditOptions {
            profile: Some("balanced".to_string()),
            milestone: Some("endgame".to_string()),
            strict_ws_pool: true,
            skip_starter_gear: true,
        },
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("run quick audit for cached audit fixture");
    let audit_json_path = dir.path().join("latest_audit.json");
    fs::write(
        &audit_json_path,
        serde_json::to_string_pretty(&audit_report).unwrap(),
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
    assert!(expected_default.ends_with(Path::new("builds/shadow-infiltrator-endgame/deaths.jsonl")));

    // Verify raw JSONL file integrity: exactly 2 non-empty lines, each valid single-line JSON.
    let raw = fs::read_to_string(&log_file).expect("read deaths.jsonl");
    let lines: Vec<&str> = raw.lines().collect();
    assert_eq!(lines.len(), 2, "deaths.jsonl must contain exactly 2 JSONL lines");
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
    let bin = env!("CARGO_BIN_EXE_poe2lab");
    let spec_path = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let helm_path = fixture_path("items/rare_helmet_upgrade.txt");
    let body_path = fixture_path("items/rare_body_spirit_and_unparsed.txt");

    // 1. CLI `item-eval --item <file> --json`
    let out_file = Command::new(bin)
        .args([
            "item-eval",
            "--build",
            &spec_path.display().to_string(),
            "--item",
            &helm_path.display().to_string(),
            "--json",
        ])
        .output()
        .expect("run poe2lab item-eval --item --json");
    assert!(
        out_file.status.success(),
        "item-eval --item failed: stderr={}",
        String::from_utf8_lossy(&out_file.stderr)
    );
    let rep_file: ItemEvalReport =
        serde_json::from_slice(&out_file.stdout).expect("parse item-eval JSON output");
    assert_eq!(rep_file.resolved_slot, "Helmet");
    assert_eq!(rep_file.weapon_sets.len(), 2);
    assert!(matches!(rep_file.item_source, ItemInputSource::File { .. }));
    assert!(!rep_file.has_unparsed_lines);

    // 2. CLI `item-eval` reading raw item text from stdin + surfacing unparsed lines
    let body_raw = fs::read_to_string(&body_path).expect("read body item text");
    let mut child = Command::new(bin)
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
    let log_file = dir.path().join("builds/shadow-infiltrator-endgame/deaths.jsonl");
    let out_death = Command::new(bin)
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
    let out_death_pretty = Command::new(bin)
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

#[test]
fn death_log_uses_default_builds_slug_path_and_cached_audit() {
    let real_paths = workspace_paths();
    let spec_path = fixture_path("regress/shadow_infiltrator_endgame.toml");

    // Set up an isolated temporary workspace root with vendor.lock + profiles/ + cached latest_audit.json.
    let tmp = tempdir().expect("temp workspace root");
    fs::copy(
        real_paths.vendor_lock(),
        tmp.path().join("vendor.lock"),
    )
    .expect("copy vendor.lock");
    fs::create_dir_all(tmp.path().join("profiles")).expect("create profiles dir");
    for file in ["guardrails.toml", "milestones.toml"] {
        fs::copy(
            real_paths.root.join("profiles").join(file),
            tmp.path().join("profiles").join(file),
        )
        .expect("copy profile");
    }

    // Create a cached AuditReport at <tmp>/builds/shadow-infiltrator-endgame/latest_audit.json.
    let slug_dir = tmp.path().join("builds").join("shadow-infiltrator-endgame");
    fs::create_dir_all(&slug_dir).expect("create builds/<slug>");
    let audit_report = run_audit(
        &real_paths,
        &spec_path.display().to_string(),
        &AuditOptions {
            profile: Some("balanced".to_string()),
            milestone: Some("endgame".to_string()),
            strict_ws_pool: true,
            skip_starter_gear: true,
        },
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("run audit for cached latest_audit.json");
    fs::write(
        slug_dir.join("latest_audit.json"),
        serde_json::to_string_pretty(&audit_report).unwrap(),
    )
    .expect("write latest_audit.json");

    let tmp_paths = WorkspacePaths::discover(Some(tmp.path())).expect("discover temp workspace");

    // Call record_death WITHOUT --log-file and WITHOUT --audit-file:
    // must auto-discover builds/<slug>/latest_audit.json and write builds/<slug>/deaths.jsonl!
    let opts = DeathLogOptions {
        build_input: spec_path.display().to_string(),
        damage_type: DeathDamageType::Cold,
        kind: DeathDamageKind::Hit,
        source: "Simulacrum Cold Burst".to_string(),
        area_mods: vec!["Players have -10% to all maximum Resistances".to_string()],
        notes: Some("testing default builds/<slug>/deaths.jsonl path".to_string()),
        profile: None,
        milestone: None,
        slug: None,
        audit_file: None,
        log_file: None,
        no_eval: false,
    };

    let rep = record_death(
        &tmp_paths,
        &opts,
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("record_death into default builds/<slug>/deaths.jsonl");

    let expected_log = slug_dir.join("deaths.jsonl");
    assert!(
        expected_log.is_file(),
        "must create default builds/<slug>/deaths.jsonl at {}",
        expected_log.display()
    );
    assert_eq!(rep.log_path, expected_log.display().to_string());
    assert_eq!(rep.entry.audit_source, "cached_audit");
    assert_eq!(rep.entry.build_slug, "shadow-infiltrator-endgame");
    assert!(
        rep.entry
            .implicated_floors
            .iter()
            .any(|f| f.floor_key == "elem_max_hit" && f.current_value.is_some()),
        "cached audit Pass 4 must populate measured Cold Max Hit"
    );

    let entries = read_death_entries(&expected_log).expect("read default deaths.jsonl");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].source, "Simulacrum Cold Burst");
}
