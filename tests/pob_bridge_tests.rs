use std::path::Path;
use std::time::Duration;

use poe2lab::config::WorkspacePaths;
use poe2lab::pob::{
    AttributeChoice, ConfigValue, DebugFaultKind, DeltaNodeAdd, DeltaOverride, MutateOp,
    PobSupervisor, WorkerError,
};

fn workspace_paths() -> WorkspacePaths {
    WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("discover workspace root")
}

/// Shadow build XML with:
/// - Shadow (`classInternalId="4"`), Assassin (`ascendancyInternalId="Shadow1"`), level 90
/// - Main tree: 44683 (start), 10364 (Attack Damage), 55342 (Attribute -> Str), 42857 (Attack Damage),
///   52980 (Evasion/ES), 44343 (Attribute -> Dex)
/// - Ascendancy (optional): 5162 (start), 10414 (unknown=true), 49159, 12799 (extra=true)
/// - Skill 1 (WS1, FullDPS): Fireball + Controlled Destruction (+ optional Persistent Ground II for Q8)
/// - Skill 2 (WS2, FullDPS): Ice Nova + Controlled Destruction
/// - Items: Ring 1 (Ruby Ring), Flask 1 (Ultimate Life Flask), Charm 1 (Ruby Charm)
fn shadow_fixture_xml(
    extra_nodes: &str,
    weapon_set_xml: &str,
    include_asc_coverage_nodes: bool,
    include_q8_support: bool,
    ring_extra_line: Option<&str>,
    charm_active: bool,
    enemy_is_boss: Option<&str>,
) -> String {
    let base_nodes = if include_asc_coverage_nodes {
        "44683,10364,55342,42857,52980,44343,5162,10414,49159,12799"
    } else {
        "44683,10364,55342,42857,52980,44343"
    };
    let nodes = if extra_nodes.is_empty() {
        base_nodes.to_string()
    } else {
        format!("{base_nodes},{extra_nodes}")
    };
    let asc_id = if include_asc_coverage_nodes {
        "Shadow1"
    } else {
        ""
    };
    let asc_name = if include_asc_coverage_nodes {
        "Assassin"
    } else {
        "None"
    };
    let q8_gem = if include_q8_support {
        r#"<Gem gemId="Metadata/Items/Gem/SupportGemDomainTwo" level="1" quality="0" enabled="true"/>"#
    } else {
        ""
    };
    let extra_ring_mod = ring_extra_line
        .map(|l| format!("\n{l}"))
        .unwrap_or_default();
    let boss_input = enemy_is_boss
        .map(|b| format!(r#"<Input name="enemyIsBoss" string="{b}"/>"#))
        .unwrap_or_default();

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="90" targetVersion="0_1" className="Shadow" ascendClassName="{asc_name}" mainSocketGroup="1" characterLevelAutoMode="false"/>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classInternalId="4" ascendancyInternalId="{asc_id}" nodes="{nodes}">
      {weapon_set_xml}
      <Sockets/>
      <Overrides>
        <AttributeOverride strNodes="55342" dexNodes="44343" intNodes=""/>
      </Overrides>
    </Spec>
  </Tree>
  <Skills activeSkillSet="1">
    <SkillSet id="1" title="Default">
      <Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gem/SkillGemFireball" level="20" quality="0" enabled="true"/>
        <Gem gemId="Metadata/Items/Gems/SupportGemControlledDestruction" level="1" quality="0" enabled="true"/>
        {q8_gem}
      </Skill>
      <Skill enabled="true" set1="false" set2="true" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gems/SkillGemIceNova" level="20" quality="0" enabled="true"/>
        <Gem gemId="Metadata/Items/Gems/SupportGemControlledDestruction" level="1" quality="0" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="1" weaponSet="1">
    <Item id="1">
Rarity: RARE
Test Band
Ruby Ring
Implicits: 1
+25% to Fire Resistance
+50 to maximum Life{extra_ring_mod}
    </Item>
    <Item id="2">
Rarity: UNIQUE
Melting Maelstrom
Ultimate Mana Flask
Effect is not removed when Unreserved Mana is Filled
200% increased Duration
    </Item>
    <Item id="3">
Rarity: NORMAL
Ruby Charm
    </Item>
    <Item id="4">
Rarity: NORMAL
Rawhide Belt
Implicits: 2
Has 1 Charm Slot
30% increased Life Recovery from Flasks
    </Item>
    <ItemSet id="1" title="Default" weaponSet="1">
      <Slot name="Ring 1" itemId="1"/>
      <Slot name="Belt" itemId="4"/>
      <Slot name="Flask 2" itemId="2" active="false"/>
      <Slot name="Charm 1" itemId="3" active="{charm_active}"/>
    </ItemSet>
  </Items>
  <Config activeConfigSet="1">
    <ConfigSet id="1" title="Default">
      {boss_input}
    </ConfigSet>
  </Config>
</PathOfBuilding2>
"#
    )
}

fn assert_close(label: &str, actual: f64, expected: f64) {
    let tol = (expected.abs() * 1e-6).max(1e-6);
    assert!(
        (actual - expected).abs() <= tol,
        "{label}: actual={actual} expected={expected} (diff={}, tol={tol})",
        (actual - expected).abs()
    );
}

#[test]
fn load_eval_save_xml_and_runtime_coverage() {
    let mut sup = PobSupervisor::with_defaults(workspace_paths()).expect("spawn supervisor");

    let xml = shadow_fixture_xml(
        "",
        "",
        true,
        true,
        Some("+99 to Imaginary Frobnication"),
        false,
        Some("Boss"),
    );

    let loaded = sup.load_xml(&xml).expect("clean load");
    assert_eq!(loaded.state_id, 1);
    assert!(!loaded.applied_state.has_mismatches());
    assert_eq!(loaded.applied_state.class_name, "Shadow");
    assert_eq!(loaded.applied_state.class_internal_id, Some(4));
    assert_eq!(loaded.applied_state.ascend_internal_id, "Shadow1");
    assert_eq!(loaded.applied_state.level, 90);
    assert_eq!(
        loaded.applied_state.attribute_choices.get(&55342).map(String::as_str),
        Some("Strength")
    );
    assert_eq!(
        loaded.applied_state.attribute_choices.get(&44343).map(String::as_str),
        Some("Dexterity")
    );
    assert!(loaded.applied_state.unassigned_attribute_nodes.is_empty());
    assert_eq!(
        loaded.applied_state.non_default_config.get("enemyIsBoss"),
        Some(&ConfigValue::String("Boss".to_string()))
    );

    // Passive coverage (§2.5): Assassin node 10414 is unknown, node 12799 has partial/extra.
    let cov = &loaded.applied_state.coverage;
    let p_10414 = cov
        .passives
        .iter()
        .find(|p| p.node_id == 10414)
        .expect("expected Assassin node 10414 in passive coverage");
    assert!(p_10414.unknown);
    assert!(!p_10414.unparsed_lines.is_empty());

    let p_12799 = cov
        .passives
        .iter()
        .find(|p| p.node_id == 12799)
        .expect("expected Assassin node 12799 in passive coverage");
    assert!(p_12799.extra);
    assert!(!p_12799.partial_lines.is_empty());

    // Item coverage (§2.5): Ring 1 has our intentionally unparsed mod line.
    let ring_cov = cov
        .items
        .iter()
        .find(|i| i.slot == "Ring 1")
        .expect("expected Ring 1 in item coverage");
    assert!(
        ring_cov
            .unparsed_lines
            .iter()
            .any(|l| l.contains("Imaginary Frobnication")),
        "unparsed_lines={:?}",
        ring_cov.unparsed_lines
    );

    // Q8 gem/support runtime coverage: Persistent Ground II has unmapped stat lines.
    let gem_cov = cov
        .gems
        .iter()
        .find(|g| g.gem_id.as_deref() == Some("Metadata/Items/Gem/SupportGemDomainTwo"))
        .expect("expected Persistent Ground II in Q8 gem coverage");
    assert!(gem_cov.is_support);
    assert!(!gem_cov.unsupported_lines.is_empty());

    // Evaluate main output.
    let eval1 = sup.eval(None, None).expect("eval base state");
    assert_eq!(eval1.state_id, 1);
    assert_eq!(eval1.weapon_set, 1);
    assert_eq!(eval1.main_socket_group, 1);
    let life = eval1.get_f64("Life").expect("Life output");
    let full_dps = eval1.get_f64("FullDPS").expect("FullDPS output");
    let total_dps = eval1.get_f64("TotalDPS").expect("TotalDPS output");
    assert!(life > 500.0, "unexpected Life={life}");
    assert!(total_dps > 0.0, "unexpected TotalDPS={total_dps}");
    assert!(full_dps > total_dps, "FullDPS ({full_dps}) should include both Fireball and Ice Nova");

    // Save XML via build:SaveDB and verify reload reproduces identical key outputs.
    let saved_xml = sup.save_xml().expect("save_xml");
    assert!(saved_xml.contains("<PathOfBuilding2>"));
    assert!(saved_xml.contains("Shadow1"));

    let reloaded = sup.load_xml(&saved_xml).expect("reload saved XML");
    assert_eq!(reloaded.state_id, 2);
    let eval2 = sup.eval(None, None).expect("eval reloaded state");
    for key in ["Life", "EnergyShield", "Evasion", "Str", "Dex", "Int", "FireResist", "TotalDPS", "FullDPS"] {
        assert_close(
            key,
            eval2.get_f64(key).unwrap_or_else(|| panic!("missing {key} in eval2")),
            eval1.get_f64(key).unwrap_or_else(|| panic!("missing {key} in eval1")),
        );
    }

    sup.shutdown().expect("clean shutdown");
}

#[test]
fn tier_a_delta_matches_tier_c_load_including_weapon_sets_and_rep_item() {
    let mut sup = PobSupervisor::with_defaults(workspace_paths()).expect("spawn supervisor");

    let base_xml = shadow_fixture_xml("", "", false, false, None, false, None);
    sup.load_xml(&base_xml).expect("load base build");

    let base_ws1 = sup.eval(Some(1), None).expect("eval WS1");
    let base_ws2 = sup.eval(Some(2), None).expect("eval WS2");
    let base_es_ws1 = base_ws1.get_f64("EnergyShield").expect("ES WS1");
    let base_es_ws2 = base_ws2.get_f64("EnergyShield").expect("ES WS2");
    let base_ev_ws1 = base_ws1.get_f64("Evasion").expect("Evasion WS1");
    let base_ev_ws2 = base_ws2.get_f64("Evasion").expect("Evasion WS2");
    let base_fire_res = base_ws1.get_f64("FireResist").expect("FireResist");
    let base_life = base_ws1.get_f64("Life").expect("Life");
    let base_dps_g1 = base_ws1.get_f64("TotalDPS").expect("TotalDPS group 1");

    // Replacement ring with higher Life, higher Fire Resist, and one unparsed line.
    let upgrade_ring_raw = "\
Rarity: RARE
Upgrade Band
Ruby Ring
Implicits: 1
+30% to Fire Resistance
+110 to maximum Life
+42 to Nonexistent Quantum Stat";

    // Build an ordered batch of Tier A overrides:
    // 0: add node 18970 (Evasion & ES) in Weapon Set 2, evaluated on WS 1 (should NOT change ES/Evasion!)
    // 1: add node 18970 (Evasion & ES) in Weapon Set 2, evaluated on WS 2 (SHOULD change ES/Evasion!)
    // 2: remove node 52980 (+8 Evasion, +5 ES)
    // 3: replace Ring 1 with upgrade_ring_raw
    // 4: toggle Charm 1 (Ruby Charm: +25% Fire Resist)
    // 5: toggle Flask 1 (Ultimate Life Flask)
    // 6: switch main_socket_group to 2 (Ice Nova)
    let overrides = vec![
        DeltaOverride {
            add_nodes: Some(vec![DeltaNodeAdd::new(18970, 2)]),
            weapon_set: Some(1),
            ..Default::default()
        },
        DeltaOverride {
            add_nodes: Some(vec![DeltaNodeAdd::new(18970, 2)]),
            weapon_set: Some(2),
            ..Default::default()
        },
        DeltaOverride {
            remove_nodes: Some(vec![52980]),
            ..Default::default()
        },
        DeltaOverride {
            rep_slot_name: Some("Ring 1".to_string()),
            rep_item_raw: Some(upgrade_ring_raw.to_string()),
            ..Default::default()
        },
        DeltaOverride {
            toggle_charm: Some("Charm 1".to_string()),
            ..Default::default()
        },
        DeltaOverride {
            toggle_flask: Some("Flask 2".to_string()),
            ..Default::default()
        },
        DeltaOverride {
            main_socket_group: Some(2),
            ..Default::default()
        },
    ];

    let forward = sup.delta(&overrides).expect("forward delta batch");
    assert_eq!(forward.len(), overrides.len());

    // Reverse order must produce identical results (order independence + clean allocMode restore).
    let rev_overrides: Vec<DeltaOverride> = overrides.iter().cloned().rev().collect();
    let backward = sup.delta(&rev_overrides).expect("backward delta batch");
    assert_eq!(backward.len(), overrides.len());
    for (idx, (fwd, bwd)) in forward.iter().zip(backward.iter().rev()).enumerate() {
        for key in ["Life", "EnergyShield", "Evasion", "FireResist", "TotalDPS", "FullDPS"] {
            assert_close(
                &format!("order_independence[{idx}].{key}"),
                fwd.get_f64(key).unwrap_or(0.0),
                bwd.get_f64(key).unwrap_or(0.0),
            );
        }
    }

    // Verify WS2 add_nodes affected WS2 and left WS1 untouched.
    assert_close("ws2_add_on_ws1_es", forward[0].get_f64("EnergyShield").unwrap(), base_es_ws1);
    assert_close("ws2_add_on_ws1_ev", forward[0].get_f64("Evasion").unwrap(), base_ev_ws1);
    assert!(
        forward[1].get_f64("EnergyShield").unwrap() > base_es_ws2
            || forward[1].get_f64("Evasion").unwrap() > base_ev_ws2,
        "adding node 18970 in WS2 must increase ES or Evasion on WS2"
    );

    // Verify remove_nodes lowered ES/Evasion.
    assert!(forward[2].get_f64("EnergyShield").unwrap() < base_es_ws1);
    assert!(forward[2].get_f64("Evasion").unwrap() < base_ev_ws1);

    // Verify repItem increased Life and FireResist and surfaced unparsed mod line.
    assert!(
        forward[3].get_f64("Life").unwrap() > base_life,
        "upgraded ring must increase Life"
    );
    assert_close("rep_ring_fire_res", forward[3].get_f64("FireResist").unwrap(), base_fire_res + 5.0);
    let rep_cov = forward[3]
        .rep_item_coverage
        .as_ref()
        .expect("expected rep_item_coverage for unparsed line");
    assert!(
        rep_cov
            .unparsed_lines
            .iter()
            .any(|l| l.contains("Nonexistent Quantum Stat"))
    );

    // Verify toggle_charm increased FireResist by +25%.
    assert_close(
        "toggle_charm_fire_res",
        forward[4].get_f64("FireResist").unwrap(),
        base_fire_res + 25.0,
    );

    // Verify toggle_flask turned on Mana Flask recovery (Melting Maelstrom).
    assert!(
        forward[5].get_f64("ManaRecovery").unwrap_or(0.0)
            > base_ws1.get_f64("ManaRecovery").unwrap_or(0.0),
        "toggling Mana Flask must increase ManaRecovery"
    );

    // Verify main_socket_group=2 evaluated Ice Nova instead of Fireball.
    let dps_g2 = forward[6].get_f64("TotalDPS").unwrap();
    assert!((dps_g2 - base_dps_g1).abs() > 1e-3, "group 2 DPS should differ from group 1");

    // --- Tier A vs Tier C parity checks ---

    // 1. Tier C load with node 18970 in WeaponSet2 must equal Tier A delta forward[0] (WS1) and forward[1] (WS2).
    let tier_c_ws2_xml = shadow_fixture_xml(
        "18970",
        r#"<WeaponSet2 nodes="18970"/>"#,
        false,
        false,
        None,
        false,
        None,
    );
    sup.load_xml(&tier_c_ws2_xml).expect("Tier C WS2 load");
    let tier_c_on_ws1 = sup.eval(Some(1), None).expect("Tier C eval WS1");
    let tier_c_on_ws2 = sup.eval(Some(2), None).expect("Tier C eval WS2");
    for key in ["Life", "EnergyShield", "Evasion", "FireResist", "Str", "Dex", "Int", "TotalDPS", "FullDPS"] {
        assert_close(
            &format!("tier_a_vs_c_ws2_on_ws1.{key}"),
            forward[0].get_f64(key).unwrap(),
            tier_c_on_ws1.get_f64(key).unwrap(),
        );
        assert_close(
            &format!("tier_a_vs_c_ws2_on_ws2.{key}"),
            forward[1].get_f64(key).unwrap(),
            tier_c_on_ws2.get_f64(key).unwrap(),
        );
    }

    // 2. Tier C load with upgraded Ring 1 must equal Tier A delta forward[3].
    let tier_c_ring_xml = base_xml.replace(
        "+25% to Fire Resistance\n+50 to maximum Life",
        "+30% to Fire Resistance\n+110 to maximum Life\n+42 to Nonexistent Quantum Stat",
    );
    sup.load_xml(&tier_c_ring_xml).expect("Tier C ring load");
    let tier_c_ring_eval = sup.eval(Some(1), None).expect("Tier C ring eval");
    for key in ["Life", "EnergyShield", "Evasion", "FireResist", "TotalDPS", "FullDPS", "TotalEHP"] {
        assert_close(
            &format!("tier_a_vs_c_rep_item.{key}"),
            forward[3].get_f64(key).unwrap(),
            tier_c_ring_eval.get_f64(key).unwrap(),
        );
    }

    // 3. Tier C load with Charm 1 active must equal Tier A delta forward[4].
    let tier_c_charm_xml = shadow_fixture_xml("", "", false, false, None, true, None);
    sup.load_xml(&tier_c_charm_xml).expect("Tier C charm load");
    let tier_c_charm_eval = sup.eval(Some(1), None).expect("Tier C charm eval");
    for key in ["Life", "FireResist", "TotalEHP", "FireMaximumHitTaken"] {
        assert_close(
            &format!("tier_a_vs_c_charm.{key}"),
            forward[4].get_f64(key).unwrap(),
            tier_c_charm_eval.get_f64(key).unwrap(),
        );
    }

    sup.shutdown().expect("clean shutdown");
}

#[test]
fn tier_b_mutate_supports_all_operations() {
    let mut sup = PobSupervisor::with_defaults(workspace_paths()).expect("spawn supervisor");

    let base_xml = shadow_fixture_xml("", "", false, false, None, false, None);
    let init = sup.load_xml(&base_xml).expect("load base build");
    let init_eval = sup.eval(None, None).expect("initial eval");
    let init_str = init_eval.get_f64("Str").expect("Str");
    let init_int = init_eval.get_f64("Int").expect("Int");
    let init_dps = init_eval.get_f64("TotalDPS").expect("TotalDPS");

    // 1. move_node_weapon_set: move leaf node 42857 from Set 0 to Weapon Set 2.
    let m1 = sup
        .mutate(MutateOp::MoveNodeWeaponSet {
            node_id: 42857,
            weapon_set: 2,
        })
        .expect("move_node_weapon_set");
    assert_eq!(m1.state_id, init.state_id + 1);
    let moved = m1
        .applied_state
        .kept_passives
        .iter()
        .find(|p| p.node_id == 42857)
        .expect("node 42857 kept");
    assert_eq!(moved.alloc_mode, 2);

    // 2. set_attribute_choice: switch node 55342 from Strength to Intelligence.
    let m2 = sup
        .mutate(MutateOp::SetAttributeChoice {
            node_id: 55342,
            attribute: AttributeChoice::Intelligence,
        })
        .expect("set_attribute_choice");
    assert_eq!(m2.state_id, m1.state_id + 1);
    assert_eq!(
        m2.applied_state.attribute_choices.get(&55342).map(String::as_str),
        Some("Intelligence")
    );
    let after_attr = sup.eval(None, None).expect("eval after attr swap");
    assert_close("str_after_swap", after_attr.get_f64("Str").unwrap(), init_str - 5.0);
    assert_close("int_after_swap", after_attr.get_f64("Int").unwrap(), init_int + 5.0);

    // 3. swap_gem: swap support gem 2 in group 1 from Controlled Destruction to Elemental Focus,
    //    then append a 3rd gem and remove it.
    let m3 = sup
        .mutate(MutateOp::SwapGem {
            group_index: 1,
            gem_index: 2,
            gem_id: Some("Metadata/Items/Gems/SupportGemElementalFocus".to_string()),
            level: Some(1),
            quality: Some(0),
            enabled: Some(true),
            variant_id: None,
        })
        .expect("swap_gem");
    assert_eq!(m3.state_id, m2.state_id + 1);
    assert!(m3.applied_state.unresolved_gems.is_empty());
    let after_gem = sup.eval(None, None).expect("eval after swap_gem");
    let swapped_dps = after_gem.get_f64("TotalDPS").expect("TotalDPS after swap");
    assert!(
        (swapped_dps - init_dps).abs() > 1e-3,
        "swapping Controlled Destruction -> Elemental Focus should change Fireball DPS ({init_dps} vs {swapped_dps})"
    );

    // Remove support gem 2 -> DPS should drop.
    let m3_rm = sup
        .mutate(MutateOp::SwapGem {
            group_index: 1,
            gem_index: 2,
            gem_id: None,
            level: None,
            quality: None,
            enabled: None,
            variant_id: None,
        })
        .expect("remove gem via swap_gem");
    assert_eq!(m3_rm.state_id, m3.state_id + 1);
    let unlinked_dps = sup.eval(None, None).expect("eval unlinked").get_f64("TotalDPS").unwrap();
    assert!(unlinked_dps < swapped_dps, "removing support gem must reduce DPS");

    // 4. set_config: enemyIsBoss defaults to "Pinnacle" in PoB2 1.0 (ConfigOptions.lua:2014).
    //    Switching to "None" lowers enemy resistances -> higher DPS, then reset restores default.
    let m4 = sup
        .mutate(MutateOp::SetConfig {
            name: "enemyIsBoss".to_string(),
            value: Some(ConfigValue::String("None".to_string())),
        })
        .expect("set_config None");
    assert_eq!(
        m4.applied_state.non_default_config.get("enemyIsBoss"),
        Some(&ConfigValue::String("None".to_string()))
    );
    let non_boss_dps = sup.eval(None, None).expect("eval None").get_f64("TotalDPS").unwrap();
    assert!(
        non_boss_dps > unlinked_dps,
        "non-boss enemy resistances should yield higher DPS than default Pinnacle ({non_boss_dps} vs {unlinked_dps})"
    );

    let m5 = sup
        .mutate(MutateOp::SetConfig {
            name: "enemyIsBoss".to_string(),
            value: None,
        })
        .expect("reset enemyIsBoss to default");
    assert!(!m5.applied_state.non_default_config.contains_key("enemyIsBoss"));
    let reset_dps = sup.eval(None, None).expect("eval reset").get_f64("TotalDPS").unwrap();
    assert_close("dps_after_config_reset", reset_dps, unlinked_dps);

    sup.shutdown().expect("clean shutdown");
}

#[test]
fn silent_failure_detection_catches_dropped_passives_nil_gems_and_bad_items() {
    let mut sup = PobSupervisor::with_defaults(workspace_paths()).expect("spawn supervisor");

    // Load a known-good build first so we can verify mismatches do NOT corrupt base state.
    let good_xml = shadow_fixture_xml("", "", false, false, None, false, None);
    sup.load_xml(&good_xml).expect("load good base build");
    let good_life = sup.eval(None, None).unwrap().get_f64("Life").unwrap();

    // 1. Disconnected passive (26725 is a real jewel socket far from Shadow start).
    let disconnected_xml = shadow_fixture_xml("26725", "", false, false, None, false, None);
    let err = sup
        .load_xml(&disconnected_xml)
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

    // 2. Weapon-set path violation (§2.4): Set 2 node 42857 behind Set 1 node 10364.
    let ws_violation_xml = shadow_fixture_xml(
        "",
        r#"<WeaponSet1 nodes="10364"/><WeaponSet2 nodes="42857"/>"#,
        false,
        false,
        None,
        false,
        None,
    );
    let err = sup
        .load_xml(&ws_violation_xml)
        .expect_err("weapon-set path violation must return APPLIED_STATE_MISMATCH");
    match err {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                report.dropped_passives.contains(&42857),
                "expected 42857 in dropped_passives, got {:?}",
                report.dropped_passives
            );
        }
        other => panic!("expected AppliedStateMismatch, got {other:?}"),
    }

    // 3. Unassigned generic attribute node (omit 55342 from AttributeOverride).
    let unassigned_attr_xml = good_xml.replace(
        r#"strNodes="55342" dexNodes="44343""#,
        r#"strNodes="" dexNodes="44343""#,
    );
    let err = sup
        .load_xml(&unassigned_attr_xml)
        .expect_err("unassigned attribute node must return APPLIED_STATE_MISMATCH");
    match err {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                report.unassigned_attribute_nodes.contains(&55342),
                "expected 55342 in unassigned_attribute_nodes, got {:?}",
                report.unassigned_attribute_nodes
            );
        }
        other => panic!("expected AppliedStateMismatch, got {other:?}"),
    }

    // 4. Unknown gemId -> gemData == nil (§2.4).
    let bad_gem_xml = good_xml.replace(
        "Metadata/Items/Gems/SupportGemControlledDestruction",
        "Metadata/Items/Gems/SupportGemCompletelyBogus123",
    );
    let err = sup
        .load_xml(&bad_gem_xml)
        .expect_err("unknown gemId must return APPLIED_STATE_MISMATCH");
    match err {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                !report.unresolved_gems.is_empty(),
                "expected unresolved_gems to be non-empty"
            );
            assert!(
                report
                    .unresolved_gems
                    .iter()
                    .any(|g| g.gem_id.as_deref() == Some("Metadata/Items/Gems/SupportGemCompletelyBogus123")),
                "unresolved_gems={:?}",
                report.unresolved_gems
            );
        }
        other => panic!("expected AppliedStateMismatch, got {other:?}"),
    }

    // 5. Unequipped / invalid item slot (Ruby Ring placed in Helmet slot).
    let bad_slot_xml = good_xml.replace(r#"name="Ring 1""#, r#"name="Helmet""#);
    let err = sup
        .load_xml(&bad_slot_xml)
        .expect_err("invalid slot item must return APPLIED_STATE_MISMATCH");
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

    // Supervisor must remain alive (0 restarts) and restored to good_xml.
    assert_eq!(sup.restart_count(), 0);
    let restored_life = sup.eval(None, None).expect("eval restored base").get_f64("Life").unwrap();
    assert_close("restored_life_after_mismatches", restored_life, good_life);

    sup.shutdown().expect("clean shutdown");
}

