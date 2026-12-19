mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use poe2lab::config::{
    WslBuildPlannerCandidate, pure_windows_to_wsl_path, select_best_build_planner_candidate,
};
use poe2lab::pob::{
    AttributeChoice, ConfigValue, DebugFaultKind, DeltaNodeAdd, DeltaOverride, MutateOp,
    OutputScalar, PobSupervisor, WorkerError,
};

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
    let mut sup = common::shared_supervisor().lock().expect("lock supervisor");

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
    assert!(loaded.state_id >= 1);
    assert!(!loaded.applied_state.has_mismatches());
    assert_eq!(loaded.applied_state.class_name, "Shadow");
    assert_eq!(loaded.applied_state.class_internal_id, Some(4));
    assert_eq!(loaded.applied_state.ascend_internal_id, "Shadow1");
    assert_eq!(loaded.applied_state.level, 90);
    assert_eq!(
        loaded
            .applied_state
            .attribute_choices
            .get(&55342)
            .map(String::as_str),
        Some("Strength")
    );
    assert_eq!(
        loaded
            .applied_state
            .attribute_choices
            .get(&44343)
            .map(String::as_str),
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

    let eval1 = sup.eval(None, None).expect("eval base state");
    assert_eq!(eval1.state_id, loaded.state_id);
    assert_eq!(eval1.weapon_set, 1);
    assert_eq!(eval1.main_socket_group, 1);
    let life = eval1.get_f64("Life").expect("Life output");
    let full_dps = eval1.get_f64("FullDPS").expect("FullDPS output");
    let total_dps = eval1.get_f64("TotalDPS").expect("TotalDPS output");
    assert!(life > 500.0, "unexpected Life={life}");
    assert!(total_dps > 0.0, "unexpected TotalDPS={total_dps}");
    assert!(
        full_dps > total_dps,
        "FullDPS ({full_dps}) should include both Fireball and Ice Nova"
    );

    let saved_xml = sup.save_xml().expect("save_xml");
    assert!(saved_xml.contains("<PathOfBuilding2>"));
    assert!(saved_xml.contains("Shadow1"));

    let reloaded = sup.load_xml(&saved_xml).expect("reload saved XML");
    assert_eq!(reloaded.state_id, loaded.state_id + 1);
    let eval2 = sup.eval(None, None).expect("eval reloaded state");
    for key in [
        "Life",
        "EnergyShield",
        "Evasion",
        "Str",
        "Dex",
        "Int",
        "FireResist",
        "TotalDPS",
        "FullDPS",
    ] {
        assert_close(
            key,
            eval2
                .get_f64(key)
                .unwrap_or_else(|| panic!("missing {key} in eval2")),
            eval1
                .get_f64(key)
                .unwrap_or_else(|| panic!("missing {key} in eval1")),
        );
    }
}

#[test]
fn tier_a_delta_matches_tier_c_load_including_weapon_sets_and_rep_item() {
    let mut sup = common::shared_supervisor().lock().expect("lock supervisor");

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
        for key in [
            "Life",
            "EnergyShield",
            "Evasion",
            "FireResist",
            "TotalDPS",
            "FullDPS",
        ] {
            assert_close(
                &format!("order_independence[{idx}].{key}"),
                fwd.get_f64(key).unwrap_or(0.0),
                bwd.get_f64(key).unwrap_or(0.0),
            );
        }
    }

    // Verify WS2 add_nodes affected WS2 and left WS1 untouched.
    assert_close(
        "ws2_add_on_ws1_es",
        forward[0].get_f64("EnergyShield").unwrap(),
        base_es_ws1,
    );
    assert_close(
        "ws2_add_on_ws1_ev",
        forward[0].get_f64("Evasion").unwrap(),
        base_ev_ws1,
    );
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
    assert_close(
        "rep_ring_fire_res",
        forward[3].get_f64("FireResist").unwrap(),
        base_fire_res + 5.0,
    );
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
    assert!(
        (dps_g2 - base_dps_g1).abs() > 1e-3,
        "group 2 DPS should differ from group 1"
    );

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
    for key in [
        "Life",
        "EnergyShield",
        "Evasion",
        "FireResist",
        "Str",
        "Dex",
        "Int",
        "TotalDPS",
        "FullDPS",
    ] {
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
    for key in [
        "Life",
        "EnergyShield",
        "Evasion",
        "FireResist",
        "TotalDPS",
        "FullDPS",
        "TotalEHP",
    ] {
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
}

#[test]
fn tier_b_mutate_supports_all_operations() {
    let mut sup = common::shared_supervisor().lock().expect("lock supervisor");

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
        m2.applied_state
            .attribute_choices
            .get(&55342)
            .map(String::as_str),
        Some("Intelligence")
    );
    let after_attr = sup.eval(None, None).expect("eval after attr swap");
    assert_close(
        "str_after_swap",
        after_attr.get_f64("Str").unwrap(),
        init_str - 5.0,
    );
    assert_close(
        "int_after_swap",
        after_attr.get_f64("Int").unwrap(),
        init_int + 5.0,
    );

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
    let unlinked_dps = sup
        .eval(None, None)
        .expect("eval unlinked")
        .get_f64("TotalDPS")
        .unwrap();
    assert!(
        unlinked_dps < swapped_dps,
        "removing support gem must reduce DPS"
    );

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
    let non_boss_dps = sup
        .eval(None, None)
        .expect("eval None")
        .get_f64("TotalDPS")
        .unwrap();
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
    assert!(
        !m5.applied_state
            .non_default_config
            .contains_key("enemyIsBoss")
    );
    let reset_dps = sup
        .eval(None, None)
        .expect("eval reset")
        .get_f64("TotalDPS")
        .unwrap();
    assert_close("dps_after_config_reset", reset_dps, unlinked_dps);
}

#[test]
fn forced_lua_error_inflate_and_timeout_poison_restart_and_recover() {
    let mut sup =
        PobSupervisor::with_defaults(common::workspace_paths()).expect("spawn supervisor");

    let base_xml = shadow_fixture_xml("", "", false, false, None, false, None);
    sup.load_xml(&base_xml).expect("load base build");
    let orig_pid = sup.worker_pid().expect("worker pid");
    let orig_eval = sup.eval(None, None).expect("initial eval");
    let orig_life = orig_eval.get_f64("Life").expect("Life");
    let orig_dps = orig_eval.get_f64("FullDPS").expect("FullDPS");

    let err = sup
        .trigger_debug_fault(DebugFaultKind::Inflate)
        .expect_err("Inflate must raise a loud error");
    match err {
        WorkerError::Poisoned { reason, recovered } => {
            assert!(
                recovered,
                "worker should recover after Inflate guard: {reason}"
            );
            assert!(reason.contains("Inflate is disabled"), "reason={reason}");
        }
        other => panic!("expected WorkerError::Poisoned, got {other:?}"),
    }
    assert_eq!(sup.restart_count(), 1);
    let pid_after_inflate = sup.worker_pid().expect("new pid");
    assert_ne!(
        pid_after_inflate, orig_pid,
        "restarted worker must have a new PID"
    );

    let eval_after_inflate = sup.eval(None, None).expect("eval after Inflate recovery");
    assert_close(
        "life_after_inflate_recovery",
        eval_after_inflate.get_f64("Life").unwrap(),
        orig_life,
    );
    assert_close(
        "dps_after_inflate_recovery",
        eval_after_inflate.get_f64("FullDPS").unwrap(),
        orig_dps,
    );

    let err = sup
        .load_xml("<NotPathOfBuilding2><Broken")
        .expect_err("malformed XML must poison");
    match err {
        WorkerError::Poisoned { recovered, .. } => assert!(recovered),
        other => panic!("expected WorkerError::Poisoned, got {other:?}"),
    }
    assert_eq!(sup.restart_count(), 2);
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
    let paths = common::workspace_paths();

    // 1. Supervisor rejects eval/delta/mutate/save_xml before any build is loaded.
    let mut sup = PobSupervisor::with_defaults(paths.clone()).expect("spawn supervisor");
    assert!(matches!(
        sup.eval(None, None),
        Err(WorkerError::NoBuildLoaded)
    ));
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
                report.dropped_passives.contains(&42857)
                    && report.dropped_passives.contains(&55342),
                "expected 42857 and 55342 in dropped_passives, got {:?}",
                report.dropped_passives
            );
        }
        other => panic!("expected AppliedStateMismatch, got {other:?}"),
    }
    assert_eq!(sup.restart_count(), 1);
    assert_close(
        "life_after_mutate_mismatch_recovery",
        sup.eval(None, None)
            .expect("eval after recovery")
            .get_f64("Life")
            .unwrap(),
        base_life,
    );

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
    assert_eq!(sup.restart_count(), 2);
    assert_close(
        "life_after_invalid_mutate_recovery",
        sup.eval(None, None)
            .expect("eval after recovery")
            .get_f64("Life")
            .unwrap(),
        base_life,
    );

    sup.shutdown().expect("clean shutdown");

    let mut worker =
        poe2lab::pob::PobWorker::spawn(&paths, Duration::from_secs(30)).expect("spawn raw worker");
    let unknown_err = worker
        .call(
            "does_not_exist",
            serde_json::json!({}),
            Duration::from_secs(5),
        )
        .expect_err("unknown method must return error");
    match unknown_err {
        WorkerError::Protocol { code, .. } => assert_eq!(code, "UNKNOWN_METHOD"),
        other => panic!("expected UNKNOWN_METHOD protocol error, got {other:?}"),
    }
    let loaded_raw = worker
        .load(&base_xml, Duration::from_secs(30))
        .expect("raw load");
    assert_eq!(loaded_raw.state_id, loaded.state_id);
    let stale_err = worker
        .eval(
            loaded_raw.state_id + 99,
            None,
            None,
            Duration::from_secs(10),
        )
        .expect_err("stale state_id must fail");
    match stale_err {
        WorkerError::Protocol { code, .. } => assert_eq!(code, "STATE_ID_MISMATCH"),
        other => panic!("expected STATE_ID_MISMATCH protocol error, got {other:?}"),
    }
    worker.shutdown().expect("clean raw worker shutdown");
}

