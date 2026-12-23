mod common;

use std::collections::BTreeSet;

use poe2lab::buildspec::{GemSpec, InputFormat, MilestoneContext, SkillGroup};
use poe2lab::db::{CoverageOverallStatus, IndexDb, SCHEMA_VERSION};
use poe2lab::optimizer::{
    AnointMetric, AnointOptions, GearPlan, GearTarget, ProbeCategory, SensitivityOptions,
    SensitivityProbe, ServiceInput, SupportRankMetric, SupportRankOptions,
    apply_anoint_line_to_item_raw, can_support_skill_types, compatible_supports_for_group,
    default_sensitivity_probes, does_type_expression_match, load_anointable_notables,
    propose_anoints, rank_supports, run_sensitivity_report, sensitivity_with_supervisor,
};
use poe2lab::tree::{
    EngineTreeGrants, WeaponSetSplitOptions, WeaponSetSplitResources, enumerate_set0_leaf_branches,
    optimize_weapon_set_split, validate_tree,
};

#[test]
fn anoint_db_loads_all_recipe_notables_and_excludes_non_notables() {
    let db = common::open_db();

    let anointables = load_anointable_notables(&db).expect("load anointable notables");
    assert!(
        anointables.len() >= 900,
        "expected >=900 anointable notables in poe2.db, got {}",
        anointables.len()
    );

    for cand in &anointables {
        assert!(
            !cand.recipe.is_empty(),
            "notable {} ({}) must carry non-empty emotion recipe",
            cand.node_id,
            cand.name
        );
        assert_eq!(
            cand.recipe.len(),
            3,
            "notable {} ({}) recipe should have 3 distilled emotions, got {:?}",
            cand.node_id,
            cand.name,
            cand.recipe
        );
    }

    let kaoms = anointables
        .iter()
        .find(|c| c.node_id == 3663)
        .expect("Kaom's Blessing (3663) must be in anointable notables");
    assert!(kaoms.is_blighted);
    assert_eq!(kaoms.name, "Kaom's Blessing");

    assert!(
        anointables.iter().all(|c| c.node_id != 11184),
        "Zarokh's Gift (jewel socket) must not be proposed as an anointable notable"
    );
    assert!(
        anointables.iter().all(|c| c.node_id != 57617),
        "small passive 57617 must not be proposed as an anointable notable"
    );

    let full_count = anointables
        .iter()
        .filter(|c| c.coverage_status == CoverageOverallStatus::Full)
        .count();
    assert!(
        full_count >= 600,
        "expected >=600 full-coverage anointable notables, got {full_count}"
    );
}