#[test]
fn forced_lua_error_inflate_and_timeout_poison_restart_and_recover() {
    let mut sup = PobSupervisor::with_defaults(workspace_paths()).expect("spawn supervisor");

    let base_xml = shadow_fixture_xml("", "", false, false, None, false, None);
    sup.load_xml(&base_xml).expect("load base build");
    let orig_pid = sup.worker_pid().expect("worker pid");
    let orig_eval = sup.eval(None, None).expect("initial eval");
    let orig_life = orig_eval.get_f64("Life").expect("Life");
    let orig_dps = orig_eval.get_f64("FullDPS").expect("FullDPS");

    // 1. Forced Lua runtime error poisons worker, spawns a new process, and reloads base XML.
    let err = sup
        .trigger_debug_fault(DebugFaultKind::LuaError {
            message: Some("boom from test".to_string()),
        })
        .expect_err("forced Lua error must fail");
    match err {
        WorkerError::Poisoned { reason, recovered } => {
            assert!(recovered, "worker should recover cleanly: {reason}");
            assert!(reason.contains("boom from test"), "reason={reason}");
        }
        other => panic!("expected WorkerError::Poisoned, got {other:?}"),
    }
    assert_eq!(sup.restart_count(), 1);
    let pid_after_lua_err = sup.worker_pid().expect("new pid");
    assert_ne!(pid_after_lua_err, orig_pid, "restarted worker must have a new PID");

    let eval_after_lua = sup.eval(None, None).expect("next eval must succeed immediately");
    assert_close("life_after_lua_recovery", eval_after_lua.get_f64("Life").unwrap(), orig_life);
    assert_close("dps_after_lua_recovery", eval_after_lua.get_f64("FullDPS").unwrap(), orig_dps);

    // 2. Calling disabled Inflate() fails loudly (§6.2) and triggers clean poison/recovery.
    let err = sup
        .trigger_debug_fault(DebugFaultKind::Inflate)
        .expect_err("Inflate must raise a loud error");
    match err {
        WorkerError::Poisoned { reason, recovered } => {
            assert!(recovered, "worker should recover after Inflate guard: {reason}");
            assert!(reason.contains("Inflate is disabled"), "reason={reason}");
        }
        other => panic!("expected WorkerError::Poisoned, got {other:?}"),
    }
    assert_eq!(sup.restart_count(), 2);

    // 3. Request timeout poisons worker and recovers cleanly.
    sup.set_request_timeout(Duration::from_millis(150));
    let err = sup
        .trigger_debug_fault(DebugFaultKind::BusyWait { ms: 600 })
        .expect_err("busy_wait exceeding request_timeout must time out");
    match err {
        WorkerError::Poisoned { reason, recovered } => {
            assert!(recovered, "worker should recover after timeout: {reason}");
            assert!(reason.contains("timed out"), "reason={reason}");
        }
        other => panic!("expected WorkerError::Poisoned, got {other:?}"),
    }
    sup.set_request_timeout(Duration::from_secs(30));
    assert_eq!(sup.restart_count(), 3);

    let eval_after_timeout = sup.eval(None, None).expect("eval after timeout recovery");
    assert_close(
        "life_after_timeout_recovery",
        eval_after_timeout.get_f64("Life").unwrap(),
        orig_life,
    );
    assert_close(
        "dps_after_timeout_recovery",
        eval_after_timeout.get_f64("FullDPS").unwrap(),
        orig_dps,
    );

    // 4. Malformed XML in load_xml poisons + reloads previous valid base XML.
    let err = sup
        .load_xml("<NotPathOfBuilding2><Broken")
        .expect_err("malformed XML must poison");
    match err {
        WorkerError::Poisoned { recovered, .. } => assert!(recovered),
        other => panic!("expected WorkerError::Poisoned, got {other:?}"),
    }
    assert_eq!(sup.restart_count(), 4);
    let eval_after_bad_xml = sup.eval(None, None).expect("eval after bad XML recovery");
    assert_close(
        "life_after_bad_xml_recovery",
        eval_after_bad_xml.get_f64("Life").unwrap(),
        orig_life,
    );

    sup.shutdown().expect("clean shutdown");
}