#[test]
fn regression_c1_eval_and_delta_weapon_set_full_dps_matches_native_ws2() {
    let mut sup = common::shared_supervisor().lock().expect("lock supervisor");

    let build_xml = |active_ws: u8| {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="90" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1" characterLevelAutoMode="false"/>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classInternalId="4" ascendancyInternalId="" nodes="44683,10364,55342">
      <Sockets/>
      <Overrides>
        <AttributeOverride strNodes="55342" dexNodes="" intNodes=""/>
      </Overrides>
    </Spec>
  </Tree>
  <Skills activeSkillSet="1">
    <SkillSet id="1" title="Default">
      <Skill enabled="true" set1="true" set2="true" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gem/SkillGemFireball" level="20" quality="0" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="1" weaponSet="{active_ws}">
    <Item id="1">
Rarity: RARE
Weak Wand
Withered Wand
Implicits: 1
Grants Skill: Level 10 Chaos Bolt
10% increased Spell Damage
    </Item>
    <Item id="2">
Rarity: RARE
Strong Wand
Withered Wand
Implicits: 1
Grants Skill: Level 10 Chaos Bolt
200% increased Spell Damage
    </Item>
    <ItemSet id="1" title="Default" weaponSet="{active_ws}">
      <Slot name="Weapon 1" itemId="1"/>
      <Slot name="Weapon 1 Swap" itemId="2"/>
    </ItemSet>
  </Items>
  <Config activeConfigSet="1">
    <ConfigSet id="1" title="Default"/>
  </Config>
</PathOfBuilding2>
"#
        )
    };

    // Ground truth: native load with weaponSet="2".
    sup.load_xml(&build_xml(2)).expect("load native WS2");
    let native_ws2 = sup.eval(None, None).expect("eval native WS2");
    let expected_ws2_total = native_ws2.get_f64("TotalDPS").expect("native WS2 TotalDPS");
    let expected_ws2_full = native_ws2.get_f64("FullDPS").expect("native WS2 FullDPS");
    assert!(expected_ws2_full > 0.0);

    // Load with active weaponSet="1" and verify WS1 differs significantly from WS2.
    sup.load_xml(&build_xml(1)).expect("load WS1");
    let native_ws1 = sup.eval(None, None).expect("eval native WS1");
    let expected_ws1_full = native_ws1.get_f64("FullDPS").expect("native WS1 FullDPS");
    assert!(
        expected_ws2_full > expected_ws1_full * 2.0,
        "WS2 FullDPS ({expected_ws2_full}) should be >2x WS1 FullDPS ({expected_ws1_full})"
    );

    // C1: eval(weapon_set=Some(2)) must compute FullDPS on WS2 (not WS1!).
    let override_eval_ws2 = sup.eval(Some(2), None).expect("eval override WS2");
    assert_eq!(override_eval_ws2.weapon_set, 2);
    assert_close(
        "c1_eval_ws2_total_dps",
        override_eval_ws2.get_f64("TotalDPS").unwrap(),
        expected_ws2_total,
    );
    assert_close(
        "c1_eval_ws2_full_dps",
        override_eval_ws2.get_f64("FullDPS").unwrap(),
        expected_ws2_full,
    );

    // C1: delta(weapon_set=Some(2)) must also compute FullDPS on WS2.
    let delta_ws2 = sup
        .delta(&[DeltaOverride {
            weapon_set: Some(2),
            ..Default::default()
        }])
        .expect("delta override WS2");
    assert_close(
        "c1_delta_ws2_full_dps",
        delta_ws2[0].get_f64("FullDPS").unwrap(),
        expected_ws2_full,
    );

    // Base activeItemSet.weaponSet must be restored cleanly so WS1 eval still matches WS1.
    let restored_ws1 = sup.eval(Some(1), None).expect("eval restored WS1");
    assert_close(
        "c1_restored_ws1_full_dps",
        restored_ws1.get_f64("FullDPS").unwrap(),
        expected_ws1_full,
    );
}

#[test]
fn regression_c2_worker_verifies_skill_groups_and_skill_id_only_granted_skills() {
    let mut sup = common::shared_supervisor().lock().expect("lock supervisor");

    let wand_xml = |primary_gem_tag: &str, include_support: bool| {
        let support_tag = if include_support {
            r#"<Gem gemId="Metadata/Items/Gems/SupportGemArcaneTempo" level="1" quality="0" enabled="true"/>"#
        } else {
            ""
        };
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1" characterLevelAutoMode="false"/>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classInternalId="4" ascendancyInternalId="" nodes="44683,10364,55342">
      <Sockets/>
      <Overrides>
        <AttributeOverride strNodes="55342" dexNodes="" intNodes=""/>
      </Overrides>
    </Spec>
  </Tree>
  <Skills activeSkillSet="1">
    <SkillSet id="1" title="Default">
      <Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true" slot="Weapon 1" source="Item:1:Chaos Wand, Withered Wand">
        {primary_gem_tag}
        {support_tag}
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="1" weaponSet="1">
    <Item id="1">
Rarity: RARE
Chaos Wand
Withered Wand
Implicits: 1
Grants Skill: Level 18 Chaos Bolt
+20 to Intelligence
    </Item>
    <ItemSet id="1" title="Default" weaponSet="1">
      <Slot name="Weapon 1" itemId="1"/>
    </ItemSet>
  </Items>
  <Config activeConfigSet="1">
    <ConfigSet id="1" title="Default"/>
  </Config>
</PathOfBuilding2>
"#
        )
    };

    // 1. Valid skillId-only granted skill (no gemId) linked with Rapid Casting I survives CalcSetup.
    let bare_xml = wand_xml(
        r#"<Gem skillId="WeaponGrantedChaosboltPlayer" level="18" quality="0" enabled="true"/>"#,
        false,
    );
    sup.load_xml(&bare_xml)
        .expect("bare skillId-only granted skill must load cleanly");
    let bare_eval = sup.eval(None, None).expect("eval bare Chaos Bolt");
    let bare_speed = bare_eval.get_f64("Speed").expect("bare Speed");

    let linked_xml = wand_xml(
        r#"<Gem skillId="WeaponGrantedChaosboltPlayer" level="18" quality="0" enabled="true"/>"#,
        true,
    );
    let loaded = sup
        .load_xml(&linked_xml)
        .expect("linked skillId-only granted skill must load with zero mismatches");
    assert!(!loaded.applied_state.has_mismatches());
    let linked_eval = sup.eval(None, None).expect("eval linked Chaos Bolt");
    assert!(
        linked_eval.get_f64("FullDPS").unwrap_or(0.0) > 0.0,
        "includeInFullDPS must survive on skillId-only granted skill"
    );
    assert!(
        linked_eval.get_f64("Speed").unwrap() > bare_speed,
        "Arcane Tempo / Rapid Casting I support must survive and increase Chaos Bolt Speed ({} vs {bare_speed})",
        linked_eval.get_f64("Speed").unwrap()
    );

    // 2. Broken C2 XML conflating skillId into gemId causes CalcSetup to delete the group and
    //    drop supports + includeInFullDPS — collect_applied_state MUST catch this!
    let broken_c2_xml = wand_xml(
        r#"<Gem gemId="WeaponGrantedChaosboltPlayer" level="18" quality="0" enabled="true"/>"#,
        true,
    );
    let err = sup
        .load_xml(&broken_c2_xml)
        .expect_err("broken gemId-conflated granted skill must return APPLIED_STATE_MISMATCH");
    match err {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                !report.skill_mismatches.is_empty(),
                "expected skill_mismatches catching dropped support/includeInFullDPS, got {report:?}"
            );
            assert!(
                !report.unresolved_gems.is_empty(),
                "expected unresolved_gems for bogus gemId, got {report:?}"
            );
        }
        other => panic!("expected AppliedStateMismatch, got {other:?}"),
    }
}

#[test]
fn regression_c3_delta_time_lost_radius_jewel_cache_isolation() {
    let paths = common::workspace_paths();
    let mut sup = common::shared_supervisor().lock().expect("lock supervisor");

    let duelist_xml = fs::read_to_string(
        paths
            .root
            .join("tests/fixtures/regress/duelist_maa_savedb.xml"),
    )
    .expect("read duelist_maa_savedb.xml");
    sup.load_xml(&duelist_xml)
        .expect("load duelist_maa_savedb.xml");

    let jewel_a = "\
Rarity: RARE
Test Jewel A
Time-Lost Ruby
Radius: Medium
Implicits: 0
Small Passive Skills in Radius also grant +5 to maximum Life
Notable Passive Skills in Radius also grant +10 to maximum Life";

    let jewel_b = "\
Rarity: RARE
Test Jewel B
Time-Lost Ruby
Radius: Medium
Implicits: 0
Small Passive Skills in Radius also grant +50 to maximum Life
Notable Passive Skills in Radius also grant +100 to maximum Life";

    let batch = sup
        .delta(&[
            DeltaOverride {
                rep_slot_name: Some("Jewel 11753".to_string()),
                rep_item_raw: Some(jewel_a.to_string()),
                ..Default::default()
            },
            DeltaOverride {
                rep_slot_name: Some("Jewel 11753".to_string()),
                rep_item_raw: Some(jewel_b.to_string()),
                ..Default::default()
            },
            DeltaOverride {
                rep_slot_name: Some("Jewel 11753".to_string()),
                rep_item_raw: Some(jewel_b.to_string()),
                ..Default::default()
            },
        ])
        .expect("Time-Lost delta batch");

    let life_a = batch[0].get_f64("Life").expect("Life A");
    let life_b1 = batch[1].get_f64("Life").expect("Life B1");
    let life_b2 = batch[2].get_f64("Life").expect("Life B2");

    assert!(
        life_b1 > life_a,
        "Jewel B ({life_b1}) must grant more Life than Jewel A ({life_a})"
    );
    // Previously B1 != B2 by ~921 Life due to stale GlobalCache.cachedData.CALCULATOR.radiusJewelData!
    assert_close("c3_time_lost_b1_equals_b2", life_b1, life_b2);
}

#[test]
fn regression_c4_delta_validation_error_does_not_leak_alloc_mode() {
    let mut sup = common::shared_supervisor().lock().expect("lock supervisor");
    let restarts_before = sup.restart_count();

    let base_xml = shadow_fixture_xml("", "", false, false, None, false, None);
    sup.load_xml(&base_xml).expect("load base build");

    let err = sup
        .delta(&[DeltaOverride {
            remove_nodes: Some(vec![52980]),
            add_nodes: Some(vec![
                DeltaNodeAdd::new(52980, 2),
                DeltaNodeAdd::new(999_999_999, 0),
            ]),
            ..Default::default()
        }])
        .expect_err("unknown add node_id must return INVALID_OVERRIDE");
    match err {
        WorkerError::Protocol { code, .. } => assert_eq!(code, "INVALID_OVERRIDE"),
        other => panic!("expected non-poisoning INVALID_OVERRIDE, got {other:?}"),
    }
    assert_eq!(
        sup.restart_count(),
        restarts_before,
        "INVALID_OVERRIDE must not poison worker"
    );
    let xml_after_err = sup.save_xml().expect("save_xml after INVALID_OVERRIDE");
    assert!(
        !xml_after_err.contains("WeaponSet2"),
        "node 52980 leaked into WeaponSet2 after INVALID_OVERRIDE:\n{xml_after_err}"
    );

    let err = sup
        .delta(&[DeltaOverride {
            remove_nodes: Some(vec![52980]),
            add_nodes: Some(vec![DeltaNodeAdd::new(52980, 2)]),
            rep_slot_name: Some("Helmet".to_string()),
            rep_item_raw: Some("Rarity: NORMAL\nRuby Ring".to_string()),
            ..Default::default()
        }])
        .expect_err("Ring in Helmet must fail with INVALID_ITEM");
    match err {
        WorkerError::Protocol { code, .. } => assert_eq!(code, "INVALID_ITEM"),
        other => panic!("expected non-poisoning INVALID_ITEM, got {other:?}"),
    }
    assert_eq!(
        sup.restart_count(),
        restarts_before,
        "INVALID_ITEM must not poison worker"
    );
    let xml_after_item_err = sup.save_xml().expect("save_xml after INVALID_ITEM");
    assert!(
        !xml_after_item_err.contains("WeaponSet2"),
        "node 52980 leaked into WeaponSet2 after INVALID_ITEM:\n{xml_after_item_err}"
    );
}