#[test]
fn support_type_expression_and_compatibility_match_pob2_rules() {
    let spell_hit: BTreeSet<String> = ["Spell", "Hit", "Fire", "Projectile", "Area"]
        .into_iter()
        .map(ToString::to_string)
        .collect();
    assert!(does_type_expression_match(
        &["Hit".into(), "Spell".into(), "AND".into()],
        &spell_hit,
        None
    ));
    assert!(!does_type_expression_match(
        &["Attack".into(), "Bow".into(), "AND".into()],
        &spell_hit,
        None
    ));
    assert!(does_type_expression_match(
        &["Melee".into(), "Spell".into(), "OR".into()],
        &spell_hit,
        None
    ));
    assert!(does_type_expression_match(
        &["Channel".into(), "NOT".into()],
        &spell_hit,
        None
    ));
    assert!(!does_type_expression_match(
        &["Fire".into(), "NOT".into()],
        &spell_hit,
        None
    ));

    let db = common::open_db();

    let shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    let fb_scan =
        compatible_supports_for_group(&db, &shadow.skills[0], None, true).expect("scan Fireball");
    assert!(
        fb_scan.total_supports_in_db >= 600,
        "expected >=600 supports in poe2.db, got {}",
        fb_scan.total_supports_in_db
    );
    assert!(
        fb_scan.compatible.len() >= 30 && fb_scan.compatible.len() < 300,
        "expected reasonable compatible subset for Fireball, got {}",
        fb_scan.compatible.len()
    );

    let fb_ids: BTreeSet<&str> = fb_scan
        .compatible
        .iter()
        .map(|s| s.gem_id.as_str())
        .collect();
    assert!(fb_ids.contains("Metadata/Items/Gems/SupportGemElementalFocus"));
    assert!(fb_ids.contains("Metadata/Items/Gem/SupportGemConsideredCasting"));
    assert!(!fb_ids.contains("Metadata/Items/Gems/SupportGemControlledDestruction"));
    assert!(!fb_ids.contains("Metadata/Items/Gems/SupportGemHeavySwing"));
    assert!(!fb_ids.contains("Metadata/Items/Gem/SupportGemAlignment"));
    assert!(!fb_ids.contains("Metadata/Items/Gem/SupportGemAbidingHex"));
    assert!(
        fb_scan
            .compatible
            .iter()
            .any(|s| s.conditional_padding && !s.conditional_lines.is_empty()),
        "expected at least one conditional-padding support flagged in Fireball scan"
    );

    let duelist = common::load_fixture_spec("regress/duelist_maa_triset.toml");
    let cyc_scan =
        compatible_supports_for_group(&db, &duelist.skills[1], None, true).expect("scan Cyclone");
    let cyc_ids: BTreeSet<&str> = cyc_scan
        .compatible
        .iter()
        .map(|s| s.gem_id.as_str())
        .collect();
    assert!(!cyc_ids.contains("Metadata/Items/Gems/SupportGemControlledDestruction"));
    assert!(!cyc_ids.contains("Metadata/Items/Gem/SupportGemConsideredCasting"));
    assert!(!cyc_ids.contains("Metadata/Items/Gems/SupportGemHeavySwing"));

    let sniper_group = SkillGroup {
        role: "boss".to_string(),
        enabled: true,
        sets: vec![1],
        full_dps: true,
        gems: vec![GemSpec {
            id: "Metadata/Items/Gems/SkillGemSkeletalSniper".to_string(),
            level: 20,
            ..Default::default()
        }],
        ..Default::default()
    };
    let sniper_scan = compatible_supports_for_group(&db, &sniper_group, None, true)
        .expect("scan Skeletal Sniper");
    let sniper_ids: BTreeSet<&str> = sniper_scan
        .compatible
        .iter()
        .map(|s| s.gem_id.as_str())
        .collect();
    assert!(
        sniper_ids.contains("Metadata/Items/Gems/SupportGemMartialTempo"),
        "Rapid Attacks I must be compatible with Skeletal Sniper via minion_skill_types"
    );
    assert!(
        sniper_ids.contains("Metadata/Items/Gems/SupportGemScattershot"),
        "Multishot I must be compatible with Skeletal Sniper via minion_skill_types"
    );
    assert!(
        !sniper_ids.contains("Metadata/Items/Gems/SupportGemCloseCombat"),
        "Close Combat I has ignore_minion_types=true and must not match Skeletal Sniper"
    );
    let rapid_cand = sniper_scan
        .compatible
        .iter()
        .find(|s| s.gem_id == "Metadata/Items/Gems/SupportGemMartialTempo")
        .expect("Rapid Attacks I candidate");
    let minion_only_attack: BTreeSet<String> = ["Attack".to_string()].into_iter().collect();
    let base_minion_skill: BTreeSet<String> = ["Minion".to_string()].into_iter().collect();
    assert!(can_support_skill_types(
        rapid_cand,
        &base_minion_skill,
        Some(&minion_only_attack)
    ));
    let mut ignore_minion_cand = rapid_cand.clone();
    ignore_minion_cand.ignore_minion_types = true;
    assert!(!can_support_skill_types(
        &ignore_minion_cand,
        &base_minion_skill,
        Some(&minion_only_attack)
    ));

    let coc_fb_group = SkillGroup {
        role: "boss".to_string(),
        enabled: true,
        sets: vec![1],
        full_dps: true,
        gems: vec![
            GemSpec {
                id: "Metadata/Items/Gems/SkillGemCastOnCritical".to_string(),
                level: 20,
                ..Default::default()
            },
            GemSpec {
                id: "Metadata/Items/Gem/SkillGemFireball".to_string(),
                level: 20,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let coc_scan = compatible_supports_for_group(&db, &coc_fb_group, None, true)
        .expect("scan [CoC, Fireball]");
    let coc_ids: BTreeSet<&str> = coc_scan
        .compatible
        .iter()
        .map(|s| s.gem_id.as_str())
        .collect();
    for expected_id in [
        "Metadata/Items/Gems/SupportGemLifetap",
        "Metadata/Items/Gems/SupportGemIceBite",
        "Metadata/Items/Gem/SupportGemInnervate",
        "Metadata/Items/Gems/SupportGemInspiration",
        "Metadata/Items/Gems/SupportGemAtaluiBloodletting",
        "Metadata/Items/Gems/SupportGemPinpointCritical",
        "Metadata/Items/Gems/SupportGemElementalFocus",
        "Metadata/Items/Gems/SupportGemMagnifiedEffect",
    ] {
        assert!(
            coc_ids.contains(expected_id),
            "{expected_id} must be compatible with [Cast on Critical, Fireball]"
        );
    }
    assert!(
        !coc_ids.contains("Metadata/Items/Gems/SupportGemUnleash"),
        "Unleash excludes Triggered and must not support triggered Fireball in CoC"
    );
    assert!(
        !coc_ids.contains("Metadata/Items/Gem/SupportGemConsideredCasting"),
        "Considered Casting excludes Triggered and must not support triggered Fireball in CoC"
    );
    assert!(!coc_ids.contains("Metadata/Items/Gems/SupportGemHeavySwing"));

    let un_sup_group = SkillGroup {
        role: "clear_primary".to_string(),
        enabled: true,
        sets: vec![1],
        gems: vec![GemSpec {
            id: "Metadata/Items/Gem/SkillGemTriggeredAbyssalApparition".to_string(),
            level: 20,
            ..Default::default()
        }],
        ..Default::default()
    };
    let un_sup_scan = compatible_supports_for_group(&db, &un_sup_group, None, true)
        .expect("scan cannot_be_supported skill");
    assert!(
        un_sup_scan.compatible.is_empty(),
        "cannot_be_supported gem must accept zero supports, got {}",
        un_sup_scan.compatible.len()
    );
}

#[test]
fn anoint_item_text_utf8_and_tag_handling() {
    let utf8_raw = "\
Rarity: RARE
aaaaaaaaaéxx Amulet
Solar Amulet
Implicits: 2
{enchant}Allocates The Mórrigan's Balance
+15 to Spirit
+85 to maximum Life
";
    let updated_utf8 = apply_anoint_line_to_item_raw(utf8_raw, "Stormcharged");
    assert!(updated_utf8.contains("aaaaaaaaaéxx Amulet"));
    assert!(updated_utf8.contains("Implicits: 2\n"));
    assert!(updated_utf8.contains("{enchant}Allocates Stormcharged\n"));
    assert!(!updated_utf8.contains("Mórrigan"));

    for existing_line in [
        "{enchant}Allocates Stormcharged",
        "{crafted}Allocates Stormcharged",
        "{implicit}Allocates Stormcharged",
        "Allocates Stormcharged (enchant)",
        "Allocates Stormcharged (implicit)",
    ] {
        let raw = format!(
            "Rarity: RARE\nDusk Pendant\nSolar Amulet\nImplicits: 2\n{existing_line}\n+15 to Spirit\n+85 to maximum Life\n"
        );
        let replaced = apply_anoint_line_to_item_raw(&raw, "Dimensional Weakspot");
        assert!(
            replaced.contains("Implicits: 2\n{enchant}Allocates Dimensional Weakspot\n+15 to Spirit\n+85 to maximum Life\n"),
            "unexpected replacement output for '{existing_line}':\n{replaced}"
        );
        assert_eq!(
            replaced.matches("Allocates ").count(),
            1,
            "must never leave duplicate Allocates lines:\n{replaced}"
        );
    }

    let clean_raw = "\
Rarity: RARE
Dusk Pendant
Solar Amulet
Implicits: 1
+15 to Spirit
+85 to maximum Life
";
    let added = apply_anoint_line_to_item_raw(clean_raw, "Stormcharged");
    assert_eq!(
        added,
        "Rarity: RARE\nDusk Pendant\nSolar Amulet\nImplicits: 2\n{enchant}Allocates Stormcharged\n+15 to Spirit\n+85 to maximum Life\n"
    );

    let dup_raw = "\
Rarity: RARE
Dusk Pendant
Solar Amulet
Implicits: 3
{enchant}Allocates Stormcharged
Allocates Dimensional Weakspot (enchant)
+15 to Spirit
+85 to maximum Life
";
    let deduped = apply_anoint_line_to_item_raw(dup_raw, "Raw Power");
    assert_eq!(
        deduped,
        "Rarity: RARE\nDusk Pendant\nSolar Amulet\nImplicits: 2\n{enchant}Allocates Raw Power\n+15 to Spirit\n+85 to maximum Life\n"
    );

    let clip_raw = "\
Item Class: Amulets
Rarity: RARE
Dusk Pendant
Solar Amulet
--------
Item Level: 75
--------
Allocates Stormcharged (enchant)
--------
+15 to Spirit (implicit)
--------
+85 to maximum Life
";
    let clip_updated = apply_anoint_line_to_item_raw(clip_raw, "Dimensional Weakspot");
    assert!(clip_updated.contains("{enchant}Allocates Dimensional Weakspot\n"));
    assert!(!clip_updated.contains("Stormcharged"));
    assert!(!clip_updated.contains("Implicits:"));
}

#[test]
fn set0_leaf_branch_enumeration_only_emits_strictly_legal_moves() {
    let graph = common::shared_graph();
    let shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    let ctx = MilestoneContext::for_milestone("endgame").expect("endgame ctx");
    let grants = EngineTreeGrants::infer_from_tree(graph, &shadow);

    let ws1_branches = enumerate_set0_leaf_branches(graph, &shadow, &grants, 1, 6, true);
    let ws2_branches = enumerate_set0_leaf_branches(graph, &shadow, &grants, 2, 6, true);
    assert!(
        !ws1_branches.is_empty() && !ws2_branches.is_empty(),
        "expected movable Set 0 leaf branches for both WS1 and WS2"
    );

    let required: BTreeSet<u32> = shadow.tree.required.iter().copied().collect();
    for (ws, branches) in [(1u8, ws1_branches), (2u8, ws2_branches)] {
        for branch in branches {
            assert!(!branch.node_ids.is_empty() && branch.node_ids.len() <= 6);
            for &nid in &branch.node_ids {
                let node = graph.node(nid).expect("node exists");
                assert!(
                    !node.is_global_only(),
                    "global-only node {nid} must never appear in movable leaf branch"
                );
                assert!(
                    !required.contains(&nid),
                    "protected required node {nid} must not appear in movable leaf branch"
                );
            }

            let mut trial = shadow.clone();
            let bset: BTreeSet<u32> = branch.node_ids.iter().copied().collect();
            trial.tree.nodes.retain(|n| !bset.contains(n));
            if ws == 1 {
                trial
                    .tree
                    .weapon_set_1
                    .extend(branch.node_ids.iter().copied());
            } else {
                trial
                    .tree
                    .weapon_set_2
                    .extend(branch.node_ids.iter().copied());
            }
            let trial_grants = EngineTreeGrants::infer_from_tree(graph, &trial);
            let report = validate_tree(graph, &trial, &ctx, &trial_grants);
            assert!(
                report.legal,
                "moving enumerated leaf branch {:?} to WS{ws} produced illegal tree: {:?}",
                branch.node_ids, report.violations
            );
        }
    }
}

#[test]
fn weapon_set_split_respects_legality_pass5_swap_safety_and_is_deterministic() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let balanced = guardrails.get("balanced").expect("balanced profile");

    let mut sup = common::lock_supervisor();

    let raw_shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    let mut shadow = raw_shadow.clone();
    let wand_ws2 = shadow
        .items
        .iter_mut()
        .find(|it| it.key == "wand-ws2")
        .expect("wand-ws2");
    wand_ws2.raw.push_str("+24 to Intelligence\n");

    let opts = WeaponSetSplitOptions {
        max_rounds: 2,
        max_branch_size: 4,
        max_expansion_candidates_per_set: 20,
        max_paired_branches: 5,
        ..Default::default()
    };

    let ws_res = WeaponSetSplitResources {
        paths: &paths,
        graph,
        db: None,
        keys,
        milestones,
        guardrails,
    };
    let blocked_rep = optimize_weapon_set_split(
        &mut sup,
        &ws_res,
        &raw_shadow,
        &WeaponSetSplitOptions {
            max_rounds: 1,
            ..opts.clone()
        },
    )
    .expect("blocked weapon-set split");
    assert!(
        !blocked_rep.applied,
        "weapon-set split must not accept moves when WS2 attribute floor is unmet"
    );

    let report1 = optimize_weapon_set_split(&mut sup, &ws_res, &shadow, &opts)
        .expect("weapon-set split run 1");

    assert!(report1.tier_c_verified);
    assert!(
        report1.tree_legality.legal,
        "output tree must be strictly legal: {:?}",
        report1.tree_legality.violations
    );
    assert_eq!(report1.active_weapon_sets, vec![1, 2]);
    assert!(
        report1.tree_legality.budget.weapon_set_1_used
            <= report1.tree_legality.budget.weapon_set_cap,
        "WS1 points must stay within Q + C cap"
    );
    assert!(
        report1.tree_legality.budget.weapon_set_2_used
            <= report1.tree_legality.budget.weapon_set_cap,
        "WS2 points must stay within Q + C cap"
    );
    assert!(
        report1.applied && !report1.moves.is_empty(),
        "expected weapon-set split to find improving legal WS1/WS2 moves"
    );
    assert!(
        report1.total_dps_gain_pct > 0.0,
        "expected positive combat DPS gain from WS split, got {}",
        report1.total_dps_gain_pct
    );

    assert!(
        report1.final_pass5.max_ehp_swap_drop_pct
            <= balanced.resources.max_swap_ehp_drop_pct + 1e-6,
        "EHP swap drop {:.2}% exceeded balanced limit {:.2}%",
        report1.final_pass5.max_ehp_swap_drop_pct,
        balanced.resources.max_swap_ehp_drop_pct
    );
    assert!(
        report1.final_pass5.max_phys_max_hit_swap_drop_pct
            <= balanced.resources.max_swap_phys_max_hit_drop_pct + 1e-6,
        "PhysMaxHit swap drop {:.2}% exceeded balanced limit {:.2}%",
        report1.final_pass5.max_phys_max_hit_swap_drop_pct,
        balanced.resources.max_swap_phys_max_hit_drop_pct
    );
    for ws_rep in &report1.final_pass5.weapon_sets {
        assert!(
            ws_rep.spirit_unreserved >= -1e-6,
            "WS{} SpiritUnreserved became negative: {}",
            ws_rep.weapon_set,
            ws_rep.spirit_unreserved
        );
        assert!(
            ws_rep.mana_unreserved >= -1e-6,
            "WS{} ManaUnreserved became negative: {}",
            ws_rep.weapon_set,
            ws_rep.mana_unreserved
        );
        assert!(
            ws_rep.str_val + 1e-6 >= ws_rep.req_str
                && ws_rep.dex_val + 1e-6 >= ws_rep.req_dex
                && ws_rep.int_val + 1e-6 >= ws_rep.req_int,
            "WS{} broke attribute requirements: Str {}/{}, Dex {}/{}, Int {}/{}",
            ws_rep.weapon_set,
            ws_rep.str_val,
            ws_rep.req_str,
            ws_rep.dex_val,
            ws_rep.req_dex,
            ws_rep.int_val,
            ws_rep.req_int
        );
    }

    let report2 = optimize_weapon_set_split(&mut sup, &ws_res, &shadow, &opts)
        .expect("weapon-set split run 2");
    assert_eq!(report1.spec.tree, report2.spec.tree);
    assert_eq!(report1.moves, report2.moves);
    assert_eq!(report1.final_ws_dps, report2.final_ws_dps);

    let mut tight = shadow.clone();
    let base_grants = EngineTreeGrants::infer_from_tree_with_strict(graph, &tight, false);
    let base_leg = validate_tree(
        graph,
        &tight,
        &milestones
            .get("endgame")
            .expect("endgame")
            .to_milestone_context(),
        &base_grants,
    );
    let tight_level = (base_leg
        .budget
        .total_points_used
        .saturating_sub(base_leg.budget.quest_ws_points + base_leg.budget.extra_points)
        + 1) as u8;
    tight.character.level = tight_level;
    let tight_rep = optimize_weapon_set_split(
        &mut sup,
        &ws_res,
        &tight,
        &WeaponSetSplitOptions {
            strict_ws_pool: false,
            max_rounds: 2,
            max_branch_size: 4,
            max_expansion_candidates_per_set: 20,
            max_paired_branches: 6,
            ..Default::default()
        },
    )
    .expect("tight-budget weapon-set split");
    assert!(tight_rep.tier_c_verified);
    assert!(
        tight_rep.tree_legality.legal,
        "tight-budget WS split must stay legal: {:?}",
        tight_rep.tree_legality.violations
    );
    assert!(
        tight_rep.final_pass5.max_ehp_swap_drop_pct
            <= balanced.resources.max_swap_ehp_drop_pct + 1e-6
            && tight_rep.final_pass5.max_phys_max_hit_swap_drop_pct
                <= balanced.resources.max_swap_phys_max_hit_drop_pct + 1e-6
    );
    assert!(
        tight_rep.tree_legality.budget.total_points_used
            <= tight_rep.tree_legality.budget.total_points_cap
    );
    assert!(
        tight_rep.applied,
        "tight-budget WS split must find and apply beneficial Set 0 -> WS1/WS2 moves"
    );
    assert!(
        tight_rep.moves.iter().any(|m| !m.moved_nodes.is_empty()),
        "tight-budget split moves must move Set 0 leaf branches into WS1/WS2: {:?}",
        tight_rep.moves
    );

    let mut single_ws = shadow.clone();
    let removed_ws2: BTreeSet<u32> = single_ws.tree.weapon_set_2.drain(..).collect();
    single_ws
        .tree
        .attributes
        .str
        .retain(|n| !removed_ws2.contains(n));
    single_ws
        .tree
        .attributes
        .dex
        .retain(|n| !removed_ws2.contains(n));
    single_ws
        .tree
        .attributes
        .int
        .retain(|n| !removed_ws2.contains(n));
    single_ws.items.retain(|it| {
        !matches!(
            it.slot.as_deref(),
            Some("Weapon 1 Swap" | "Weapon 2 Swap" | "Weapon 1 Set 3" | "Weapon 2 Set 3")
        )
    });
    for g in &mut single_ws.skills {
        g.sets = vec![1];
    }
    let single_rep =
        optimize_weapon_set_split(&mut sup, &ws_res, &single_ws, &opts).expect("single-WS split");
    assert!(!single_rep.applied);
    assert!(single_rep.moves.is_empty());
    assert_eq!(single_rep.spec.tree, single_ws.tree);
}

#[test]
fn weapon_set_split_pages_past_starved_window_and_rolls_back_unrefilled_dual_split() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();

    let mut shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    shadow
        .items
        .iter_mut()
        .find(|it| it.key == "wand-ws2")
        .expect("wand-ws2")
        .raw
        .push_str("+24 to Intelligence\n");

    let endgame_ctx = milestones
        .get("endgame")
        .expect("endgame")
        .to_milestone_context();
    let base_grants = EngineTreeGrants::infer_from_tree_with_strict(graph, &shadow, false);
    let base_leg = validate_tree(graph, &shadow, &endgame_ctx, &base_grants);
    let tight_level = (base_leg
        .budget
        .total_points_used
        .saturating_sub(base_leg.budget.quest_ws_points + base_leg.budget.extra_points)
        + 1) as u8;
    let mut tight = shadow.clone();
    tight.character.level = tight_level;
    let tight_leg = validate_tree(
        graph,
        &tight,
        &endgame_ctx,
        &EngineTreeGrants::infer_from_tree_with_strict(graph, &tight, false),
    );
    let start_total = tight_leg.budget.total_points_used;
    assert_eq!(start_total, tight_leg.budget.total_points_cap);

    let mut sup = common::lock_supervisor();

    let ws_res = WeaponSetSplitResources {
        paths: &paths,
        graph,
        db: None,
        keys,
        milestones,
        guardrails,
    };
    let no_expand_rep = optimize_weapon_set_split(
        &mut sup,
        &ws_res,
        &tight,
        &WeaponSetSplitOptions {
            allow_ws_expansion: false,
            max_rounds: 4,
            max_branch_size: 4,
            max_paired_branches: 4,
            ..Default::default()
        },
    )
    .expect("no-expansion weapon-set split");
    assert!(no_expand_rep.tree_legality.legal);
    assert!(
        no_expand_rep.tree_legality.budget.total_points_used >= start_total,
        "allow_ws_expansion=false must never drop total_points_used below {start_total}, got {}",
        no_expand_rep.tree_legality.budget.total_points_used
    );

    let unrefillable_rep = optimize_weapon_set_split(
        &mut sup,
        &ws_res,
        &tight,
        &WeaponSetSplitOptions {
            allow_ws_expansion: true,
            max_rounds: 6,
            max_branch_size: 4,
            max_expansion_candidates_per_set: 16,
            max_paired_branches: 4,
            min_dps_gain_pct: 500.0,
            ..Default::default()
        },
    )
    .expect("unrefillable dual-split rollback check");
    assert!(unrefillable_rep.tree_legality.legal);
    assert_eq!(
        unrefillable_rep.tree_legality.budget.total_points_used, start_total,
        "unrefilled DualBranchSplit must roll back to starting {start_total} total points"
    );
    assert!(!unrefillable_rep.applied);
    assert!(unrefillable_rep.moves.is_empty());
    assert!(
        unrefillable_rep
            .notes
            .iter()
            .any(|n| n.contains("rolled back")),
        "expected rollback diagnostic note, got {:?}",
        unrefillable_rep.notes
    );

    let paged_rep = optimize_weapon_set_split(
        &mut sup,
        &ws_res,
        &tight,
        &WeaponSetSplitOptions {
            allow_ws_expansion: true,
            max_rounds: 4,
            max_branch_size: 4,
            max_expansion_candidates_per_set: 4,
            max_paired_branches: 4,
            ..Default::default()
        },
    )
    .expect("tiny-window paged weapon-set split");
    assert!(paged_rep.tree_legality.legal);
    assert!(paged_rep.applied && paged_rep.total_dps_gain_pct > 0.0);
    assert!(
        paged_rep.tree_legality.budget.total_points_used >= start_total,
        "paged weapon-set split must retain at least {start_total} points, got {}",
        paged_rep.tree_legality.budget.total_points_used
    );
    assert!(
        paged_rep.moves.iter().any(|m| !m.added_nodes.is_empty()),
        "expected paged split to allocate WS expansion nodes: {:?}",
        paged_rep.moves
    );
}

#[test]
fn anoint_proposer_ranks_unallocated_notables_with_valid_recipes_and_tier_c_parity() {
    let db = common::open_db();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");

    let mut sup = common::lock_supervisor();

    let opts = AnointOptions {
        top_n: 10,
        metric: AnointMetric::FullDps,
        include_unverified_coverage: false,
        verify_top_with_tier_c: true,
        ..Default::default()
    };
    let report =
        propose_anoints(&mut sup, &db, keys, milestones, &shadow, &opts).expect("propose anoints");

    assert!(
        report.total_recipe_notables_in_db >= 900,
        "expected >=900 recipe notables in poe2.db, got {}",
        report.total_recipe_notables_in_db
    );
    assert!(
        report.evaluated_count >= 500,
        "expected full DB scan of >=500 unallocated full-coverage notables, got {}",
        report.evaluated_count
    );
    assert!(
        report.skipped_unverified_count > 0,
        "expected unverified/partial notables to be tracked in skipped_unverified_count"
    );
    assert_eq!(report.recommendations.len(), 10);

    let mut tree_alloc: BTreeSet<u32> = BTreeSet::new();
    tree_alloc.extend(shadow.tree.nodes.iter().copied());
    tree_alloc.extend(shadow.tree.weapon_set_1.iter().copied());
    tree_alloc.extend(shadow.tree.weapon_set_2.iter().copied());
    tree_alloc.extend(shadow.tree.weapon_set_3.iter().copied());

    for (idx, rec) in report.recommendations.iter().enumerate() {
        assert_eq!(rec.rank, idx + 1);
        assert!(
            !tree_alloc.contains(&rec.node_id),
            "already-allocated notable {} must never be proposed as anoint",
            rec.node_id
        );
        assert_eq!(
            rec.recipe.len(),
            3,
            "anoint recommendation {} ({}) must carry 3-emotion recipe",
            rec.node_id,
            rec.name
        );
        assert!(
            matches!(
                rec.coverage_status,
                CoverageOverallStatus::Full | CoverageOverallStatus::NoLines
            ),
            "default mode must only rank full-coverage notables, got {:?} for {}",
            rec.coverage_status,
            rec.name
        );
        if idx > 0 {
            assert!(
                report.recommendations[idx - 1].score >= rec.score - 1e-9,
                "anoint recommendations must be sorted descending by score"
            );
        }
    }

    let top = &report.recommendations[0];
    assert!(
        top.score > 0.0 && top.full_dps.delta > 0.0,
        "top anoint {} should provide positive DPS gain, got delta={}",
        top.name,
        top.full_dps.delta
    );

    let tc = report
        .top_tier_c_verification
        .as_ref()
        .expect("top_tier_c_verification present");
    assert!(
        tc.verified,
        "top anoint '{}' ({}) failed Tier C Amulet verification: {:?}",
        tc.name, tc.node_id, tc.note
    );
    let tc_full = tc.tier_c_full_dps.expect("tier_c_full_dps");
    let tier_a_full = top.full_dps.candidate;
    let rel_diff = ((tc_full - tier_a_full).abs()) / tier_a_full.abs().max(1.0);
    assert!(
        rel_diff < 1e-4,
        "Tier A ({tier_a_full}) and Tier C ({tc_full}) FullDPS diverged by {rel_diff:.6} for top anoint '{}'",
        top.name
    );
}

#[test]
fn anoint_proposer_handles_utf8_enchant_and_clipboard_anoints_without_double_anointing() {
    let db = common::open_db();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");

    let mut sup = common::lock_supervisor();

    let subset_ids = vec![2344, 38535, 51184];
    let base_opts = AnointOptions {
        top_n: 5,
        candidate_node_ids: Some(subset_ids),
        verify_top_with_tier_c: true,
        ..Default::default()
    };
    let base_rep = propose_anoints(&mut sup, &db, keys, milestones, &shadow, &base_opts)
        .expect("baseline subset anoints");
    assert!(base_rep.recommendations.len() >= 2);
    let top = &base_rep.recommendations[0];
    let second = &base_rep.recommendations[1];
    assert!(
        top.full_dps.delta > 0.0,
        "top subset anoint should yield positive DPS gain"
    );
    assert!(
        base_rep
            .top_tier_c_verification
            .as_ref()
            .is_some_and(|v| v.verified),
        "baseline subset top anoint must Tier C verify"
    );

    let mut enchant_spec = shadow.clone();
    enchant_spec
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Ring 1"))
        .expect("ring-1")
        .raw
        .push_str("aaaaaaaaaéxx\n");
    let amulet_ench = enchant_spec
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Amulet"))
        .expect("amulet");
    amulet_ench.raw = amulet_ench
        .raw
        .replace("Dusk Pendant", "aaaaaaaaaéxx Pendant");
    amulet_ench.raw = apply_anoint_line_to_item_raw(&amulet_ench.raw, &second.name);
    assert!(
        amulet_ench
            .raw
            .contains(&format!("{{enchant}}Allocates {}", second.name))
    );

    let ench_rep = propose_anoints(&mut sup, &db, keys, milestones, &enchant_spec, &base_opts)
        .expect("propose over {enchant} amulet with UTF-8 text");
    assert!(
        ench_rep.existing_anoint_node_ids.contains(&second.node_id),
        "must detect existing {{enchant}} anoint {}",
        second.node_id
    );
    assert_eq!(ench_rep.recommendations[0].node_id, top.node_id);
    assert!(
        (ench_rep.recommendations[0].full_dps.candidate - top.full_dps.candidate).abs() < 1e-4,
        "must not double-anoint over {{enchant}}: got {} vs single-anoint {}",
        ench_rep.recommendations[0].full_dps.candidate,
        top.full_dps.candidate
    );
    let ench_tc = ench_rep
        .top_tier_c_verification
        .as_ref()
        .expect("tier C verification present");
    assert!(
        ench_tc.verified,
        "{{enchant}} replacement Tier C failed: {:?}",
        ench_tc.note
    );

    for clip_amulet_raw in [
        format!(
            "Rarity: RARE\nDusk Pendant\nSolar Amulet\nLevelReq: 30\nImplicits: 2\nAllocates {} (enchant)\n+15 to Spirit\n+85 to maximum Life\n+25 to Spirit\n+18 to all Attributes\n+30% to Fire Resistance\n+28% to Cold Resistance\n",
            second.name
        ),
        format!(
            "Item Class: Amulets\nRarity: RARE\nDusk Pendant\nSolar Amulet\n--------\nRequirements:\nLevel: 30\n--------\nAllocates {} (enchant)\n--------\n+15 to Spirit (implicit)\n--------\n+85 to maximum Life\n+25 to Spirit\n+18 to all Attributes\n+30% to Fire Resistance\n+28% to Cold Resistance\n",
            second.name
        ),
    ] {
        let mut clip_spec = shadow.clone();
        clip_spec
            .items
            .iter_mut()
            .find(|it| it.slot.as_deref() == Some("Amulet"))
            .expect("amulet")
            .raw = clip_amulet_raw;

        let clip_rep = propose_anoints(&mut sup, &db, keys, milestones, &clip_spec, &base_opts)
            .expect("propose over (enchant) clipboard amulet");
        assert!(
            clip_rep.existing_anoint_node_ids.contains(&second.node_id),
            "must detect existing (enchant) anoint {}",
            second.node_id
        );
        assert_eq!(clip_rep.recommendations[0].node_id, top.node_id);
        assert!(
            (clip_rep.recommendations[0].full_dps.candidate - top.full_dps.candidate).abs() < 1e-4,
            "must not double-anoint over (enchant): got {} vs {}",
            clip_rep.recommendations[0].full_dps.candidate,
            top.full_dps.candidate
        );
        let clip_tc = clip_rep
            .top_tier_c_verification
            .as_ref()
            .expect("tier C verification present");
        assert!(
            clip_tc.verified,
            "(enchant) replacement Tier C failed: {:?}",
            clip_tc.note
        );
    }
}

#[test]
fn support_ranker_ranks_legal_supports_via_tier_b_with_resource_and_conditional_flags() {
    let db = common::open_db();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");

    let mut sup = common::lock_supervisor();

    let fb_scan =
        compatible_supports_for_group(&db, &shadow.skills[0], None, true).expect("scan Fireball");
    let fb_compatible_ids: BTreeSet<&str> = fb_scan
        .compatible
        .iter()
        .map(|c| c.gem_id.as_str())
        .collect();
    let mut selected: Vec<String> = [
        "Metadata/Items/Gems/SupportGemElementalFocus",
        "Metadata/Items/Gem/SupportGemConsideredCasting",
        "Metadata/Items/Gems/SupportGemConcentratedEffect",
        "Metadata/Items/Gems/SupportGemFirePenetrationTwo",
        "Metadata/Items/Gems/SupportGemElementalPenetration",
        "Metadata/Items/Gems/SupportGemAcceleration",
        "Metadata/Items/Gems/SupportGemArcaneSurge",
        "Metadata/Items/Gem/SupportGemBoneShrapnel",
    ]
    .into_iter()
    .filter(|id| fb_compatible_ids.contains(id))
    .map(ToString::to_string)
    .collect();
    assert!(
        selected.len() >= 7,
        "expected >=7 curated Fireball supports to be compatible, got {}",
        selected.len()
    );
    for cond in fb_scan
        .compatible
        .iter()
        .filter(|c| c.conditional_padding)
        .take(3)
    {
        if !selected.contains(&cond.gem_id) {
            selected.push(cond.gem_id.clone());
        }
    }

    let opts = SupportRankOptions {
        group_index: 1,
        metric: SupportRankMetric::CombinedDps,
        top_n: 0,
        candidate_support_ids: Some(selected.clone()),
        ..Default::default()
    };

    let report =
        rank_supports(&mut sup, &db, keys, milestones, &shadow, &opts).expect("rank supports");

    assert_eq!(report.group_index, 1);
    assert_eq!(report.weapon_set, 1);
    assert!(
        report.skipped_errors.is_empty(),
        "unexpected Tier B errors on clean Fireball supports: {:?}",
        report.skipped_errors
    );
    assert_eq!(report.evaluated_count, selected.len());
    assert_eq!(report.rankings.len(), selected.len());
    assert!(
        report
            .rankings
            .iter()
            .any(|r| r.gem_id == "Metadata/Items/Gem/SupportGemBoneShrapnel"),
        "expected Bone Shrapnel to evaluate cleanly in rankings"
    );

    for (idx, eval) in report.rankings.iter().enumerate() {
        assert_eq!(eval.rank, idx + 1);
        assert!(eval.combined_dps.delta.is_finite());
        assert!(eval.spirit_cost_delta.is_finite());
        assert!(eval.mana_per_second_cost.delta.is_finite());
        assert!(eval.req_int.candidate.is_finite());
        if idx > 0 {
            assert!(
                report.rankings[idx - 1].score >= eval.score - 1e-9,
                "support rankings must be sorted descending by score"
            );
        }
    }

    let top = &report.rankings[0];
    assert!(
        top.combined_dps.delta > 0.0,
        "top Fireball support '{}' must yield positive real DPS delta, got {}",
        top.name,
        top.combined_dps.delta
    );
    assert!(
        report
            .rankings
            .iter()
            .any(|r| r.conditional_padding && !r.conditional_lines.is_empty()),
        "expected conditional-padding support to be flagged in SupportRankReport"
    );

    let spirit_opts = SupportRankOptions {
        group_index: 4,
        weapon_set: Some(1),
        metric: SupportRankMetric::FullDps,
        top_n: 5,
        candidate_support_ids: Some(vec![
            "Metadata/Items/Gem/SupportGemCoolHeaded".to_string(),
            "Metadata/Items/Gem/SupportGemMysticismTwo".to_string(),
        ]),
        ..Default::default()
    };
    let spirit_rep = rank_supports(&mut sup, &db, keys, milestones, &shadow, &spirit_opts)
        .expect("rank Spirit supports on Ghost Dance");
    assert!(spirit_rep.skipped_errors.is_empty());
    let cool = spirit_rep
        .rankings
        .iter()
        .find(|r| r.gem_id == "Metadata/Items/Gem/SupportGemCoolHeaded")
        .expect("Cool Headed evaluated on Ghost Dance");
    assert!(
        (cool.spirit_cost_delta - 15.0).abs() < 1e-3,
        "expected Cool Headed to add +15 Spirit cost, got {}",
        cool.spirit_cost_delta
    );
    let myst2 = spirit_rep
        .rankings
        .iter()
        .find(|r| r.gem_id == "Metadata/Items/Gem/SupportGemMysticismTwo")
        .expect("Mysticism II evaluated on Ghost Dance");
    assert!(
        (myst2.spirit_cost_delta - 30.0).abs() < 1e-3,
        "expected Mysticism II to add +30 Spirit cost, got {}",
        myst2.spirit_cost_delta
    );

    let recovery_dir = tempfile::tempdir().expect("tempdir for recovery db");
    let recovery_db_path = recovery_dir.path().join("recovery.db");
    {
        let mut rdb = IndexDb::create_fresh_for_ingest(&recovery_db_path).expect("create temp db");
        rdb.connection()
            .execute(
                "INSERT INTO meta (key, value) VALUES ('schema_version', ?1)",
                [SCHEMA_VERSION],
            )
            .expect("insert schema_version");
        for (kind, id) in [
            ("gem", "Metadata/Items/Gem/SkillGemFireball"),
            (
                "support",
                "Metadata/Items/Gems/SupportGemControlledDestruction",
            ),
            ("support", "Metadata/Items/Gems/SupportGemElementalFocus"),
        ] {
            if let Some(row) = db.get_entity(kind, id, "").expect("fetch real entity") {
                rdb.connection_mut()
                    .execute(
                        "INSERT INTO entities (kind, id, name, scope, json) VALUES (?1, ?2, ?3, ?4, ?5)",
                        rusqlite::params![
                            row.kind,
                            row.id,
                            row.name,
                            row.scope,
                            row.json.to_string(),
                        ],
                    )
                    .expect("insert real entity");
            }
        }
        rdb.connection_mut()
            .execute(
                "INSERT INTO entities (kind, id, name, scope, json) VALUES ('support', ?1, 'Synthetic Broken Support', '', ?2)",
                rusqlite::params![
                    "Metadata/Items/Gems/SupportGemSyntheticInvalid",
                    r#"{"id":"Metadata/Items/Gems/SupportGemSyntheticInvalid","pob_id":"Metadata/Items/Gems/SupportGemSyntheticInvalid","granted_effect_id":"SupportSyntheticInvalid","name":"Synthetic Broken Support","natural_max_level":1,"require_skill_types":[],"exclude_skill_types":[],"add_skill_types":[],"description":""}"#,
                ],
            )
            .expect("insert synthetic broken support");
        rdb.finalize_for_rename().expect("finalize recovery db");
    }
    let recovery_db = IndexDb::open_readonly(&recovery_db_path).expect("open recovery db");
    let recovery_opts = SupportRankOptions {
        group_index: 1,
        metric: SupportRankMetric::CombinedDps,
        top_n: 5,
        candidate_support_ids: Some(vec![
            "Metadata/Items/Gems/SupportGemSyntheticInvalid".to_string(),
            "Metadata/Items/Gems/SupportGemElementalFocus".to_string(),
        ]),
        ..Default::default()
    };
    let rec_rep = rank_supports(
        &mut sup,
        &recovery_db,
        keys,
        milestones,
        &shadow,
        &recovery_opts,
    )
    .expect("rank_supports recovers from worker SwapGem error");
    assert_eq!(rec_rep.skipped_errors.len(), 1);
    assert_eq!(rec_rep.rankings.len(), 1);
    assert_eq!(
        rec_rep.rankings[0].gem_id,
        "Metadata/Items/Gems/SupportGemElementalFocus"
    );
    assert!(rec_rep.rankings[0].combined_dps.delta > 0.0);

    let rep_opts = SupportRankOptions {
        group_index: 1,
        replace_gem_index: Some(2),
        metric: SupportRankMetric::CombinedDps,
        top_n: 5,
        candidate_support_ids: Some(vec![
            "Metadata/Items/Gems/SupportGemControlledDestruction".to_string(),
            "Metadata/Items/Gems/SupportGemElementalFocus".to_string(),
            "Metadata/Items/Gem/SupportGemConsideredCasting".to_string(),
        ]),
        ..Default::default()
    };
    let rep1 = rank_supports(&mut sup, &db, keys, milestones, &shadow, &rep_opts)
        .expect("replace support run 1");
    let rep2 = rank_supports(&mut sup, &db, keys, milestones, &shadow, &rep_opts)
        .expect("replace support run 2");
    assert_eq!(rep1.rankings, rep2.rankings);
    let self_entry = rep1
        .rankings
        .iter()
        .find(|r| r.gem_id == "Metadata/Items/Gems/SupportGemControlledDestruction")
        .expect("Controlled Destruction present when replacing slot 2");
    assert!(
        self_entry.combined_dps.delta.abs() < 1e-3,
        "replacing slot with identical support should yield ~0 DPS delta, got {}",
        self_entry.combined_dps.delta
    );
}

#[test]
fn support_ranker_ranks_minion_skills_using_minion_outputs() {
    let db = common::open_db();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();

    let mut minion_spec = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    minion_spec.skills = vec![SkillGroup {
        role: "boss".to_string(),
        enabled: true,
        sets: vec![1],
        full_dps: false,
        label: Some("Skeletal Sniper".to_string()),
        gems: vec![GemSpec {
            id: "Metadata/Items/Gems/SkillGemSkeletalSniper".to_string(),
            level: 20,
            quality: 0,
            ..Default::default()
        }],
        ..Default::default()
    }];
    minion_spec.character.weapon_set = 1;
    minion_spec.character.main_socket_group = 1;

    let mut sup = common::lock_supervisor();

    let opts = SupportRankOptions {
        group_index: 1,
        weapon_set: Some(1),
        metric: SupportRankMetric::CombinedDps,
        top_n: 0,
        candidate_support_ids: Some(vec![
            "Metadata/Items/Gems/SupportGemMartialTempo".to_string(),
            "Metadata/Items/Gems/SupportGemScattershot".to_string(),
        ]),
        ..Default::default()
    };

    let rep = rank_supports(&mut sup, &db, keys, milestones, &minion_spec, &opts)
        .expect("rank supports on Skeletal Sniper");
    assert!(
        rep.skipped_errors.is_empty(),
        "unexpected errors ranking Skeletal Sniper supports: {:?}",
        rep.skipped_errors
    );
    assert!(
        rep.baseline_combined_dps > 0.0,
        "Skeletal Sniper baseline_combined_dps must fall back to minion_outputs, got {}",
        rep.baseline_combined_dps
    );
    assert_eq!(rep.rankings.len(), 2);

    let rapid = rep
        .rankings
        .iter()
        .find(|r| r.gem_id == "Metadata/Items/Gems/SupportGemMartialTempo")
        .expect("Rapid Attacks I ranked for Skeletal Sniper");
    assert_eq!(rapid.rank, 1);
    assert!(
        rapid.combined_dps.delta > 0.0,
        "Rapid Attacks I must increase Skeletal Sniper minion DPS, got delta={}",
        rapid.combined_dps.delta
    );
    let pct = rapid.combined_dps.pct.expect("rapid pct");
    assert!(
        (pct - 15.0).abs() < 1.0,
        "expected ~+15% Minion Attack Speed DPS gain from Rapid Attacks I, got {pct:.2}%"
    );

    let multi = rep
        .rankings
        .iter()
        .find(|r| r.gem_id == "Metadata/Items/Gems/SupportGemScattershot")
        .expect("Multishot I ranked for Skeletal Sniper");
    assert!(multi.combined_dps.base > 0.0 && multi.combined_dps.candidate > 0.0);
}

#[test]
fn sensitivity_report_produces_reproducible_weights_with_clean_probe_parsing() {
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    let duelist = common::load_fixture_spec("regress/duelist_maa_triset.toml");

    let mut sup = common::lock_supervisor();
    let opts = SensitivityOptions::default();

    let rep1 = run_sensitivity_report(&mut sup, keys, milestones, &shadow, &opts)
        .expect("sensitivity report 1");
    let rep2 = run_sensitivity_report(&mut sup, keys, milestones, &shadow, &opts)
        .expect("sensitivity report 2");

    assert_eq!(rep1.probes.len(), default_sensitivity_probes().len());
    assert!(
        rep1.all_probes_parsed_cleanly,
        "every default sensitivity probe must parse cleanly in PoB2; failed probes: {:?}",
        rep1.probes
            .iter()
            .filter(|p| !p.probe_parsed_cleanly)
            .map(|p| (&p.probe_id, &p.probe_unparsed_lines, &p.probe_partial_lines))
            .collect::<Vec<_>>()
    );
    assert_eq!(rep1.probes, rep2.probes);
    assert_eq!(rep1.top_offence_weights, rep2.top_offence_weights);
    assert_eq!(rep1.top_defence_weights, rep2.top_defence_weights);
    assert!(!rep1.top_offence_weights.is_empty());
    assert!(!rep1.top_defence_weights.is_empty());

    fn find_probe<'a>(
        rep: &'a poe2lab::optimizer::SensitivityReport,
        id: &str,
    ) -> &'a poe2lab::optimizer::ProbeSensitivityResult {
        rep.probes
            .iter()
            .find(|p| p.probe_id == id)
            .unwrap_or_else(|| panic!("missing probe {id}"))
    }

    assert!(find_probe(&rep1, "skill_level_1").dps_gain_pct > 0.0);
    assert!(find_probe(&rep1, "spell_damage_20").dps_gain_pct > 0.0);
    assert!(find_probe(&rep1, "cast_speed_10").dps_gain_pct > 0.0);
    assert!(find_probe(&rep1, "attack_damage_20").dps_gain_pct.abs() < 1e-6);

    assert!(find_probe(&rep1, "life_100").life.delta > 0.0);
    assert!(find_probe(&rep1, "life_100").ehp_gain_pct > 0.0);
    assert!(find_probe(&rep1, "es_50").energy_shield.delta > 0.0);
    assert!(find_probe(&rep1, "armour_100").armour.delta >= 100.0 - 1e-6);
    assert!(find_probe(&rep1, "evasion_100").evasion.delta >= 100.0 - 1e-6);
    assert!(find_probe(&rep1, "spirit_30").spirit.delta >= 30.0 - 1e-6);

    for w in rep1.top_offence_weights.windows(2) {
        assert!(w[0].gain_pct >= w[1].gain_pct - 1e-9);
    }
    for w in rep1.top_defence_weights.windows(2) {
        assert!(w[0].gain_pct >= w[1].gain_pct - 1e-9);
    }

    let duelist_rep = run_sensitivity_report(&mut sup, keys, milestones, &duelist, &opts)
        .expect("duelist sensitivity report");
    assert!(duelist_rep.all_probes_parsed_cleanly);
    assert!(find_probe(&duelist_rep, "flat_phys_attacks_15").dps_gain_pct > 0.0);
    assert!(find_probe(&duelist_rep, "attack_damage_20").dps_gain_pct > 0.0);
    assert!(find_probe(&duelist_rep, "attack_speed_10").dps_gain_pct > 0.0);
    assert!(find_probe(&duelist_rep, "armour_100").armour.delta >= 100.0 - 1e-6);
    assert!(find_probe(&duelist_rep, "armour_100").phys_max_hit.delta > 0.0);
    assert!(find_probe(&duelist_rep, "life_100").ehp_gain_pct > 0.0);

    let mut no_belt = shadow.clone();
    no_belt
        .items
        .retain(|it| it.slot.as_deref() != Some("Belt"));
    let empty_carrier_rep = run_sensitivity_report(&mut sup, keys, milestones, &no_belt, &opts)
        .expect("sensitivity report with empty Belt slot");
    assert_eq!(empty_carrier_rep.carrier_slot, "extra_mods");
    assert!(!empty_carrier_rep.carrier_was_empty);
    assert!(empty_carrier_rep.all_probes_parsed_cleanly);
    assert!(find_probe(&empty_carrier_rep, "life_100").life.delta > 0.0);
    assert!(find_probe(&empty_carrier_rep, "skill_level_1").dps_gain_pct > 0.0);
}