#[test]
fn mutate_error_and_mismatch_recovery_and_state_id_checks() {
    let paths = workspace_paths();

    // 1. Supervisor rejects eval/delta/mutate/save_xml before any build is loaded.
    let mut sup = PobSupervisor::with_defaults(paths.clone()).expect("spawn supervisor");
    assert!(matches!(sup.eval(None, None), Err(WorkerError::NoBuildLoaded)));
    assert!(matches!(sup.delta(&[]), Err(WorkerError::NoBuildLoaded)));
    assert!(matches!(sup.save_xml(), Err(WorkerError::NoBuildLoaded)));

    let base_xml = shadow_fixture_xml("", "", false, false, None, false, None);
    let loaded = sup.load_xml(&base_xml).expect("load base build");
    let base_life = sup.eval(None, None).unwrap().get_f64("Life").unwrap();

    // 2. Mutating node 10364 (parent of Set 0 nodes 42857 and 55342) to WS1 breaks connectivity
    //    for its Set 0 children, causing PoB2 to drop them -> AppliedStateMismatch + clean reload.
    let err = sup
        .mutate(MutateOp::MoveNodeWeaponSet {
            node_id: 10364,
            weapon_set: 1,
        })
        .expect_err("breaking Set 0 connectivity via mutate must fail with AppliedStateMismatch");
    match err {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                report.dropped_passives.contains(&42857) && report.dropped_passives.contains(&55342),
                "expected 42857 and 55342 in dropped_passives, got {:?}",
                report.dropped_passives
            );
        }
        other => panic!("expected AppliedStateMismatch, got {other:?}"),
    }
    assert_eq!(sup.restart_count(), 1);
    assert_close(
        "life_after_mutate_mismatch_recovery",
        sup.eval(None, None).expect("eval after recovery").get_f64("Life").unwrap(),
        base_life,
    );

    // 3. Swapping an unknown gem via Tier B mutate triggers AppliedStateMismatch + clean reload.
    let err = sup
        .mutate(MutateOp::SwapGem {
            group_index: 1,
            gem_index: 2,
            gem_id: Some("Metadata/Items/Gems/SupportGemNonExistentXYZ".to_string()),
            level: Some(1),
            quality: Some(0),
            enabled: Some(true),
            variant_id: None,
        })
        .expect_err("unknown gem in swap_gem must trigger AppliedStateMismatch");
    match err {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(!report.unresolved_gems.is_empty());
        }
        other => panic!("expected AppliedStateMismatch, got {other:?}"),
    }
    assert_eq!(sup.restart_count(), 2);

    // 4. Invalid mutation (non-allocated node) poisons & recovers cleanly.
    let err = sup
        .mutate(MutateOp::MoveNodeWeaponSet {
            node_id: 999_999,
            weapon_set: 1,
        })
        .expect_err("invalid mutate must poison worker");
    match err {
        WorkerError::Poisoned { recovered, .. } => assert!(recovered),
        other => panic!("expected WorkerError::Poisoned, got {other:?}"),
    }
    assert_eq!(sup.restart_count(), 3);
    assert_close(
        "life_after_invalid_mutate_recovery",
        sup.eval(None, None).expect("eval after recovery").get_f64("Life").unwrap(),
        base_life,
    );

    sup.shutdown().expect("clean shutdown");

    // 5. Direct PobWorker enforces monotonic state_id matching (STATE_ID_MISMATCH).
    let mut worker =
        poe2lab::pob::PobWorker::spawn(&paths, Duration::from_secs(30)).expect("spawn raw worker");
    let loaded_raw = worker
        .load(&base_xml, Duration::from_secs(30))
        .expect("raw load");
    assert_eq!(loaded_raw.state_id, loaded.state_id);
    let stale_err = worker
        .eval(loaded_raw.state_id + 99, None, None, Duration::from_secs(10))
        .expect_err("stale state_id must fail");
    match stale_err {
        WorkerError::Protocol { code, .. } => assert_eq!(code, "STATE_ID_MISMATCH"),
        other => panic!("expected STATE_ID_MISMATCH protocol error, got {other:?}"),
    }
    worker.shutdown().expect("clean raw worker shutdown");
}