#[test]
fn regression_c5_supervisor_mutate_survives_poison_recovery_and_rejected_load() {
    let mut sup =
        PobSupervisor::with_defaults(common::workspace_paths()).expect("spawn supervisor");

    let base_xml = shadow_fixture_xml("", "", false, false, None, false, None);
    sup.load_xml(&base_xml).expect("load base build");

    // Apply three committed Tier B mutations.
    sup.mutate(MutateOp::MoveNodeWeaponSet {
        node_id: 42857,
        weapon_set: 2,
    })
    .expect("commit move_node_weapon_set");
    sup.mutate(MutateOp::SetAttributeChoice {
        node_id: 55342,
        attribute: AttributeChoice::Intelligence,
    })
    .expect("commit set_attribute_choice");
    sup.mutate(MutateOp::SetConfig {
        name: "enemyIsBoss".to_string(),
        value: Some(ConfigValue::String("None".to_string())),
    })
    .expect("commit set_config");

    let eval_before = sup.eval(None, None).expect("eval after mutations");
    let expected_str = eval_before.get_f64("Str").unwrap();
    let expected_int = eval_before.get_f64("Int").unwrap();
    let expected_dps = eval_before.get_f64("TotalDPS").unwrap();
    let pid_before = sup.worker_pid().expect("pid before");

    // 1. Force a Lua error -> supervisor kills worker, spawns fresh PID, reloads base + replays mutations.
    let err = sup
        .trigger_debug_fault(DebugFaultKind::LuaError {
            message: Some("c5 forced crash".to_string()),
        })
        .expect_err("forced fault must fail");
    assert!(matches!(
        err,
        WorkerError::Poisoned {
            recovered: true,
            ..
        }
    ));
    assert_eq!(sup.restart_count(), 1);
    assert_ne!(sup.worker_pid().expect("pid after"), pid_before);

    let eval_after = sup.eval(None, None).expect("eval after poison recovery");
    assert_close(
        "c5_str_preserved",
        eval_after.get_f64("Str").unwrap(),
        expected_str,
    );
    assert_close(
        "c5_int_preserved",
        eval_after.get_f64("Int").unwrap(),
        expected_int,
    );
    assert_close(
        "c5_dps_preserved",
        eval_after.get_f64("TotalDPS").unwrap(),
        expected_dps,
    );

    let xml_after = sup.save_xml().expect("save_xml after poison recovery");
    assert!(
        xml_after.contains(r#"<WeaponSet2 nodes="42857"/>"#),
        "committed WS2 move was lost on restart:\n{xml_after}"
    );
    assert!(
        xml_after.contains(r#"intNodes="55342""#),
        "committed attribute choice was lost on restart:\n{xml_after}"
    );

    // 2. A rejected load_xml (AppliedStateMismatch) must also restore base + committed mutations.
    let bad_xml = shadow_fixture_xml("26725", "", false, false, None, false, None);
    let err = sup
        .load_xml(&bad_xml)
        .expect_err("disconnected passive must return AppliedStateMismatch");
    assert!(matches!(err, WorkerError::AppliedStateMismatch { .. }));

    let eval_after_bad_load = sup.eval(None, None).expect("eval after rejected load");
    assert_close(
        "c5_int_after_rejected_load",
        eval_after_bad_load.get_f64("Int").unwrap(),
        expected_int,
    );
    assert_close(
        "c5_dps_after_rejected_load",
        eval_after_bad_load.get_f64("TotalDPS").unwrap(),
        expected_dps,
    );

    sup.shutdown().expect("clean shutdown");
}

#[test]
fn regression_c6_and_h8_worker_multi_effect_gem_and_passive_coverage() {
    let mut sup = common::shared_supervisor().lock().expect("lock supervisor");

    // 1. C6 (worker): Blade of Night has unsupported lines in additionalGrantedEffectId1
    //    (EngulfedInDarknessPlayer) — collect_gem_coverage MUST iterate grantedEffectList.
    let blade_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1" characterLevelAutoMode="false"/>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classInternalId="4" ascendancyInternalId="" nodes="44683,52980,44343,55276,13411,5702,24647,43691,31288">
      <Sockets/>
      <Overrides>
        <AttributeOverride strNodes="5702,24647" dexNodes="44343,13411" intNodes="55276,43691"/>
      </Overrides>
    </Spec>
  </Tree>
  <Skills activeSkillSet="1">
    <SkillSet id="1" title="Default">
      <Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gems/SkillGemBladeOfNight" level="20" quality="0" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="1" weaponSet="1">
    <ItemSet id="1" title="Default" weaponSet="1"/>
  </Items>
  <Config activeConfigSet="1">
    <ConfigSet id="1" title="Default"/>
  </Config>
</PathOfBuilding2>
"#;

    let loaded = sup
        .load_xml(blade_xml)
        .expect("load Blade of Night + node 31288");
    let blade_cov = loaded
        .applied_state
        .coverage
        .gems
        .iter()
        .find(|g| g.gem_id.as_deref() == Some("Metadata/Items/Gems/SkillGemBladeOfNight"))
        .expect(
            "C6: Blade of Night must report unsupported lines from its additional granted effect",
        );
    assert!(
        !blade_cov.unsupported_lines.is_empty(),
        "Blade of Night unsupported_lines should be non-empty"
    );

    // 2. H8 (worker): node 31288 (Impale Magnitude) has a zero-mod m.extra line (#m.list == 0).
    //    Must be classified as unparsed_lines (unknown=true, extra=false), NOT partial_lines!
    let p_31288 = loaded
        .applied_state
        .coverage
        .passives
        .iter()
        .find(|p| p.node_id == 31288)
        .expect("expected node 31288 in passive coverage");
    assert!(
        p_31288.unknown,
        "zero-mod m.extra node 31288 must set unknown=true"
    );
    assert!(
        !p_31288.extra,
        "zero-mod m.extra node 31288 must NOT set extra=true"
    );
    assert!(
        !p_31288.unparsed_lines.is_empty(),
        "zero-mod m.extra line must be in unparsed_lines"
    );
    assert!(
        p_31288.partial_lines.is_empty(),
        "zero-mod m.extra line must NOT be in partial_lines: {:?}",
        p_31288.partial_lines
    );

    // 3. H8 (worker): Witch class-overridden node 64046 (Entropy) is 100% parsed, while its
    //    base node (Principal Infusion) had unknown=true & extra=true. No stale flags may leak!
    let witch_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="60" targetVersion="0_1" className="Witch" ascendClassName="None" mainSocketGroup="1" characterLevelAutoMode="false"/>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classInternalId="1" ascendancyInternalId="" nodes="54447,4739,22419,18407,47555,51184,22314,45522,64046">
      <Sockets/>
      <Overrides>
        <AttributeOverride strNodes="" dexNodes="" intNodes="22419,18407,47555"/>
      </Overrides>
    </Spec>
  </Tree>
  <Skills activeSkillSet="1">
    <SkillSet id="1" title="Default">
      <Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gem/SkillGemFireball" level="10" quality="0" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="1" weaponSet="1">
    <ItemSet id="1" title="Default" weaponSet="1"/>
  </Items>
  <Config activeConfigSet="1">
    <ConfigSet id="1" title="Default"/>
  </Config>
</PathOfBuilding2>
"#;

    let loaded_witch = sup.load_xml(witch_xml).expect("load Witch Entropy build");
    let leaked_64046 = loaded_witch
        .applied_state
        .coverage
        .passives
        .iter()
        .find(|p| p.node_id == 64046);
    assert!(
        leaked_64046.is_none(),
        "H8: clean Witch override 64046 (Entropy) must NOT leak base unknown/extra flags: {leaked_64046:?}"
    );
}

#[test]
fn regression_h1_mutate_set_config_updates_controls_for_boss_presets() {
    let mut sup = common::shared_supervisor().lock().expect("lock supervisor");

    // 1. Fresh XML load with enemyIsBoss="Uber" + presetBossSkills="Atziri Flameblast"
    let base_xml = shadow_fixture_xml("", "", false, false, None, false, None);
    let fresh_uber_xml = base_xml.replace(
        r#"<ConfigSet id="1" title="Default">"#,
        concat!(
            r#"<ConfigSet id="1" title="Default">"#,
            "\n",
            r#"      <Input name="enemyIsBoss" string="Uber"/>"#,
            "\n",
            r#"      <Input name="presetBossSkills" string="Atziri Flameblast"/>"#
        ),
    );
    sup.load_xml(&fresh_uber_xml)
        .expect("load fresh Uber Atziri Flameblast");
    let fresh_eval = sup.eval(None, None).expect("eval fresh Uber");
    let expected_fire_dmg = fresh_eval
        .get_f64("FireEnemyDamage")
        .expect("fresh FireEnemyDamage");
    let expected_fire_max_hit = fresh_eval
        .get_f64("FireMaximumHitTaken")
        .expect("fresh FireMaximumHitTaken");

    // 2. Load default XML, then set enemyIsBoss="Uber" and presetBossSkills="Atziri Flameblast" via mutate.
    sup.load_xml(&base_xml).expect("load base XML");
    sup.mutate(MutateOp::SetConfig {
        name: "enemyIsBoss".to_string(),
        value: Some(ConfigValue::String("Uber".to_string())),
    })
    .expect("mutate enemyIsBoss=Uber");
    sup.mutate(MutateOp::SetConfig {
        name: "presetBossSkills".to_string(),
        value: Some(ConfigValue::String("Atziri Flameblast".to_string())),
    })
    .expect("mutate presetBossSkills=Atziri Flameblast");

    let mutated_eval = sup.eval(None, None).expect("eval mutated Uber");
    // Previously FireEnemyDamage was 2x too low because UpdateControls() wasn't called before BuildModList().
    assert_close(
        "h1_fire_enemy_damage",
        mutated_eval.get_f64("FireEnemyDamage").unwrap(),
        expected_fire_dmg,
    );
    assert_close(
        "h1_fire_max_hit",
        mutated_eval.get_f64("FireMaximumHitTaken").unwrap(),
        expected_fire_max_hit,
    );
}

#[test]
fn regression_h2_eval_derives_warnings_from_overridden_weapon_set() {
    let mut sup = common::shared_supervisor().lock().expect("lock supervisor");

    // WS1 equips Molten Hammer (str req 163, unmet on Shadow); WS2 equips Dueling Wand (int req 108, unmet on Shadow).
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1" characterLevelAutoMode="false"/>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classInternalId="4" ascendancyInternalId="" nodes="44683,10364,55342">
      <Sockets/>
      <Overrides>
        <AttributeOverride strNodes="55342" dexNodes="" intNodes=""/>
      </Overrides>
    </Spec>
  </Tree>
  <Skills activeSkillSet="1">
    <SkillSet id="1" title="Default">
      <Skill enabled="true" set1="true" set2="true" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gem/SkillGemFireball" level="1" quality="0" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="1" weaponSet="1">
    <Item id="1">
Rarity: RARE
Heavy Hammer
Molten Hammer
Implicits: 0
+10 to maximum Life
    </Item>
    <Item id="2">
Rarity: RARE
Brainy Wand
Dueling Wand
Implicits: 1
Grants Skill: Level 18 Spellslinger
+10 to maximum Mana
    </Item>
    <ItemSet id="1" title="Default" weaponSet="1">
      <Slot name="Weapon 1" itemId="1"/>
      <Slot name="Weapon 1 Swap" itemId="2"/>
    </ItemSet>
  </Items>
  <Config activeConfigSet="1">
    <ConfigSet id="1" title="Default"/>
  </Config>
</PathOfBuilding2>
"#;

    sup.load_xml(xml).expect("load WS1/WS2 req-warning build");

    let eval_ws1 = sup.eval(Some(1), None).expect("eval WS1");
    assert!(
        eval_ws1
            .warnings
            .iter()
            .any(|w| w.contains("Strength requirement")),
        "WS1 must warn about unmet Strength requirement: {:?}",
        eval_ws1.warnings
    );
    assert!(
        !eval_ws1
            .warnings
            .iter()
            .any(|w| w.contains("Intelligence requirement")),
        "WS1 must NOT warn about WS2 Intelligence requirement: {:?}",
        eval_ws1.warnings
    );

    let eval_ws2 = sup.eval(Some(2), None).expect("eval WS2");
    assert!(
        eval_ws2
            .warnings
            .iter()
            .any(|w| w.contains("Intelligence requirement")),
        "H2: WS2 eval must report unmet Intelligence requirement: {:?}",
        eval_ws2.warnings
    );
    assert!(
        !eval_ws2
            .warnings
            .iter()
            .any(|w| w.contains("Strength requirement")),
        "H2: WS2 eval must NOT leak stale WS1 Strength requirement warning: {:?}",
        eval_ws2.warnings
    );
}

#[test]
fn regression_h3_applied_state_mismatch_closes_all_7_blind_spots() {
    let mut sup = common::shared_supervisor().lock().expect("lock supervisor");
    let restarts_before = sup.restart_count();
    let good_xml = shadow_fixture_xml("", "", false, false, None, false, None);
    sup.load_xml(&good_xml).expect("load baseline");

    // 1. Illegal WS3 passive on Shadow without AdditionalWeaponSet.
    let ws3_xml = shadow_fixture_xml(
        "",
        r#"<WeaponSet3 nodes="42857"/>"#,
        false,
        false,
        None,
        false,
        None,
    );
    match sup
        .load_xml(&ws3_xml)
        .expect_err("H3.1 illegal WS3 must fail")
    {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                report.illegal_weapon_set_nodes.contains(&42857),
                "expected 42857 in illegal_weapon_set_nodes, got {report:?}"
            );
        }
        other => panic!("expected AppliedStateMismatch for H3.1, got {other:?}"),
    }

    // 2. Ring 1 Jewel Socket 1 on a plain Ruby Ring (jewelSocketCount = 0).
    let ring_socket_xml = good_xml
        .replace(
            r#"<ItemSet id="1" title="Default" weaponSet="1">"#,
            "<Item id=\"5\">\nRarity: RARE\nPlain Jewel\nRuby\nImplicits: 0\n+10 to Strength\n</Item>\n    <ItemSet id=\"1\" title=\"Default\" weaponSet=\"1\">",
        )
        .replace(
            r#"<Slot name="Ring 1" itemId="1"/>"#,
            "<Slot name=\"Ring 1\" itemId=\"1\"/>\n      <Slot name=\"Ring 1 Jewel Socket 1\" itemId=\"5\"/>",
        );
    match sup
        .load_xml(&ring_socket_xml)
        .expect_err("H3.2 Ring 1 Jewel Socket 1 on plain ring must fail")
    {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                report
                    .unequipped_items
                    .iter()
                    .any(|u| u.slot == "Ring 1 Jewel Socket 1"),
                "expected Ring 1 Jewel Socket 1 in unequipped_items, got {:?}",
                report.unequipped_items
            );
        }
        other => panic!("expected AppliedStateMismatch for H3.2, got {other:?}"),
    }

    // 3. Duplicate Limited to: 1 unique jewel (The Adorned) in two allocated sockets.
    let dup_jewel_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="90" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1" characterLevelAutoMode="false"/>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classInternalId="4" ascendancyInternalId="" nodes="44683,10364,55342,17248,53960,8975,61196,56045,11604,29408,31888,34300,32671,52980,44343,55276,13411,34136,29479,50469,32701,26598,144,61246,64213,12611,31683">
      <Sockets>
        <Socket nodeId="32671" itemId="1"/>
        <Socket nodeId="31683" itemId="2"/>
      </Sockets>
      <Overrides>
        <AttributeOverride strNodes="55342,17248,53960,8975,61196" dexNodes="56045,11604,44343,55276,13411" intNodes="34136,29479,50469,32701,26598"/>
      </Overrides>
    </Spec>
  </Tree>
  <Skills activeSkillSet="1">
    <SkillSet id="1" title="Default">
      <Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gem/SkillGemFireball" level="20" quality="0" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="1" weaponSet="1">
    <Item id="1">