#[test]
fn stat_priority_ranks_real_slot_affixes_on_equipped_items_and_empty_slots() {
    let paths = common::workspace_paths();
    common::ensure_default_index_db();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let mut sup = common::lock_supervisor();
    let mut rank = |spec: &poe2lab::buildspec::BuildSpec| {
        sensitivity_with_supervisor(
            &paths,
            &mut sup,
            keys,
            milestones,
            ServiceInput {
                source: "test".to_string(),
                input_format: InputFormat::BuildSpecToml,
                spec,
            },
            &SensitivityOptions::default(),
        )
        .expect("stat priority report")
        .slots
    };

    let duelist = common::load_fixture_spec("regress/duelist_maa_triset.toml");
    let duelist_slots = rank(&duelist);
    let main_hand = duelist_slots
        .iter()
        .find(|s| s.slot == "Weapon 1")
        .expect("main hand ranked");
    assert!(main_hand.equipped);
    assert!(
        main_hand
            .affixes
            .iter()
            .any(|a| a.group == "LocalPhysicalDamagePercent" && a.dps_gain_pct > 0.0),
        "local weapon % physical damage must be measured on the weapon itself, got {:?}",
        main_hand.affixes
    );

    let mut fresh = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    fresh.character.level = 20;
    fresh
        .items
        .retain(|it| !matches!(it.slot.as_deref(), Some("Helmet" | "Gloves")));
    let fresh_slots = rank(&fresh);
    let helmet = fresh_slots
        .iter()
        .find(|s| s.slot == "Helmet")
        .expect("empty helmet ranked");
    assert!(!helmet.equipped);
    assert!(
        helmet.affixes.iter().any(|a| a.group == "IncreasedLife"),
        "flat life rolls on every helmet base, got {:?}",
        helmet.affixes
    );
    for slot in &fresh_slots {
        assert!(
            slot.affixes.iter().all(|a| a.tier_level <= 20),
            "{} lists a tier above item level 20: {:?}",
            slot.slot,
            slot.affixes
        );
        assert!(
            slot.equipped || slot.affixes.iter().all(|a| !a.group.starts_with("Local")),
            "empty {} must not assume a defence type: {:?}",
            slot.slot,
            slot.affixes
        );
        assert!(slot.affixes.windows(2).all(|w| w[0].score >= w[1].score));
    }
}