Rarity: UNIQUE
The Adorned
Diamond
Limited to: 1
50% increased Effect of Jewel Socket Passive Skills containing Corrupted Magic Jewels
    </Item>
    <Item id="2">
Rarity: UNIQUE
The Adorned
Diamond
Limited to: 1
50% increased Effect of Jewel Socket Passive Skills containing Corrupted Magic Jewels
    </Item>
    <ItemSet id="1" title="Default" weaponSet="1"/>
  </Items>
  <Config activeConfigSet="1">
    <ConfigSet id="1" title="Default"/>
  </Config>
</PathOfBuilding2>
"#;
    match sup
        .load_xml(dup_jewel_xml)
        .expect_err("H3.3 duplicate Limited to: 1 unique jewel must fail")
    {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                report
                    .unequipped_items
                    .iter()
                    .any(|u| u.reason.contains("jewel limit")),
                "expected jewel limit mismatch in unequipped_items, got {:?}",
                report.unequipped_items
            );
        }
        other => panic!("expected AppliedStateMismatch for H3.3, got {other:?}"),
    }

    // 4. ReconcileSocketGroupWeaponSets silently flipping set1/set2:
    //    Lightning Arrow requires Bow; WS1 has Bow, WS2 has Wand, group asks set1=false set2=true.
    let reconcile_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1" characterLevelAutoMode="false"/>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classInternalId="4" ascendancyInternalId="" nodes="44683,10364,55342">
      <Sockets/>
      <Overrides>
        <AttributeOverride strNodes="55342" dexNodes="" intNodes=""/>
      </Overrides>
    </Spec>
  </Tree>
  <Skills activeSkillSet="1">
    <SkillSet id="1" title="Default">
      <Skill enabled="true" set1="false" set2="true" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gems/SkillGemLightningArrow" level="10" quality="0" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="1" weaponSet="1">
    <Item id="1">
Rarity: NORMAL
Runeforged Recurve Bow
    </Item>
    <Item id="2">
Rarity: NORMAL
Withered Wand
    </Item>
    <ItemSet id="1" title="Default" weaponSet="1">
      <Slot name="Weapon 1" itemId="1"/>
      <Slot name="Weapon 1 Swap" itemId="2"/>
    </ItemSet>
  </Items>
  <Config activeConfigSet="1">
    <ConfigSet id="1" title="Default"/>
  </Config>
</PathOfBuilding2>
"#;
    match sup
        .load_xml(reconcile_xml)
        .expect_err("H3.4 ReconcileSocketGroupWeaponSets flip must fail")
    {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                report
                    .skill_mismatches
                    .iter()
                    .any(|m| m.contains("set1") || m.contains("set2")),
                "expected set1/set2 mismatch in skill_mismatches, got {:?}",
                report.skill_mismatches
            );
        }
        other => panic!("expected AppliedStateMismatch for H3.4, got {other:?}"),
    }

    // 5. Bogus gemId alongside valid nameSpec="Fireball" (previously silently resolved by nameSpec).
    let bogus_gemid_xml = good_xml.replace(
        r#"gemId="Metadata/Items/Gem/SkillGemFireball""#,
        r#"gemId="Metadata/Items/Gem/SkillGemTotallyBogus999" nameSpec="Fireball""#,
    );
    match sup
        .load_xml(&bogus_gemid_xml)
        .expect_err("H3.5 bogus gemId with valid nameSpec must fail")
    {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                report
                    .unresolved_gems
                    .iter()
                    .any(|g| g.gem_id.as_deref()
                        == Some("Metadata/Items/Gem/SkillGemTotallyBogus999")),
                "expected bogus gemId in unresolved_gems, got {:?}",
                report.unresolved_gems
            );
        }
        other => panic!("expected AppliedStateMismatch for H3.5, got {other:?}"),
    }

    // 6a. Typo <Config> key.
    let typo_cfg_xml = good_xml.replace(
        r#"<ConfigSet id="1" title="Default">"#,
        "<ConfigSet id=\"1\" title=\"Default\">\n      <Input name=\"conditonEnemyShocked\" boolean=\"true\"/>",
    );
    match sup
        .load_xml(&typo_cfg_xml)
        .expect_err("H3.6a typo config key must fail")
    {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                report
                    .config_mismatches
                    .iter()
                    .any(|m| m.contains("conditonEnemyShocked")),
                "expected typo key in config_mismatches, got {:?}",
                report.config_mismatches
            );
        }
        other => panic!("expected AppliedStateMismatch for H3.6a, got {other:?}"),
    }

    // 6b. Illegal <RuneSlot> (unknown slotName and unknown runeName).
    let bad_rune_slot_xml = good_xml.replace(
        r#"<Slot name="Ring 1" itemId="1"/>"#,
        "<Slot name=\"Ring 1\" itemId=\"1\"/>\n      <RuneSlot slotName=\"Bogus Rune #1\" runeName=\"Desert Rune\"/>",
    );
    match sup
        .load_xml(&bad_rune_slot_xml)
        .expect_err("H3.6b unknown RuneSlot must fail")
    {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                report
                    .rune_mismatches
                    .iter()
                    .any(|m| m.contains("Bogus Rune #1")),
                "expected unknown rune slot in rune_mismatches, got {:?}",
                report.rune_mismatches
            );
        }
        other => panic!("expected AppliedStateMismatch for H3.6b(slot), got {other:?}"),
    }

    let bad_rune_name_xml = good_xml.replace(
        r#"<Slot name="Ring 1" itemId="1"/>"#,
        "<Slot name=\"Ring 1\" itemId=\"1\"/>\n      <RuneSlot slotName=\"Helmet Rune #1\" runeName=\"Not A Real Rune\"/>",
    );
    match sup
        .load_xml(&bad_rune_name_xml)
        .expect_err("H3.6b unknown runeName must fail")
    {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                report
                    .rune_mismatches
                    .iter()
                    .any(|m| m.contains("Not A Real Rune")),
                "expected invalid rune name in rune_mismatches, got {:?}",
                report.rune_mismatches
            );
        }
        other => panic!("expected AppliedStateMismatch for H3.6b(name), got {other:?}"),
    }

    // 7. Clamped support gem level (level="20" on support gem clamped to 1).
    let clamped_support_xml = good_xml.replace(
        r#"<Gem gemId="Metadata/Items/Gems/SupportGemControlledDestruction" level="1""#,
        r#"<Gem gemId="Metadata/Items/Gems/SupportGemControlledDestruction" level="20""#,
    );
    match sup
        .load_xml(&clamped_support_xml)
        .expect_err("H3.7 clamped support gem level must fail")
    {
        WorkerError::AppliedStateMismatch { report, .. } => {
            assert!(
                report
                    .skill_mismatches
                    .iter()
                    .any(|m| m.contains("level clamped")),
                "expected level clamped in skill_mismatches, got {:?}",
                report.skill_mismatches
            );
        }
        other => panic!("expected AppliedStateMismatch for H3.7, got {other:?}"),
    }

    assert_eq!(
        sup.restart_count(),
        restarts_before,
        "all H3 load rejections must keep worker alive"
    );
}

#[test]
fn regression_h4_delta_invalid_slot_non_poisoning_and_toggle_replaced_charm() {
    let mut sup = common::shared_supervisor().lock().expect("lock supervisor");
    let restarts_before = sup.restart_count();

    let base_xml = shadow_fixture_xml("", "", false, false, None, false, None);
    sup.load_xml(&base_xml).expect("load base build");
    let pid_before = sup.worker_pid().expect("pid before");

    let base_eval = sup.eval(None, None).expect("base eval");
    let base_fire = base_eval.get_f64("FireResist").unwrap();
    let base_cold = base_eval.get_f64("ColdResist").unwrap();
    let base_light = base_eval.get_f64("LightningResist").unwrap();

    let err = sup
        .delta(&[DeltaOverride {
            rep_slot_name: Some("Helmet".to_string()),
            rep_item_raw: Some("Rarity: NORMAL\nRuneforged Recurve Bow".to_string()),
            ..Default::default()
        }])
        .expect_err("Bow in Helmet must return INVALID_ITEM");
    match err {
        WorkerError::Protocol { code, .. } => assert_eq!(code, "INVALID_ITEM"),
        other => panic!("expected non-poisoning INVALID_ITEM, got {other:?}"),
    }
    assert_eq!(
        sup.restart_count(),
        restarts_before,
        "INVALID_ITEM must not poison worker"
    );
    assert_eq!(sup.worker_pid().expect("pid after"), pid_before);

    // 2. Replacing inactive Charm 1 (Ruby Charm) with Sapphire Charm + toggle_charm="Charm 1"
    //    must activate the NEW Sapphire Charm (+25% ColdRes), NOT the old Ruby Charm!
    let results = sup
        .delta(&[
            DeltaOverride {
                rep_slot_name: Some("Charm 1".to_string()),
                rep_item_raw: Some("Rarity: NORMAL\nSapphire Charm".to_string()),
                toggle_charm: Some("Charm 1".to_string()),
                ..Default::default()
            },
            // Also works when replacing an EMPTY charm slot (Charm 2) + toggle_charm="Charm 2".
            DeltaOverride {
                rep_slot_name: Some("Charm 2".to_string()),
                rep_item_raw: Some("Rarity: NORMAL\nTopaz Charm".to_string()),
                toggle_charm: Some("Charm 2".to_string()),
                ..Default::default()
            },
        ])
        .expect("charm replace+toggle delta");

    assert_close(
        "h4_sapphire_fire_unchanged",
        results[0].get_f64("FireResist").unwrap(),
        base_fire,
    );
    assert_close(
        "h4_sapphire_cold_plus_25",
        results[0].get_f64("ColdResist").unwrap(),
        base_cold + 25.0,
    );
    assert_close(
        "h4_empty_charm2_topaz_light_plus_25",
        results[1].get_f64("LightningResist").unwrap(),
        base_light + 25.0,
    );
}