#[test]
fn stat_priority_measures_each_affix_against_the_equipped_item() {
    let paths = common::workspace_paths();
    common::ensure_default_index_db();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let mut sup = common::lock_supervisor();

    let mut spec = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    spec.character.level = 20;
    let helmet_raw = [
        "Item Class: Helmets",
        "Rarity: Rare",
        "Test Crown",
        "Shabby Hood",
        "--------",
        "Requires: Level 4",
        "--------",
        "Item Level: 20",
        "--------",
        "{ Prefix Modifier \"Hale\" (Tier: 10) \u{2014} Life }",
        "+13(10-19) to maximum Life",
        "{ Fractured Suffix Modifier \"of the Whelpling\" (Tier: 8) \u{2014} Elemental, Fire, Resistance }",
        "+10(6-10)% to Fire Resistance",
        "{ Suffix Modifier \"of the Seal\" (Tier: 8) \u{2014} Elemental, Cold, Resistance }",
        "+8(6-10)% to Cold Resistance",
        "{ Suffix Modifier \"of the Taskmaster\" (Tier: 2) \u{2014} Minion, Gem }",
        "+1 to Level of all Minion Skills",
    ]
    .join("\n");
    spec.items.retain(|it| it.slot.as_deref() != Some("Helmet"));
    spec.items
        .push(common::make_item("test-helm", Some("Helmet"), &helmet_raw));

    let report = sensitivity_with_supervisor(
        &paths,
        &mut sup,
        keys,
        milestones,
        ServiceInput {
            source: "test".to_string(),
            input_format: InputFormat::BuildSpecToml,
            spec: &spec,
        },
        &SensitivityOptions::default(),
    )
    .expect("stat priority report");
    let json = serde_json::to_value(&report).expect("serialize sensitivity report");
    let slots = json["slots"].as_array().expect("slots array");
    let helmet = slots
        .iter()
        .find(|s| s["slot"] == "Helmet")
        .expect("helmet slot");

    assert_eq!(helmet["equipped"].as_bool(), Some(true));
    assert_eq!(
        helmet["open_prefixes"].as_u64(),
        Some(2),
        "expected 2 open prefixes on Helmet, got {helmet}"
    );
    assert_eq!(
        helmet["open_suffixes"].as_u64(),
        Some(0),
        "expected 0 open suffixes on Helmet, got {helmet}"
    );

    let affixes = helmet["affixes"].as_array().expect("helmet affixes");
    let replaces_lines = |entry: &serde_json::Value| -> Vec<Vec<String>> {
        entry["replaces"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| {
                r["lines"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|l| l.as_str().unwrap_or_default().to_string())
                    .collect()
            })
            .collect()
    };

    let life = affixes
        .iter()
        .find(|a| a["group"] == "IncreasedLife")
        .expect("IncreasedLife entry on Helmet");
    assert_eq!(life["action"].as_str(), Some("upgrade"), "life={life}");
    assert_eq!(
        replaces_lines(life),
        vec![vec!["+13 to maximum Life".to_string()]]
    );

    let crit = affixes
        .iter()
        .find(|a| a["group"] == "CriticalStrikeChance")
        .expect("CriticalStrikeChance entry on Helmet");
    assert_eq!(crit["action"].as_str(), Some("swap"), "crit={crit}");
    assert_eq!(
        replaces_lines(crit),
        vec![vec!["+1 to Level of all Minion Skills".to_string()]]
    );

    for entry in affixes {
        assert_ne!(entry["group"].as_str(), Some("FireResistance"));
        if entry["is_prefix"].as_bool() == Some(false) {
            assert_ne!(entry["action"].as_str(), Some("add"), "entry={entry}");
        } else {
            assert_ne!(entry["action"].as_str(), Some("swap"), "entry={entry}");
        }
    }

    assert!(
        slots.iter().any(|s| s["slot"] == "Ring 2"),
        "Ring 2 must be ranked"
    );
    let next_upgrades = json["next_upgrades"]
        .as_array()
        .expect("next_upgrades array");
    assert!(next_upgrades.len() <= 5);
    let mut seen_slots = BTreeSet::new();
    for entry in next_upgrades {
        let slot = entry["slot"].as_str().expect("next_upgrades slot");
        assert!(seen_slots.insert(slot), "duplicate slot {slot}");
    }
    assert!(next_upgrades.windows(2).all(|w| {
        w[0]["score"].as_f64().unwrap_or(0.0) >= w[1]["score"].as_f64().unwrap_or(0.0)
    }));
}