#[test]
fn regression_h7_and_m1_mutate_guards() {
    let mut sup =
        PobSupervisor::with_defaults(common::workspace_paths()).expect("spawn supervisor");

    let base_xml = shadow_fixture_xml("", "", false, false, None, false, None);
    sup.load_xml(&base_xml).expect("load base build");

    // 1. H7: Swapping lvl 1 support at gem_index=2 -> Fireball with level=None must assign
    //    Fireball's naturalMaxLevel (20), NOT reuse the support's stale level=1!
    sup.mutate(MutateOp::SwapGem {
        group_index: 1,
        gem_index: 2,
        gem_id: Some("Metadata/Items/Gem/SkillGemFireball".to_string()),
        level: None,
        quality: None,
        enabled: Some(true),
        variant_id: None,
    })
    .expect("swap support -> Fireball with level=None");
    let saved_after_swap = sup.save_xml().expect("save_xml after swap");
    assert!(
        !saved_after_swap.contains(r#"gemId="Metadata/Items/Gem/SkillGemFireball" level="1""#),
        "H7: Fireball inherited stale level=1 from replaced support:\n{saved_after_swap}"
    );
    assert!(
        saved_after_swap.contains(r#"gemId="Metadata/Items/Gem/SkillGemFireball" level="20""#),
        "H7: Fireball should default to naturalMaxLevel=20:\n{saved_after_swap}"
    );

    // 2. H7: Bogus display name gem_id="Fireball" must be rejected strictly (never resolved by nameSpec).
    let err = sup
        .mutate(MutateOp::SwapGem {
            group_index: 1,
            gem_index: 2,
            gem_id: Some("Fireball".to_string()),
            level: None,
            quality: None,
            enabled: None,
            variant_id: None,
        })
        .expect_err("H7: display name gem_id='Fireball' must be rejected");
    assert!(
        matches!(&err, WorkerError::Poisoned { reason, recovered: true } if reason.contains("INVALID_MUTATION")),
        "expected Poisoned(INVALID_MUTATION), got {err:?}"
    );

    // 3. H7: Swapping gem_index=1 on a sourced group (Default Attack / Item) must be rejected.
    let wand_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1" characterLevelAutoMode="false"/>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classInternalId="4" ascendancyInternalId="" nodes="44683,10364,55342">
      <Sockets/>
      <Overrides>
        <AttributeOverride strNodes="55342" dexNodes="" intNodes=""/>
      </Overrides>
    </Spec>
  </Tree>
  <Skills activeSkillSet="1">
    <SkillSet id="1" title="Default">
      <Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true" slot="Weapon 1" source="Item:1:Chaos Wand, Withered Wand">
        <Gem skillId="WeaponGrantedChaosboltPlayer" level="18" quality="0" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="1" weaponSet="1">
    <Item id="1">
Rarity: RARE
Chaos Wand
Withered Wand
Implicits: 1
Grants Skill: Level 18 Chaos Bolt
    </Item>
    <ItemSet id="1" title="Default" weaponSet="1">
      <Slot name="Weapon 1" itemId="1"/>
    </ItemSet>
  </Items>
  <Config activeConfigSet="1">
    <ConfigSet id="1" title="Default"/>
  </Config>
</PathOfBuilding2>
"#;
    sup.load_xml(wand_xml).expect("load wand granted skill");
    let err = sup
        .mutate(MutateOp::SwapGem {
            group_index: 1,
            gem_index: 1,
            gem_id: Some("Metadata/Items/Gem/SkillGemFireball".to_string()),
            level: Some(20),
            quality: Some(0),
            enabled: Some(true),
            variant_id: None,
        })
        .expect_err("H7: swapping gem_index=1 on sourced group must be rejected");
    assert!(
        matches!(&err, WorkerError::Poisoned { reason, recovered: true } if reason.contains("INVALID_MUTATION") && reason.contains("sourced group")),
        "expected sourced group INVALID_MUTATION, got {err:?}"
    );

    // 4. M1: MoveNodeWeaponSet on ClassStart (44683) must be rejected.
    let err = sup
        .mutate(MutateOp::MoveNodeWeaponSet {
            node_id: 44683,
            weapon_set: 1,
        })
        .expect_err("M1: ClassStart cannot be moved to WS1");
    assert!(
        matches!(&err, WorkerError::Poisoned { reason, recovered: true } if reason.contains("INVALID_MUTATION") && reason.contains("start node")),
        "expected start node INVALID_MUTATION, got {err:?}"
    );

    // 5. M1: SetAttributeChoice on unallocated attribute node 4203 must be rejected and never leak.
    let err = sup
        .mutate(MutateOp::SetAttributeChoice {
            node_id: 4203,
            attribute: AttributeChoice::Strength,
        })
        .expect_err("M1: unallocated attribute node must be rejected");
    assert!(
        matches!(&err, WorkerError::Poisoned { reason, recovered: true } if reason.contains("INVALID_MUTATION") && reason.contains("not allocated")),
        "expected not allocated INVALID_MUTATION, got {err:?}"
    );
    let xml_clean = sup.save_xml().expect("save_xml after rejected attr choice");
    assert!(
        !xml_clean.contains("4203"),
        "M1: unallocated node 4203 leaked into AttributeOverride:\n{xml_clean}"
    );

    sup.shutdown().expect("clean shutdown");
}

#[test]
fn regression_h19_h21_and_valid_slots_seam_contracts() {
    let mut sup = common::shared_supervisor().lock().expect("lock supervisor");
    let restarts_before = sup.restart_count();

    // Build with Ingenuity (+60% bonuses from Equipped Rings via Pre 0.2.0 variant / 30% each),
    // Bow on WS1, Wand on WS2, and an allocated jewel socket 32671.
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="90" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1" characterLevelAutoMode="false"/>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classInternalId="4" ascendancyInternalId="" nodes="44683,10364,55342,17248,53960,8975,61196,56045,11604,29408,31888,34300,32671">
      <Sockets/>
      <Overrides>
        <AttributeOverride strNodes="55342,17248,53960" dexNodes="8975,61196" intNodes="56045,11604"/>
      </Overrides>
    </Spec>
  </Tree>
  <Skills activeSkillSet="1">
    <SkillSet id="1" title="Default">
      <Skill enabled="true" set1="true" set2="true" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gem/SkillGemFireball" level="20" quality="0" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="1" weaponSet="1">
    <Item id="1">
Rarity: NORMAL
Runeforged Recurve Bow
    </Item>
    <Item id="2">
Rarity: NORMAL
Withered Wand
    </Item>
    <Item id="3">
Rarity: UNIQUE
Ingenuity
Utility Belt
Implicits: 2
Has 2 Charm Slots
20% of Flask Recovery applied Instantly
30% increased bonuses gained from left Equipped Ring
30% increased bonuses gained from right Equipped Ring
    </Item>
    <Item id="4">
Rarity: RARE
Test Ring
Ruby Ring
Implicits: 1
+25% to Fire Resistance
+50 to maximum Life
    </Item>
    <ItemSet id="1" title="Default" weaponSet="1">
      <Slot name="Weapon 1" itemId="1"/>
      <Slot name="Weapon 1 Swap" itemId="2"/>
      <Slot name="Belt" itemId="3"/>
      <Slot name="Ring 1" itemId="4"/>
    </ItemSet>
  </Items>
  <Config activeConfigSet="1">
    <ConfigSet id="1" title="Default"/>
  </Config>
</PathOfBuilding2>
"#;
    sup.load_xml(xml).expect("load seam-contract fixture");
    let base_eval = sup.eval(None, None).expect("base eval");
    let base_int = base_eval.get_f64("Int").unwrap();
    let base_armour = base_eval.get_f64("Armour").unwrap();

    // 1. H19: DeltaNodeAdd with optional `attribute` gives +5 Int for unallocated attribute node 4203,
    //    whereas without `attribute` it gives +0.
    let h19 = sup
        .delta(&[
            DeltaOverride {
                add_nodes: Some(vec![DeltaNodeAdd::global(4203)]),
                ..Default::default()
            },
            DeltaOverride {
                add_nodes: Some(vec![DeltaNodeAdd::with_attribute(4203, 0, "Intelligence")]),
                ..Default::default()
            },
        ])
        .expect("H19 delta batch");
    assert_close(
        "h19_without_attr_zero_gain",
        h19[0].get_f64("Int").unwrap(),
        base_int,
    );
    assert_close(
        "h19_with_attr_plus_5",
        h19[1].get_f64("Int").unwrap(),
        base_int + 5.0,
    );

    // 2. H21: DeltaOverride.extra_mods applies exact global +100 Armour (immune to Ingenuity ring scaling!)
    //    and reports unparsed extra_mods lines via extra_mods_coverage.
    let h21 = sup
        .delta(&[
            DeltaOverride {
                extra_mods: Some(vec!["+100 to Armour".to_string()]),
                ..Default::default()
            },
            DeltaOverride {
                extra_mods: Some(vec!["+42 to Nonexistent Global Probe Stat".to_string()]),
                ..Default::default()
            },
        ])
        .expect("H21 extra_mods delta batch");
    assert_close(
        "h21_exact_global_armour_plus_100",
        h21[0].get_f64("Armour").unwrap(),
        base_armour + 100.0,
    );
    assert!(h21[0].extra_mods_coverage.is_none());
    let cov = h21[1]
        .extra_mods_coverage
        .as_ref()
        .expect("unparsed extra_mods must populate extra_mods_coverage");
    assert!(
        cov.unparsed_lines
            .iter()
            .any(|l| l.contains("Nonexistent Global Probe Stat"))
    );

    // Confirm extra_mods and H19 restored cleanly with zero bleed into base state.
    let post_eval = sup.eval(None, None).expect("post-delta base eval");
    assert_close(
        "post_delta_int_clean",
        post_eval.get_f64("Int").unwrap(),
        base_int,
    );
    assert_close(
        "post_delta_armour_clean",
        post_eval.get_f64("Armour").unwrap(),
        base_armour,
    );

    // 3. F6 seam contract: `valid_slots` RPC via build.itemsTab:IsItemValidForSlot.
    // Focus: valid on WS2 (Weapon 1 Swap = Wand -> Weapon 2 Swap), NOT on WS1 (Weapon 1 = Bow).
    let focus_slots = sup
        .valid_slots("Rarity: NORMAL\nRuneforged Antler Focus")
        .expect("valid_slots Focus");
    assert_eq!(focus_slots.item_type, "Focus");
    assert!(
        focus_slots
            .valid_slots
            .contains(&"Weapon 2 Swap".to_string()),
        "Focus must be valid for Weapon 2 Swap (Wand): {:?}",
        focus_slots.valid_slots
    );
    assert!(
        !focus_slots.valid_slots.contains(&"Weapon 2".to_string()),
        "Focus must NOT be valid for Weapon 2 (Bow): {:?}",
        focus_slots.valid_slots
    );

    // Sceptre: valid in Weapon 1, Weapon 1 Swap, AND Weapon 2 Swap (offhand with Wand), NOT Weapon 2 (Bow).
    let sceptre_slots = sup
        .valid_slots("Rarity: NORMAL\nRattling Sceptre")
        .expect("valid_slots Sceptre");
    assert_eq!(sceptre_slots.item_type, "Sceptre");
    assert!(sceptre_slots.valid_slots.contains(&"Weapon 1".to_string()));
    assert!(
        sceptre_slots
            .valid_slots
            .contains(&"Weapon 1 Swap".to_string())
    );
    assert!(
        sceptre_slots
            .valid_slots
            .contains(&"Weapon 2 Swap".to_string())
    );
    assert!(!sceptre_slots.valid_slots.contains(&"Weapon 2".to_string()));

    // Jewel: returns allocated socket Jewel 32671, NOT unallocated sockets or Ring 1 Jewel Socket 1.
    let jewel_slots = sup
        .valid_slots("Rarity: RARE\nTest Jewel\nRuby\nImplicits: 0\n+10 to Strength")
        .expect("valid_slots Ruby Jewel");
    assert_eq!(jewel_slots.valid_slots, vec!["Jewel 32671".to_string()]);

    // Charm: returns Charm 1..3.
    let charm_slots = sup
        .valid_slots("Rarity: NORMAL\nSapphire Charm")
        .expect("valid_slots Charm");
    assert_eq!(
        charm_slots.valid_slots,
        vec![
            "Charm 1".to_string(),
            "Charm 2".to_string(),
            "Charm 3".to_string()
        ]
    );

    let bad_err = sup
        .valid_slots("not a valid poe2 item")
        .expect_err("unparseable item must fail valid_slots");
    assert!(matches!(bad_err, WorkerError::Protocol { ref code, .. } if code == "INVALID_ITEM"));
    assert_eq!(sup.restart_count(), restarts_before);
}

#[test]
fn regression_l3_shared_wsl_build_planner_helpers() {
    assert_eq!(
        pure_windows_to_wsl_path(r"C:\Users\mitch\Documents\My Games\Path of Exile 2\BuildPlanner"),
        Some(PathBuf::from(
            "/mnt/c/Users/mitch/Documents/My Games/Path of Exile 2/BuildPlanner"
        ))
    );
    assert_eq!(
        pure_windows_to_wsl_path("D:/Games/BuildPlanner"),
        Some(PathBuf::from("/mnt/d/Games/BuildPlanner"))
    );
    assert_eq!(
        pure_windows_to_wsl_path(r"C:\"),
        Some(PathBuf::from("/mnt/c"))
    );
    assert_eq!(pure_windows_to_wsl_path("1:\\not-a-drive"), None);
    assert_eq!(pure_windows_to_wsl_path("/mnt/c/already/posix"), None);

    // Candidate selector prefers `exists` > `poe2_parent_exists` > first valid `wsl_path`.
    let c_none = WslBuildPlannerCandidate {
        label: "MyDocuments".to_string(),
        windows_path: r"C:\Users\u\Documents\My Games\Path of Exile 2\BuildPlanner".to_string(),
        wsl_path: Some(PathBuf::from(
            "/mnt/c/Users/u/Documents/My Games/Path of Exile 2/BuildPlanner",
        )),
        exists: false,
        poe2_parent_exists: false,
    };
    let c_parent = WslBuildPlannerCandidate {
        label: "OneDrive\\Documents".to_string(),
        windows_path: r"C:\Users\u\OneDrive\Documents\My Games\Path of Exile 2\BuildPlanner"
            .to_string(),
        wsl_path: Some(PathBuf::from(
            "/mnt/c/Users/u/OneDrive/Documents/My Games/Path of Exile 2/BuildPlanner",
        )),
        exists: false,
        poe2_parent_exists: true,
    };
    let c_exists = WslBuildPlannerCandidate {
        label: "UserProfile\\Documents".to_string(),
        windows_path: r"C:\Users\u\Docs2\My Games\Path of Exile 2\BuildPlanner".to_string(),
        wsl_path: Some(PathBuf::from(
            "/mnt/c/Users/u/Docs2/My Games/Path of Exile 2/BuildPlanner",
        )),
        exists: true,
        poe2_parent_exists: true,
    };

    assert_eq!(
        select_best_build_planner_candidate(&[c_none.clone(), c_parent.clone()])
            .map(|c| c.label.as_str()),
        Some("OneDrive\\Documents")
    );
    assert_eq!(
        select_best_build_planner_candidate(&[c_none.clone(), c_parent, c_exists])
            .map(|c| c.label.as_str()),
        Some("UserProfile\\Documents")
    );
    assert_eq!(
        select_best_build_planner_candidate(&[c_none]).map(|c| c.label.as_str()),
        Some("MyDocuments")
    );
}

#[test]
fn regression_spirit_and_charm_limit_tier_a_equals_tier_c_across_full_dps() {
    let mut sup = common::shared_supervisor().lock().expect("lock supervisor");

    let build_xml = |extra_node: Option<&str>, belt_charm_slots: Option<u8>| {
        let base_nodes = "44683,10364,55342,42857,52980,44343,55276,13411,34136,29479,24825,16460,6772,60505,28050,63888,35901,27500,42658,63566,43044,7526,46213,14354,55625";
        let nodes = match extra_node {
            Some(n) => format!("{base_nodes},{n}"),
            None => base_nodes.to_string(),
        };
        let (belt_item, belt_slot) = match belt_charm_slots {
            Some(slots) => {
                let plural = if slots == 1 { "Slot" } else { "Slots" };
                (
                    format!(
                        r#"    <Item id="5">
Rarity: NORMAL
Rawhide Belt
Implicits: 2
Has {slots} Charm {plural}
30% increased Life Recovery from Flasks
    </Item>"#
                    ),
                    r#"      <Slot name="Belt" itemId="5"/>"#,
                )
            }
            None => (String::new(), ""),
        };
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="90" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1" characterLevelAutoMode="false"/>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classInternalId="4" ascendancyInternalId="" nodes="{nodes}">
      <Sockets/>
      <Overrides>
        <AttributeOverride strNodes="55342,55276,13411,34136,29479,24825,16460,6772,60505,28050,63888,35901,27500,42658,63566,43044,7526" dexNodes="44343" intNodes=""/>
      </Overrides>
    </Spec>
  </Tree>
  <Skills activeSkillSet="1">
    <SkillSet id="1" title="Default">
      <Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gem/SkillGemFireball" level="20" quality="0" enabled="true"/>
        <Gem gemId="Metadata/Items/Gems/SupportGemElementalFocus" level="1" quality="0" enabled="true"/>
      </Skill>
      <Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gems/SkillGemIceNova" level="20" quality="0" enabled="true"/>
      </Skill>
      <Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gems/SkillGemSpark" level="20" quality="0" enabled="true"/>
      </Skill>
      <Skill enabled="true" set1="false" set2="true" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gems/SkillGemSpark" level="20" quality="0" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="1" weaponSet="1">
    <Item id="1">
Rarity: NORMAL
Rattling Sceptre
    </Item>
    <Item id="2">
Rarity: UNIQUE
Threaded Light
Woven Focus
(50-70)% increased Energy Shield
(30-40)% increased Mana Regeneration Rate
20% increased Light Radius
12% increased Spell Damage per 10 Spirit
    </Item>
    <Item id="3">
Rarity: RARE
Test Solar
Solar Amulet
Implicits: 1
+15 to Spirit
+50 to Spirit
    </Item>
    <Item id="4" variant="2">
Rarity: UNIQUE
Elevore
Hunter Hood
Variant: Pre 0.1.1
Variant: Pre 0.5.0
Variant: Current
(50-80)% increased Evasion Rating
{{variant:1}}+(10-20) to Dexterity
{{variant:2,3}}+(20-30) to Dexterity
{{variant:2}}+1 Charm Slot
{{variant:3}}+(1-2) Charm Slot
{{variant:1,2}}Charms gain 0.5 charges per Second
{{variant:3}}Charms gain 1 charge per Second
    </Item>
{belt_item}
    <Item id="6">
Rarity: NORMAL
Ruby Charm
    </Item>
    <Item id="7">
Rarity: NORMAL
Sapphire Charm
    </Item>
    <Item id="8">
Rarity: NORMAL
Topaz Charm
    </Item>
    <ItemSet id="1" title="Default" weaponSet="1">
      <Slot name="Weapon 1" itemId="1"/>
      <Slot name="Weapon 2" itemId="2"/>
      <Slot name="Amulet" itemId="3"/>
      <Slot name="Helmet" itemId="4"/>
{belt_slot}
      <Slot name="Charm 1" itemId="6" active="true"/>
      <Slot name="Charm 2" itemId="7" active="true"/>
      <Slot name="Charm 3" itemId="8" active="true"/>
    </ItemSet>
  </Items>
  <Config activeConfigSet="1">
    <ConfigSet id="1" title="Default"/>
  </Config>
</PathOfBuilding2>
"#
        )
    };

    let req_string_num = |outputs: &BTreeMap<String, OutputScalar>, key: &str| -> f64 {
        match outputs.get(key) {
            Some(OutputScalar::Number(v)) => *v,
            Some(OutputScalar::String(s)) => s
                .strip_prefix("^xDD0022")
                .unwrap_or(s.as_str())
                .parse::<f64>()
                .unwrap_or_else(|e| panic!("unexpected {key} string {s:?}: {e}")),
            other => panic!("unexpected {key} scalar {other:?}"),
        }
    };
    let req_warnings_from_eval = |warnings: &[String]| -> Vec<String> {
        warnings
            .iter()
            .filter(|w| {
                let lower = w.to_ascii_lowercase();
                lower.contains("do not meet") || lower.contains("requirement")
            })
            .cloned()
            .collect()
    };

    let base_xml = build_xml(None, Some(1));
    sup.load_xml(&base_xml).expect("load spirit/charm fixture");
    let main_eval = sup.eval(Some(1), None).expect("eval MAIN WS1");
    let ws2_eval = sup.eval(Some(2), None).expect("eval overridden WS2");
    assert_close(
        "main_charm_limit",
        main_eval.get_f64("CharmLimit").unwrap(),
        2.0,
    );
    assert_close(
        "ws2_charm_limit",
        ws2_eval.get_f64("CharmLimit").unwrap(),
        2.0,
    );

    let two_charm_belt = "Rarity: NORMAL\nRawhide Belt\nImplicits: 2\nHas 2 Charm Slots\n30% increased Life Recovery from Flasks";
    let delta_res = sup
        .delta(&[
            DeltaOverride {
                add_nodes: Some(vec![DeltaNodeAdd::global(18970)]),
                include_requirement_warnings: Some(true),
                ..Default::default()
            },
            DeltaOverride {
                add_nodes: Some(vec![DeltaNodeAdd::global(18970)]),
                include_requirement_warnings: Some(true),
                ..Default::default()
            },
            DeltaOverride {
                add_nodes: Some(vec![DeltaNodeAdd::global(25100)]),
                include_requirement_warnings: Some(true),
                ..Default::default()
            },
            DeltaOverride {
                rep_slot_name: Some("Belt".to_string()),
                include_requirement_warnings: Some(true),
                ..Default::default()
            },
            DeltaOverride {
                rep_slot_name: Some("Belt".to_string()),
                rep_item_raw: Some(two_charm_belt.to_string()),
                include_requirement_warnings: Some(true),
                ..Default::default()
            },
            DeltaOverride {
                add_nodes: Some(vec![DeltaNodeAdd::global(18970)]),
                include_requirement_warnings: Some(true),
                ..Default::default()
            },
        ])
        .expect("tier A consecutive delta batch");
    let tier_a = &delta_res[0];

    let tier_c_xml = build_xml(Some("18970"), Some(1));
    sup.load_xml(&tier_c_xml)
        .expect("load tier C +18970 fixture");
    let tier_c = sup.eval(Some(1), None).expect("eval tier C +18970");
    let expected_req_warnings = req_warnings_from_eval(&tier_c.warnings);
    assert!(
        expected_req_warnings
            .iter()
            .any(|w| w.contains("Intelligence requirement") && w.contains("Fireball")),
        "expected unmet Fireball Intelligence warning in Tier C eval: {:?}",
        tier_c.warnings
    );

    let tier_c_oasis_xml = build_xml(Some("25100"), Some(1));
    sup.load_xml(&tier_c_oasis_xml)
        .expect("load tier C Oasis fixture");
    let tier_c_oasis = sup.eval(Some(1), None).expect("eval tier C Oasis");

    let tier_c_no_belt_xml = build_xml(None, None);
    sup.load_xml(&tier_c_no_belt_xml)
        .expect("load tier C no-belt fixture");
    let tier_c_no_belt = sup.eval(Some(1), None).expect("eval tier C no-belt");

    let tier_c_two_charm_xml = build_xml(None, Some(2));
    sup.load_xml(&tier_c_two_charm_xml)
        .expect("load tier C 2-charm-belt fixture");
    let tier_c_two_charm = sup.eval(Some(1), None).expect("eval tier C 2-charm-belt");

    assert_close(
        "spirit_expected_265",
        tier_a.get_f64("Spirit").unwrap(),
        265.0,
    );
    assert!(
        tier_a.get_f64("LightningResist").unwrap() < tier_a.get_f64("ColdResist").unwrap() - 10.0,
        "Charm 3 must remain inactive at CharmLimit=2"
    );
    for (idx, accel_delta) in [(0, &delta_res[0]), (1, &delta_res[1]), (5, &delta_res[5])] {
        for key in [
            "Spirit",
            "CharmLimit",
            "ReqInt",
            "FireResist",
            "ColdResist",
            "LightningResist",
            "TotalDPS",
            "FullDPS",
        ] {
            assert_close(
                &format!("spirit_charm_tier_a_eq_c[{idx}]::{key}"),
                accel_delta.get_f64(key).unwrap(),
                tier_c.get_f64(key).unwrap(),
            );
        }
        assert_close(
            &format!("spirit_charm_tier_a_req_int_157[{idx}]"),
            accel_delta.get_f64("ReqInt").unwrap(),
            157.0,
        );
        assert_eq!(accel_delta.get_f64("ReqStr"), tier_c.get_f64("ReqStr"));
        assert_eq!(accel_delta.get_f64("ReqDex"), tier_c.get_f64("ReqDex"));
        for req_str_key in ["ReqStrString", "ReqDexString", "ReqIntString"] {
            assert_close(
                &format!("spirit_charm_tier_a_eq_c[{idx}]::{req_str_key}"),
                req_string_num(&accel_delta.outputs, req_str_key),
                req_string_num(&tier_c.outputs, req_str_key),
            );
        }
        assert_eq!(
            accel_delta.outputs.get("ReqIntString"),
            ws2_eval.outputs.get("ReqIntString"),
            "delta[{idx}] ReqIntString must match overridden CALCULATOR eval"
        );
        assert_eq!(
            accel_delta.requirement_warnings.as_deref(),
            Some(expected_req_warnings.as_slice()),
            "delta[{idx}] requirement_warnings must preserve unmet gem Int warning"
        );
    }

    for (label, delta_entry, expected_eval, expected_charm_limit) in [
        ("oasis_25100", &delta_res[2], &tier_c_oasis, 0.0),
        ("unequip_belt", &delta_res[3], &tier_c_no_belt, 1.0),
        ("two_charm_belt", &delta_res[4], &tier_c_two_charm, 3.0),
    ] {
        assert_close(
            &format!("{label}::CharmLimit_expected"),
            delta_entry.get_f64("CharmLimit").unwrap(),
            expected_charm_limit,
        );
        for key in [
            "CharmLimit",
            "ReqInt",
            "FireResist",
            "ColdResist",
            "LightningResist",
        ] {
            assert_close(
                &format!("{label}::{key}"),
                delta_entry.get_f64(key).unwrap(),
                expected_eval.get_f64(key).unwrap(),
            );
        }
        assert_eq!(
            delta_entry.requirement_warnings.as_deref(),
            Some(req_warnings_from_eval(&expected_eval.warnings).as_slice()),
            "{label} requirement_warnings must match Tier C eval"
        );
    }

    assert_eq!(tier_a.skill_dps.len(), tier_c.skill_dps.len());
    for skill_name in ["Fireball", "Ice Nova", "Spark"] {
        let a_entry = tier_a
            .skill_dps
            .iter()
            .find(|s| s.name == skill_name)
            .expect("tier A skill_dps entry");
        let c_entry = tier_c
            .skill_dps
            .iter()
            .find(|s| s.name == skill_name)
            .expect("tier C skill_dps entry");
        assert_close(
            &format!("spirit_charm_skill_dps::{skill_name}"),
            a_entry.dps,
            c_entry.dps,
        );
    }
}

#[test]
fn regression_hollow_palm_no_leak_and_necromantic_talisman_delta_parity() {
    let mut sup = common::shared_supervisor().lock().expect("lock supervisor");

    let unarmed_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1" characterLevelAutoMode="false"/>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classInternalId="4" ascendancyInternalId="" nodes="44683,10364,55342,42857,52980,44343">
      <Sockets/>
      <Overrides>
        <AttributeOverride strNodes="55342" dexNodes="44343" intNodes=""/>
      </Overrides>
    </Spec>
  </Tree>
  <Skills activeSkillSet="1">
    <SkillSet id="1" title="Default">
      <Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gems/SkillGemIceStrike" level="20" quality="0" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="1" weaponSet="1">
    <ItemSet id="1" title="Default" weaponSet="1"/>
  </Items>
  <Config activeConfigSet="1">
    <ConfigSet id="1" title="Default"/>
  </Config>
</PathOfBuilding2>
"#;
    sup.load_xml(unarmed_xml).expect("load unarmed fixture");
    let hp_sequence = sup
        .delta(&[
            DeltaOverride {
                add_nodes: Some(vec![DeltaNodeAdd::global(18970)]),
                ..Default::default()
            },
            DeltaOverride {
                add_nodes: Some(vec![DeltaNodeAdd::global(64601)]),
                ..Default::default()
            },
            DeltaOverride {
                add_nodes: Some(vec![DeltaNodeAdd::global(18970)]),
                ..Default::default()
            },
        ])
        .expect("hollow palm consecutive delta batch");
    assert!(
        hp_sequence[0].get_f64("TotalDPS").is_none(),
        "unarmed Ice Strike without Hollow Palm must have no TotalDPS: {:?}",
        hp_sequence[0].get_f64("TotalDPS")
    );
    let hp_dps = hp_sequence[1].get_f64("TotalDPS").unwrap();
    assert!(
        hp_dps > 100.0,
        "expected Hollow Palm Ice Strike DPS > 100, got {hp_dps}"
    );
    assert!(
        hp_sequence[2].get_f64("TotalDPS").is_none(),
        "weaponData2 from Hollow Palm leaked into subsequent delta: {:?}",
        hp_sequence[2].get_f64("TotalDPS")
    );
    assert_close(
        "hollow_palm_no_leak_life",
        hp_sequence[2].get_f64("Life").unwrap(),
        hp_sequence[0].get_f64("Life").unwrap(),
    );

    let witch_xml = |with_talisman: bool, with_archon_node: bool| {
        let mut nodes = "54447,4739,22419,18407,47555,39886,56935,57710,8616,46819,14543,49512,15885,11679,61042,44344".to_string();
        if with_talisman {
            nodes.push_str(",39935");
        }
        if with_archon_node {
            nodes.push_str(",28092");
        }
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Witch" ascendClassName="None" mainSocketGroup="1" characterLevelAutoMode="false"/>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classInternalId="1" ascendancyInternalId="" nodes="{nodes}">
      <Sockets/>
      <Overrides>
        <AttributeOverride strNodes="" dexNodes="" intNodes="22419,18407,47555,39886,56935,57710,8616,46819,14543,49512,15885,11679,61042,44344"/>
      </Overrides>
    </Spec>
  </Tree>
  <Skills activeSkillSet="1">
    <SkillSet id="1" title="Default">
      <Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gems/SkillGemSkeletalSniper" level="20" quality="0" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="1" weaponSet="1">
    <Item id="1">
Rarity: RARE
Necro Talisman Test
Jade Amulet
Implicits: 1
+15 to Dexterity
+100 to maximum Life
+30% to Fire Resistance
    </Item>
    <ItemSet id="1" title="Default" weaponSet="1">
      <Slot name="Amulet" itemId="1"/>
    </ItemSet>
  </Items>
  <Config activeConfigSet="1">
    <ConfigSet id="1" title="Default"/>
  </Config>
</PathOfBuilding2>
"#
        )
    };

    sup.load_xml(&witch_xml(false, false))
        .expect("load witch without talisman");
    let base_eval = sup.eval(None, None).expect("eval witch without talisman");
    let add_talisman_delta = sup
        .delta(&[DeltaOverride {
            add_nodes: Some(vec![DeltaNodeAdd::global(39935)]),
            ..Default::default()
        }])
        .expect("delta add 39935");

    sup.load_xml(&witch_xml(true, false))
        .expect("load witch with talisman");
    let talisman_eval = sup.eval(None, None).expect("eval witch with talisman");
    assert_close(
        "talisman_add_player_life",
        add_talisman_delta[0].get_f64("Life").unwrap(),
        talisman_eval.get_f64("Life").unwrap(),
    );
    assert_close(
        "talisman_add_player_fire_res",
        add_talisman_delta[0].get_f64("FireResist").unwrap(),
        talisman_eval.get_f64("FireResist").unwrap(),
    );
    assert!(
        add_talisman_delta[0].get_f64("Life").unwrap() < base_eval.get_f64("Life").unwrap() - 50.0,
        "Necromantic Talisman must remove amulet Life from player"
    );
    let delta_minion_life = add_talisman_delta[0]
        .minion_outputs
        .as_ref()
        .and_then(|m| m.get("Life"))
        .and_then(|v| v.as_f64())
        .unwrap();
    let tier_c_minion_life = talisman_eval
        .minion_outputs
        .as_ref()
        .and_then(|m| m.get("Life"))
        .and_then(|v| v.as_f64())
        .unwrap();
    let base_minion_life = base_eval
        .minion_outputs
        .as_ref()
        .and_then(|m| m.get("Life"))
        .and_then(|v| v.as_f64())
        .unwrap();
    assert_close(
        "talisman_add_minion_life",
        delta_minion_life,
        tier_c_minion_life,
    );
    assert!(delta_minion_life > base_minion_life);

    let while_talisman_deltas = sup
        .delta(&[
            DeltaOverride {
                add_nodes: Some(vec![DeltaNodeAdd::global(28092)]),
                ..Default::default()
            },
            DeltaOverride {
                remove_nodes: Some(vec![39935]),
                ..Default::default()
            },
        ])
        .expect("deltas while talisman active");

    sup.load_xml(&witch_xml(true, true))
        .expect("load witch with talisman + 28092");
    let tier_c_archon = sup.eval(None, None).expect("eval tier C talisman + 28092");
    assert_close(
        "talisman_active_item_accel_disabled_life",
        while_talisman_deltas[0].get_f64("Life").unwrap(),
        tier_c_archon.get_f64("Life").unwrap(),
    );
    assert_close(
        "talisman_remove_restores_player_life",
        while_talisman_deltas[1].get_f64("Life").unwrap(),
        base_eval.get_f64("Life").unwrap(),
    );
    assert_close(
        "talisman_remove_restores_player_fire_res",
        while_talisman_deltas[1].get_f64("FireResist").unwrap(),
        base_eval.get_f64("FireResist").unwrap(),
    );
}

#[test]
fn regression_full_dps_skill_dps_schema_matches_upstream_calcs() {
    let mut sup = common::shared_supervisor().lock().expect("lock supervisor");

    let build_xml = |fireball_count: u32| {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="85" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1" characterLevelAutoMode="false"/>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classInternalId="4" ascendancyInternalId="" nodes="44683,10364,55342,42857,52980,44343">
      <Sockets/>
      <Overrides>
        <AttributeOverride strNodes="55342" dexNodes="44343" intNodes=""/>
      </Overrides>
    </Spec>
  </Tree>
  <Skills activeSkillSet="1">
    <SkillSet id="1" title="Default">
      <Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gems/SkillGemContagion" level="20" quality="0" enabled="true"/>
      </Skill>
      <Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true" groupCount="{fireball_count}">
        <Gem gemId="Metadata/Items/Gem/SkillGemFireball" level="20" quality="0" enabled="true"/>
      </Skill>
      <Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gems/SkillGemEssenceDrain" level="20" quality="0" enabled="true"/>
      </Skill>
      <Skill enabled="true" set1="false" set2="true" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gems/SkillGemIceNova" level="20" quality="0" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="1" weaponSet="1">
    <ItemSet id="1" title="Default" weaponSet="1"/>
  </Items>
  <Config activeConfigSet="1">
    <ConfigSet id="1" title="Default"/>
  </Config>
</PathOfBuilding2>
"#
        )
    };

    sup.load_xml(&build_xml(1)).expect("load count=1 build");
    let single_fb = sup
        .eval(Some(1), Some(2))
        .expect("eval single fireball")
        .get_f64("TotalDPS")
        .unwrap();

    sup.load_xml(&build_xml(2)).expect("load count=2 build");
    let main_eval = sup.eval(Some(1), None).expect("eval MAIN WS1");
    let ws2_eval = sup.eval(Some(2), None).expect("eval overridden WS2");
    let delta_res = sup
        .delta(&[DeltaOverride {
            add_nodes: Some(vec![DeltaNodeAdd::global(18970)]),
            ..Default::default()
        }])
        .expect("delta +18970");

    for (label, skills, full_dps, full_dot) in [
        (
            "main",
            &main_eval.skill_dps,
            main_eval.get_f64("FullDPS").unwrap(),
            main_eval.get_f64("FullDotDPS").unwrap(),
        ),
        (
            "ws2_override",
            &ws2_eval.skill_dps,
            ws2_eval.get_f64("FullDPS").unwrap(),
            ws2_eval.get_f64("FullDotDPS").unwrap(),
        ),
        (
            "delta",
            &delta_res[0].skill_dps,
            delta_res[0].get_f64("FullDPS").unwrap(),
            delta_res[0].get_f64("FullDotDPS").unwrap(),
        ),
    ] {
        let fb: Vec<_> = skills.iter().filter(|s| s.name == "Fireball").collect();
        assert_eq!(
            fb.len(),
            1,
            "{label}: expected 1 Fireball entry: {skills:?}"
        );
        assert_close(&format!("{label}::fireball_count"), fb[0].count, 2.0);
        assert_close(
            &format!("{label}::fireball_per_instance_dps"),
            fb[0].dps,
            single_fb,
        );

        let contagion_entries: Vec<_> = skills.iter().filter(|s| s.name == "Contagion").collect();
        assert!(
            contagion_entries.is_empty(),
            "{label}: Contagion TotalDot must not emit per-skill SkillDPS row: {skills:?}"
        );
        let ed_entries: Vec<_> = skills
            .iter()
            .filter(|s| s.name == "Essence Drain")
            .collect();
        assert_eq!(
            ed_entries.len(),
            1,
            "{label}: Essence Drain must not emit duplicate TotalDot SkillDPS row: {skills:?}"
        );
        let full_dot_entry = skills
            .iter()
            .find(|s| s.name == "Full DoT DPS")
            .expect("Full DoT DPS entry");
        let dot_sum: f64 = skills
            .iter()
            .filter(|s| {
                s.name.starts_with("Best ")
                    || s.name == "Full Decay DPS"
                    || s.name == "Full DoT DPS"
            })
            .map(|s| s.dps)
            .sum();
        assert!(full_dot > 0.0);
        assert!(full_dot_entry.dps > 0.0);
        assert_close(&format!("{label}::full_dot_sum"), dot_sum, full_dot);
        assert!(full_dps > fb[0].dps * 2.0 + full_dot);
    }
}

#[test]
fn regression_notable_replace_delta_does_not_undercount_on_second_full_dps_skill() {
    let mut sup = common::shared_supervisor().lock().expect("lock supervisor");

    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="85" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1" characterLevelAutoMode="false"/>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classInternalId="4" ascendancyInternalId="" nodes="44683,10364,42857,7576,33866,49220">
      <Sockets/>
      <Overrides>
        <AttributeOverride strNodes="" dexNodes="" intNodes=""/>
      </Overrides>
    </Spec>
  </Tree>
  <Skills activeSkillSet="1">
    <SkillSet id="1" title="Default">
      <Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gem/SkillGemFireball" level="20" quality="0" enabled="true"/>
      </Skill>
      <Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true">
        <Gem gemId="Metadata/Items/Gems/SkillGemIceNova" level="20" quality="0" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Items activeItemSet="1" weaponSet="1">
    <ItemSet id="1" title="Default" weaponSet="1"/>
  </Items>
  <Config activeConfigSet="1">
    <ConfigSet id="1" title="Default">
      <CustomModifierBlock enabled="true" title="Notable Scale">50% increased Spell Damage per Allocated Notable Passive Skill</CustomModifierBlock>
    </ConfigSet>
  </Config>
</PathOfBuilding2>
"#;

    sup.load_xml(xml).expect("load notable replace fixture");
    let base_eval = sup.eval(None, None).expect("base eval");
    let base_ice_nova = base_eval
        .skill_dps
        .iter()
        .find(|s| s.name == "Ice Nova")
        .expect("base Ice Nova SkillDPS")
        .dps;

    let delta_res = sup
        .delta(&[
            DeltaOverride {
                remove_nodes: Some(vec![49220]),
                add_nodes: Some(vec![DeltaNodeAdd::global(49220)]),
                ..Default::default()
            },
            DeltaOverride {
                remove_nodes: Some(vec![49220]),
                ..Default::default()
            },
        ])
        .expect("replace and remove notable 49220 delta");

    let delta_ice_nova = delta_res[0]
        .skill_dps
        .iter()
        .find(|s| s.name == "Ice Nova")
        .expect("delta Ice Nova SkillDPS")
        .dps;
    let removed_ice_nova = delta_res[1]
        .skill_dps
        .iter()
        .find(|s| s.name == "Ice Nova")
        .expect("removed Ice Nova SkillDPS")
        .dps;
    assert!(
        removed_ice_nova < base_ice_nova,
        "removing notable 49220 must reduce Ice Nova DPS: removed={removed_ice_nova} base={base_ice_nova}"
    );
    assert_close(
        "notable_replace_second_skill_ice_nova_dps",
        delta_ice_nova,
        base_ice_nova,
    );
    assert_close(
        "notable_replace_full_dps",
        delta_res[0].get_f64("FullDPS").unwrap(),
        base_eval.get_f64("FullDPS").unwrap(),
    );
}