#[test]
fn gear_targets_follow_the_plan_and_failed_floors_instead_of_the_worn_item() {
    let paths = common::workspace_paths();
    common::ensure_default_index_db();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let mut sup = common::lock_supervisor();
    let mut find = |spec: &poe2lab::buildspec::BuildSpec, plan: Option<GearPlan>| {
        sensitivity_with_supervisor(
            &paths,
            &mut sup,
            keys,
            milestones,
            ServiceInput {
                source: "test".to_string(),
                input_format: InputFormat::BuildSpecToml,
                spec,
            },
            &SensitivityOptions {
                milestone: Some("act2".to_string()),
                plan,
                ..Default::default()
            },
        )
        .expect("gear target report")
        .gear_targets
    };
    let slot = |targets: &[GearTarget], name: &str| -> GearTarget {
        targets
            .iter()
            .find(|t| t.slot == name)
            .unwrap_or_else(|| panic!("{name} target"))
            .clone()
    };
    let equip = |spec: &mut poe2lab::buildspec::BuildSpec, slot: &str, raw: &str| {
        spec.items.retain(|it| it.slot.as_deref() != Some(slot));
        spec.items.push(common::make_item(slot, Some(slot), raw));
    };

    let mut spec = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    spec.character.level = 20;
    let mut plan = spec.clone();
    equip(&mut plan, "Weapon 1", "Rarity: NORMAL\nShortbow");
    equip(&mut plan, "Weapon 2", "Rarity: NORMAL\nBroadhead Quiver");
    let cold_gap = "-150% to Cold Resistance";
    spec.custom_modifier_blocks
        .push(poe2lab::buildspec::CustomModifierBlock {
            text: cold_gap.to_string(),
            ..Default::default()
        });

    equip(&mut spec, "Helmet", "Rarity: NORMAL\nRusted Greathelm");
    let armour_worn = find(&spec, None);
    equip(&mut spec, "Helmet", "Rarity: NORMAL\nShabby Hood");
    let mut staff_and_focus = plan.clone();
    let evasion_worn = find(
        &spec,
        Some(GearPlan {
            current: plan.clone(),
            goal: plan,
        }),
    );
    equip(
        &mut staff_and_focus,
        "Weapon 1",
        "Rarity: NORMAL\nAshen Staff",
    );
    equip(
        &mut staff_and_focus,
        "Weapon 2",
        "Rarity: NORMAL\nTwig Focus",
    );
    spec.custom_modifier_blocks.clear();
    let gap_belt = format!("Rarity: RARE\nGap\nRawhide Belt\nImplicits: 0\n{cold_gap}");
    equip(&mut spec, "Belt", &gap_belt);
    let best_gloves = "Rarity: RARE\nBest\nSuede Bracers\nImplicits: 0\n+3000 to maximum Life";
    equip(&mut spec, "Gloves", best_gloves);
    let focus_not_allowed_yet = find(
        &spec,
        Some(GearPlan {
            current: staff_and_focus.clone(),
            goal: staff_and_focus,
        }),
    );
    assert_eq!(slot(&focus_not_allowed_yet, "Weapon 1").item_type, "Staff");
    assert!(focus_not_allowed_yet.iter().all(|t| t.slot != "Weapon 2"));

    let belt = slot(&focus_not_allowed_yet, "Belt");
    assert!(belt.upgrade && belt.drop.fixes.contains(&"resist".to_string()));
    assert!(belt.pickups.iter().any(|p| p.magic), "{:?}", belt.pickups);
    let place = |name: &str| focus_not_allowed_yet.iter().position(|t| t.slot == name);
    assert!(place("Belt") < place("Helmet"));
    let after_belt = slot(&focus_not_allowed_yet, "Helmet");
    assert!(
        after_belt
            .affixes
            .iter()
            .all(|x| x.group != "ColdResistance" || !x.gain.fixes.contains(&"resist".to_string())),
        "the belt already closes the cold gap: {:?}",
        after_belt.affixes
    );
    let gloves = slot(&focus_not_allowed_yet, "Gloves");
    assert!(!gloves.upgrade && gloves.pickups.is_empty(), "{gloves:?}");

    let (a, b) = (slot(&armour_worn, "Helmet"), slot(&evasion_worn, "Helmet"));
    assert_ne!(a.worn, b.worn);
    let wanted =
        |t: &GearTarget| -> Vec<String> { t.affixes.iter().map(|x| x.mod_id.clone()).collect() };
    assert_eq!((&a.base, wanted(&a)), (&b.base, wanted(&b)));

    assert_eq!(slot(&armour_worn, "Weapon 1").item_type, "Wand");
    let bow = slot(&evasion_worn, "Weapon 1");
    assert_eq!(bow.item_type, "Bow");
    assert!(bow.goal.is_some_and(|g| g.raw.contains("Shortbow")));
    let quiver = slot(&evasion_worn, "Weapon 2");
    assert_eq!(quiver.item_type, "Quiver");
    assert!(quiver.worn.is_some(), "the worn focus is not an empty slot");

    let first_suffix = b.affixes.iter().find(|x| !x.is_prefix).expect("a suffix");
    assert_eq!(first_suffix.group, "ColdResistance", "{:?}", b.affixes);
    assert!(first_suffix.gain.fixes.contains(&"resist".to_string()));
    for t in &evasion_worn {
        assert!(t.base.req_level <= 20, "{} is above level 20", t.base.name);
        assert!(
            t.pickups
                .iter()
                .all(|p| p.req_level <= 23 && p.name != "Ring")
        );
        for is_prefix in [true, false] {
            let kind = t.affixes.iter().filter(|x| x.is_prefix == is_prefix);
            assert!(kind.count() <= 3, "{} cannot roll these affixes", t.slot);
        }
    }
}