#[test]
fn regression_adopted_default_attack_group_matches_without_shifting_following_skills() {
    let mut sup = common::shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let spec = common::clean_act6_warrior_baseline();
    let ctx = poe2lab::buildspec::MilestoneContext::for_milestone("act6").expect("act6 milestone");
    let xml = poe2lab::buildspec::buildspec_to_xml(&spec, &ctx).expect("render warrior xml");

    let loaded = sup
        .load_xml(&xml)
        .expect("unsourced Default Attack group before Leap Slam must match cleanly");
    assert!(
        loaded.applied_state.unresolved_gems.is_empty()
            && loaded.applied_state.skill_mismatches.is_empty(),
        "unexpected skill mismatches: {:?} {:?}",
        loaded.applied_state.unresolved_gems,
        loaded.applied_state.skill_mismatches
    );

    let bad_xml = xml.replace(
        "Metadata/Items/Gem/SkillGemPlayerDefault1HMace",
        "Metadata/Items/Gems/SkillGemDoesNotExist",
    );
    let err = sup
        .load_xml(&bad_xml)
        .expect_err("unknown gemId in group #1 must still fail with APPLIED_STATE_MISMATCH");
    assert!(
        matches!(err, WorkerError::AppliedStateMismatch { .. }),
        "expected AppliedStateMismatch, got {err:?}"
    );
}