#[test]
fn sensitivity_report_is_exact_under_ingenuity_kalandras_touch_and_necromantic_talisman() {
    let graph = common::shared_graph();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");

    let mut path_to_necro = Vec::new();
    {
        use std::collections::{BTreeMap, VecDeque};
        let existing: BTreeSet<u32> = shadow.tree.nodes.iter().copied().collect();
        let mut parent: BTreeMap<u32, u32> = BTreeMap::new();
        let mut q = VecDeque::new();
        for &n in &existing {
            q.push_back(n);
            parent.insert(n, n);
        }
        while let Some(cur) = q.pop_front() {
            if cur == 39935 {
                let mut p = cur;
                while !existing.contains(&p) {
                    path_to_necro.push(p);
                    p = parent[&p];
                }
                break;
            }
            for &nxt in graph.neighbors(cur) {
                if let std::collections::btree_map::Entry::Vacant(e) = parent.entry(nxt) {
                    e.insert(cur);
                    q.push_back(nxt);
                }
            }
        }
    }
    assert!(
        !path_to_necro.is_empty(),
        "expected shortest path to Necromantic Talisman (39935)"
    );

    let ingenuity_raw = "\
Rarity: UNIQUE
Ingenuity
Utility Belt
Variant: Current
Selected Variant: 3
Implicits: 2
Has 2 Charm Slot
20% of Flask Recovery applied Instantly
{variant:2,3}30% increased bonuses gained from left Equipped Ring
{variant:2,3}30% increased bonuses gained from right Equipped Ring
";
    let kalandra_raw = "\
Rarity: UNIQUE
Kalandra's Touch
Ring
Implicits: 0
Reflects opposite Ring
Mirrored
";

    let armour_probe = vec![SensitivityProbe {
        id: "armour_100".to_string(),
        label: "+100 Armour".to_string(),
        category: ProbeCategory::Defence,
        mod_line: "+100 to Armour".to_string(),
        unit_magnitude: 100.0,
    }];
    let probe_opts = SensitivityOptions {
        probes: Some(armour_probe),
        ..Default::default()
    };

    let mut sup = common::lock_supervisor();

    let mut ing_spec = shadow.clone();
    ing_spec
        .items
        .retain(|it| it.slot.as_deref() != Some("Belt"));
    ing_spec.items.push(common::make_item(
        "ingenuity-belt",
        Some("Belt"),
        ingenuity_raw,
    ));
    let ing_rep = run_sensitivity_report(&mut sup, keys, milestones, &ing_spec, &probe_opts)
        .expect("Ingenuity sensitivity");
    assert!(ing_rep.all_probes_parsed_cleanly);
    assert!(
        (ing_rep.probes[0].armour.delta - 100.0).abs() < 1e-6,
        "Ingenuity distorted +100 Armour probe: delta={}",
        ing_rep.probes[0].armour.delta
    );

    let mut kal_spec = shadow.clone();
    kal_spec
        .items
        .retain(|it| it.slot.as_deref() != Some("Ring 2"));
    kal_spec.items.push(common::make_item(
        "kalandra-ring",
        Some("Ring 2"),
        kalandra_raw,
    ));
    let kal_rep = run_sensitivity_report(&mut sup, keys, milestones, &kal_spec, &probe_opts)
        .expect("Kalandra's Touch sensitivity");
    assert!(kal_rep.all_probes_parsed_cleanly);
    assert!(
        (kal_rep.probes[0].armour.delta - 100.0).abs() < 1e-6,
        "Kalandra's Touch distorted +100 Armour probe: delta={}",
        kal_rep.probes[0].armour.delta
    );

    let mut necro_spec = shadow.clone();
    for &nid in &path_to_necro {
        if !necro_spec.tree.nodes.contains(&nid) {
            necro_spec.tree.nodes.push(nid);
        }
        if graph.node(nid).is_some_and(|n| n.is_generic_attribute)
            && !necro_spec.tree.attributes.int.contains(&nid)
        {
            necro_spec.tree.attributes.int.push(nid);
        }
    }
    let necro_rep = run_sensitivity_report(&mut sup, keys, milestones, &necro_spec, &probe_opts)
        .expect("Necromantic Talisman sensitivity");
    assert!(necro_rep.all_probes_parsed_cleanly);
    assert!(
        (necro_rep.probes[0].armour.delta - 100.0).abs() < 1e-6,
        "Necromantic Talisman distorted +100 Armour probe: delta={}",
        necro_rep.probes[0].armour.delta
    );

    let mut all_three = necro_spec;
    all_three
        .items
        .retain(|it| !matches!(it.slot.as_deref(), Some("Belt" | "Ring 2")));
    all_three.items.push(common::make_item(
        "ingenuity-belt",
        Some("Belt"),
        ingenuity_raw,
    ));
    all_three.items.push(common::make_item(
        "kalandra-ring",
        Some("Ring 2"),
        kalandra_raw,
    ));
    let combined_opts = SensitivityOptions {
        probes: Some(vec![
            SensitivityProbe {
                id: "armour_100".to_string(),
                label: "+100 Armour".to_string(),
                category: ProbeCategory::Defence,
                mod_line: "+100 to Armour".to_string(),
                unit_magnitude: 100.0,
            },
            SensitivityProbe {
                id: "bad_probe".to_string(),
                label: "Unparsed Probe".to_string(),
                category: ProbeCategory::Offence,
                mod_line: "+42 to Nonexistent Probe Stat".to_string(),
                unit_magnitude: 42.0,
            },
        ]),
        ..Default::default()
    };
    let all_rep = run_sensitivity_report(&mut sup, keys, milestones, &all_three, &combined_opts)
        .expect("Combined Ingenuity + Kalandra + Necromantic Talisman sensitivity");
    assert!(!all_rep.all_probes_parsed_cleanly);
    let armour_res = all_rep
        .probes
        .iter()
        .find(|p| p.probe_id == "armour_100")
        .expect("armour_100");
    assert!(armour_res.probe_parsed_cleanly);
    assert!(
        (armour_res.armour.delta - 100.0).abs() < 1e-6,
        "Combined unique/keystone combo distorted +100 Armour probe: delta={}",
        armour_res.armour.delta
    );
    let bad_res = all_rep
        .probes
        .iter()
        .find(|p| p.probe_id == "bad_probe")
        .expect("bad_probe");
    assert!(!bad_res.probe_parsed_cleanly);
    assert!(
        bad_res
            .probe_unparsed_lines
            .iter()
            .any(|l| l.contains("Nonexistent Probe Stat"))
    );
}

#[test]
fn support_ranker_excludes_tier0_and_legacy_in_act1_and_supports_stat_set_selection() {
    let db = common::open_db();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();

    let spec = poe2lab::buildspec::BuildSpec::from_toml_str(
        r#"
[meta]
milestone = "act1"

[character]
class = "Ranger"
level = 16
main_socket_group = 1
weapon_set = 1

[[skills]]
role = "clear_primary"
enabled = true
sets = [1]
full_dps = true
label = "Poisonburst Arrow"
main_active_skill = 1

[[skills.gems]]
id = "Metadata/Items/Gem/SkillGemPoisonBurstArrow"
level = 5
quality = 0
enabled = true

[[skills.gems]]
id = "Metadata/Items/Gems/SupportGemFireInfusion"
level = 1
quality = 0
enabled = true

[[skills.gems]]
id = "Metadata/Items/Gems/SupportGemMartialTempo"
level = 1
quality = 0
enabled = true

[[items]]
key = "bow-act1"
slot = "Weapon 1"
raw = """
Rarity: MAGIC
Recurve Bow
LevelReq: 16
Implicits: 0
45% increased Physical Damage
Adds 4 to 8 Physical Damage
"""
"#,
    )
    .expect("parse Act 1 Poisonburst Arrow test spec");

    let mut sup = common::lock_supervisor();

    let arrow_opts = SupportRankOptions {
        milestone: Some("act1".to_string()),
        group_index: 1,
        replace_gem_index: Some(2),
        stat_set: Some(1),
        top_n: 0,
        ..Default::default()
    };
    let arrow_rep = rank_supports(&mut sup, &db, keys, milestones, &spec, &arrow_opts)
        .expect("rank Act 1 Arrow supports");
    assert_eq!(arrow_rep.active_stat_set_index, 1);
    assert_eq!(arrow_rep.active_stat_set_label.as_deref(), Some("Arrow"));
    let labels: Vec<&str> = arrow_rep
        .available_stat_sets
        .iter()
        .map(|s| s.label.as_str())
        .collect();
    assert_eq!(labels, vec!["Arrow", "Poison Burst"]);

    for forbidden in [
        "Bleed I",
        "Bleed II",
        "Bleed III",
        "Poison I",
        "Poison II",
        "Poison III",
        "Ballistics",
        "Fire Penetration II",
        "Overextend",
    ] {
        assert!(
            !arrow_rep.rankings.iter().any(|r| r.name == forbidden),
            "Act 1 support rankings must exclude Tier-0/legacy support '{forbidden}'"
        );
    }
    let arrow_brutality = arrow_rep
        .rankings
        .iter()
        .find(|r| r.name == "Brutality I")
        .expect("Brutality I evaluated in Act 1");
    assert!(
        arrow_brutality.combined_dps.delta > 0.0,
        "Brutality I must beat Fire Attunement on Act 1 Arrow hit, got delta={}",
        arrow_brutality.combined_dps.delta
    );

    let burst_opts = SupportRankOptions {
        milestone: Some("act1".to_string()),
        group_index: 1,
        replace_gem_index: Some(2),
        stat_set: Some(2),
        top_n: 0,
        ..Default::default()
    };
    let burst_rep = rank_supports(&mut sup, &db, keys, milestones, &spec, &burst_opts)
        .expect("rank Act 1 Poison Burst supports");
    assert_eq!(burst_rep.active_stat_set_index, 2);
    assert_eq!(
        burst_rep.active_stat_set_label.as_deref(),
        Some("Poison Burst")
    );
    let burst_escalating = burst_rep
        .rankings
        .iter()
        .find(|r| r.name == "Escalating Poison")
        .expect("Escalating Poison evaluated on Poison Burst");
    let burst_brutality = burst_rep
        .rankings
        .iter()
        .find(|r| r.name == "Brutality I")
        .expect("Brutality I evaluated on Poison Burst");
    assert!(
        burst_escalating.combined_dps.delta > 0.0,
        "Escalating Poison must boost Poison Burst DPS, got delta={}",
        burst_escalating.combined_dps.delta
    );
    assert!(
        burst_brutality.combined_dps.delta > 0.0,
        "Brutality I must beat Fire Attunement on Poison Burst DPS, got delta={}",
        burst_brutality.combined_dps.delta
    );

    let bad_opts = SupportRankOptions {
        milestone: Some("act1".to_string()),
        group_index: 1,
        stat_set: Some(9),
        ..Default::default()
    };
    let err = rank_supports(&mut sup, &db, keys, milestones, &spec, &bad_opts)
        .expect_err("out-of-range stat_set must fail");
    assert!(err.to_string().contains("out of range"));
}
