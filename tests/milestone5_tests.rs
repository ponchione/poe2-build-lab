mod common;

use std::collections::BTreeSet;
use std::process::Command;
use std::time::Duration;

use poe2lab::buildspec::{BuildSpec, buildspec_to_xml};
use poe2lab::eval::InputFormat;
use poe2lab::guardrails::primary_skill_group_for_ws;
use poe2lab::optimizer::{
    AnointOptions, AscendancyMode, OptimizeOptions, SolveTreeOptions, boss_scoring_spec,
    optimize_spec_with_supervisor, run_optimize, run_solve_tree, solve_tree_with_supervisor,
    write_buildspec_file,
};
use poe2lab::tree::{
    EngineTreeGrants, PassiveGraph, ViolationCode, WeaponSetSplitOptions, validate_tree,
};
use serde_json::Value as JsonValue;
use tempfile::tempdir;

fn clean_act6_warrior_required_only_spec() -> BuildSpec {
    let mut spec = common::clean_act6_warrior_baseline();
    spec.meta.slug = "m5-act6-warrior".to_string();
    spec.tree.nodes.clear();
    spec.tree.attributes.str.clear();
    spec.tree.attributes.dex.clear();
    spec.tree.attributes.int.clear();
    spec.objective.clear_dps_floor = 400.0;
    spec
}

#[test]
fn test_optimize_end_to_end_seeded_reproducible_full_audit_and_beats_backbone() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let db = common::open_db();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let starter_profiles = common::shared_starter_profiles();

    let base_spec = clean_act6_warrior_required_only_spec();
    let mut sup = common::shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let opts = OptimizeOptions {
        seed: 20261212,
        max_bundle_cost: 6,
        max_candidates_per_step: Some(36),
        max_main_points: Some(46),
        anoint_options: AnointOptions {
            top_n: 5,
            verify_top_with_tier_c: true,
            ..Default::default()
        },
        ..Default::default()
    };

    let run1 = optimize_spec_with_supervisor(
        &paths,
        &mut sup,
        graph,
        &db,
        keys,
        milestones,
        guardrails,
        starter_profiles,
        "m5-act6-warrior.toml".to_string(),
        InputFormat::BuildSpecToml,
        &base_spec,
        &opts,
    )
    .expect("optimize run 1");

    let run2 = optimize_spec_with_supervisor(
        &paths,
        &mut sup,
        graph,
        &db,
        keys,
        milestones,
        guardrails,
        starter_profiles,
        "m5-act6-warrior.toml".to_string(),
        InputFormat::BuildSpecToml,
        &base_spec,
        &opts,
    )
    .expect("optimize run 2");

    // 1. Seeded reproducibility (§7 Milestone 5): identical tree, objective, and anoint rankings.
    assert_eq!(run1.spec.tree, run2.spec.tree);
    assert_eq!(run1.objective, run2.objective);
    assert_eq!(
        run1.anoint.as_ref().map(|a| &a.recommendations),
        run2.anoint.as_ref().map(|a| &a.recommendations)
    );

    // 2. Tree is strictly legal and contains every required node from spec.tree.required.
    assert!(
        run1.tree_legality.legal,
        "optimized tree must be legal: {:?}",
        run1.tree_legality.violations
    );
    for req in [7721u32, 32416] {
        assert!(
            run1.spec.tree.nodes.contains(&req),
            "optimized tree must include required node {req}"
        );
    }

    // 3. Passes FULL Tier C audit in BOTH starter gear (Pass 3) and target gear (Passes 1,2,4,5,6)!
    assert!(
        !run1.engine_unverified,
        "clean Warrior spec must not be engine_unverified"
    );
    assert!(
        run1.passed && run1.audit_passed && run1.clear_dps_floor_met,
        "optimized build must pass full audit in starter + target gear and meet clear DPS floor; findings={:?}",
        run1.final_audit
            .as_ref()
            .map(|a| a.error_codes())
            .unwrap_or_default()
    );
    let obj = run1
        .objective
        .as_ref()
        .expect("objective comparison present");
    assert!(
        obj.passed_starter_audit,
        "Pass 3 starter gear audit must pass"
    );
    assert!(obj.passed_target_audit, "target gear audit must pass");
    assert!(obj.passed_full_audit, "full audit must pass");
    assert!(
        obj.beats_backbone,
        "optimized tree must beat raw Steiner backbone"
    );

    // 4. Anoint proposal produced valid 3-emotion recipes & passed Tier C Amulet verification.
    let anoint = run1.anoint.as_ref().expect("Stage 6 anoint report present");
    assert_eq!(anoint.recommendations.len(), 5);
    assert!(anoint.recommendations[0].full_dps.delta > 0.0);
    assert_eq!(anoint.recommendations[0].recipe.len(), 3);
    let tc_anoint = anoint
        .top_tier_c_verification
        .as_ref()
        .expect("anoint Tier C verification present");
    assert!(
        tc_anoint.verified,
        "top anoint failed Tier C verification: {:?}",
        tc_anoint.note
    );

    // 5. Beats backbone-only tree at EQUAL points (§7 Milestone 5)!
    let act6_ctx = milestones
        .get("act6")
        .expect("act6 milestone")
        .to_milestone_context();
    let backbone = run1.backbone.as_ref().expect("Steiner backbone present");
    let backbone_spec = backbone.apply_to_spec(&base_spec, graph);
    let eq_points = run1.tree_legality.budget.main_set0_used;
    let equal_pt_spec = common::expand_backbone_bfs_to_points(graph, &backbone_spec, eq_points);
    let equal_pt_grants =
        EngineTreeGrants::infer_from_tree_with_strict(graph, &equal_pt_spec, true);
    let equal_pt_leg = validate_tree(graph, &equal_pt_spec, &act6_ctx, &equal_pt_grants);
    assert!(equal_pt_leg.legal);
    assert_eq!(equal_pt_leg.budget.main_set0_used, eq_points);

    let eq_boss = boss_scoring_spec(&equal_pt_spec);
    let eq_xml = buildspec_to_xml(&eq_boss, &act6_ctx).expect("render equal-point XML");
    sup.load_xml(&eq_xml).expect("load equal-point baseline");
    let primary_ws = eq_boss.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(&eq_boss, primary_ws);
    let eq_eval = sup
        .eval(Some(primary_ws), Some(primary_group))
        .expect("eval equal-point");
    let eq_boss_dps = keys.require_f64(&eq_eval, "FullDPS").expect("FullDPS");

    assert!(
        obj.final_metrics.boss_full_dps > eq_boss_dps * 1.10,
        "optimized build ({:.1} Boss FullDPS at {} pts) must handily beat equal-point BFS backbone ({:.1} Boss FullDPS at {} pts)",
        obj.final_metrics.boss_full_dps,
        eq_points,
        eq_boss_dps,
        eq_points
    );

    let tmp = tempdir().expect("tempdir");
    let out_toml = tmp.path().join("optimized.toml");
    let out_json = tmp.path().join("optimized.json");
    write_buildspec_file(&run1.spec, &out_toml).expect("write TOML");
    write_buildspec_file(&run1.spec, &out_json).expect("write JSON");
    let reloaded_toml = BuildSpec::from_file(&out_toml).expect("reload written TOML");
    let reloaded_json = BuildSpec::from_file(&out_json).expect("reload written JSON");
    assert_eq!(reloaded_toml.tree, run1.spec.tree);
    assert_eq!(reloaded_json.tree, run1.spec.tree);
}

#[test]
fn test_optimize_refuses_engine_unverified_by_default() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let db = common::open_db();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let starter_profiles = common::shared_starter_profiles();

    let shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    let mut sup = common::shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let report = optimize_spec_with_supervisor(
        &paths,
        &mut sup,
        graph,
        &db,
        keys,
        milestones,
        guardrails,
        starter_profiles,
        "shadow_infiltrator_endgame.toml".to_string(),
        InputFormat::BuildSpecToml,
        &shadow,
        &OptimizeOptions::default(),
    )
    .expect("optimize returns structured unverified refusal");

    assert!(report.engine_unverified);
    assert!(!report.passed);
    assert!(report.aborted_reason.is_some());
    assert!(
        report.greedy_fill.is_none(),
        "engine_unverified build must never enter objective-ranked greedy fill (§6.6)"
    );
    assert!(report.tree_legality.legal);
}

#[test]
fn test_ascendancy_enumeration_selects_legal_verified_allocation() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let db = common::open_db();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let starter_profiles = common::shared_starter_profiles();

    let mut warrior = clean_act6_warrior_required_only_spec();
    warrior.character.ascendancy = "Warrior1".to_string();

    let mut sup = common::shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let opts = SolveTreeOptions {
        seed: 11,
        ascendancy_mode: AscendancyMode::Enumerate,
        max_bundle_cost: 5,
        max_candidates_per_step: Some(24),
        max_main_points: Some(36),
        ..Default::default()
    };

    let rep = solve_tree_with_supervisor(
        &paths,
        &mut sup,
        graph,
        &db,
        keys,
        milestones,
        guardrails,
        starter_profiles,
        "warrior_titan_act6.toml".to_string(),
        InputFormat::BuildSpecToml,
        &warrior,
        &opts,
    )
    .expect("solve_tree with ascendancy enumeration");

    assert!(rep.solved);
    assert!(
        rep.tree_legality.legal,
        "tree with enumerated Titan ascendancy must be legal: {:?}",
        rep.tree_legality.violations
    );
    let asc = rep.ascendancy.as_ref().expect("ascendancy stage report");
    assert_eq!(asc.mode, AscendancyMode::Enumerate);
    assert_eq!(asc.ascendancy_id, "Warrior1");
    assert!(asc.candidates_enumerated > 0);
    assert!(asc.candidates_evaluated > 0);
    assert!(
        asc.points_used > 0 && asc.points_used <= 4,
        "expected 1..=4 Titan ascendancy points selected at act6, got {}",
        asc.points_used
    );
    assert_eq!(
        rep.tree_legality.budget.ascendancy_points_used,
        asc.points_used
    );
}

#[test]
fn test_cli_solve_tree_optimize_supports_and_sensitivity_json_contracts() {
    let tmp = tempdir().expect("tempdir");
    let spec_path = tmp.path().join("warrior_req_only.toml");
    let solved_out = tmp.path().join("warrior_solved.toml");
    let warrior = clean_act6_warrior_required_only_spec();
    write_buildspec_file(&warrior, &spec_path).expect("write temp warrior spec");

    let root = common::workspace_paths().root;

    let solve_out = Command::new(common::poe2lab_bin())
        .current_dir(&root)
        .args([
            "--json",
            "solve-tree",
            spec_path.to_str().unwrap(),
            "--seed",
            "7",
            "--backbone-only",
            "--out",
            solved_out.to_str().unwrap(),
        ])
        .output()
        .expect("run poe2lab solve-tree");
    assert!(
        solve_out.status.success(),
        "solve-tree failed: stderr={}",
        String::from_utf8_lossy(&solve_out.stderr)
    );
    let solve_json: JsonValue =
        serde_json::from_slice(&solve_out.stdout).expect("parse solve-tree JSON");
    assert_eq!(solve_json["solved"], true);
    assert_eq!(solve_json["seed"], 7);
    assert_eq!(solve_json["tree_legality"]["legal"], true);
    assert!(solve_json["upstream"]["pob2_rev"].as_str().is_some());
    assert!(solved_out.is_file(), "solve-tree --out must write file");
    let written_spec = BuildSpec::from_file(&solved_out).expect("reload solved spec");
    assert!(written_spec.tree.nodes.contains(&7721));
    assert!(written_spec.tree.nodes.contains(&32416));

    let shadow_path = common::fixture_path("regress/shadow_infiltrator_endgame.toml");
    let sup_out = Command::new(common::poe2lab_bin())
        .current_dir(&root)
        .args([
            "--json",
            "supports",
            shadow_path.to_str().unwrap(),
            "--group",
            "1",
            "--support",
            "Metadata/Items/Gems/SupportGemElementalFocus",
            "--support",
            "Metadata/Items/Gem/SupportGemConsideredCasting",
        ])
        .output()
        .expect("run poe2lab supports");
    assert!(
        sup_out.status.success(),
        "supports failed: stderr={}",
        String::from_utf8_lossy(&sup_out.stderr)
    );
    let sup_json: JsonValue = serde_json::from_slice(&sup_out.stdout).expect("parse supports JSON");
    assert_eq!(sup_json["group_index"], 1);
    assert_eq!(sup_json["rankings"].as_array().map(Vec::len), Some(2));
    assert!(
        sup_json["rankings"][0]["combined_dps"]["delta"]
            .as_f64()
            .unwrap_or(0.0)
            > 0.0
    );
    assert!(sup_json["upstream"]["pob2_rev"].as_str().is_some());
}

#[test]
fn test_solve_tree_backbone_only_and_dual_ws_optimize_pipeline() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let db = common::open_db();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let starter_profiles = common::shared_starter_profiles();

    let mut sup = common::shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let warrior = clean_act6_warrior_required_only_spec();
    let bb_rep = solve_tree_with_supervisor(
        &paths,
        &mut sup,
        graph,
        &db,
        keys,
        milestones,
        guardrails,
        starter_profiles,
        "warrior_req_only.toml".to_string(),
        InputFormat::BuildSpecToml,
        &warrior,
        &SolveTreeOptions {
            backbone_only: true,
            ..Default::default()
        },
    )
    .expect("backbone_only solve_tree");
    assert!(bb_rep.solved);
    assert!(bb_rep.tree_legality.legal);
    assert!(bb_rep.greedy_fill.is_none());
    assert!(bb_rep.attributes.is_none());
    assert!(bb_rep.spec.tree.nodes.contains(&7721));
    assert!(bb_rep.spec.tree.nodes.contains(&32416));

    let mut shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    if let Some(wand2) = shadow.items.iter_mut().find(|it| it.key == "wand-ws2") {
        wand2.raw.push_str("+24 to Intelligence\n");
    }
    let dual_rep = optimize_spec_with_supervisor(
        &paths,
        &mut sup,
        graph,
        &db,
        keys,
        milestones,
        guardrails,
        starter_profiles,
        "shadow_infiltrator_endgame.toml".to_string(),
        InputFormat::BuildSpecToml,
        &shadow,
        &OptimizeOptions {
            seed: 99,
            max_bundle_cost: 5,
            max_candidates_per_step: Some(20),
            max_main_points: Some(22),
            allow_unverified: true,
            weapon_set_split_options: WeaponSetSplitOptions {
                max_rounds: 1,
                max_branch_size: 4,
                max_expansion_candidates_per_set: 16,
                max_paired_branches: 4,
                ..Default::default()
            },
            anoint_options: AnointOptions {
                top_n: 3,
                candidate_node_ids: Some(vec![12611, 13724, 34300, 3663]),
                verify_top_with_tier_c: true,
                ..Default::default()
            },
            apply_top_anoint: true,
            ..Default::default()
        },
    )
    .expect("dual-WS optimize with allow_unverified");

    assert!(dual_rep.aborted_reason.is_none());
    assert!(
        dual_rep.tree_legality.legal,
        "dual-WS optimized tree must remain 100% legal: {:?}",
        dual_rep.tree_legality.violations
    );
    let ws_rep = dual_rep
        .weapon_set_split
        .as_ref()
        .expect("Stage 5 WS split ran");
    assert_eq!(ws_rep.active_weapon_sets, vec![1, 2]);
    assert!(ws_rep.tier_c_verified);
    let anoint_rep = dual_rep.anoint.as_ref().expect("Stage 6 anoint ran");
    assert!(!anoint_rep.recommendations.is_empty());
    let tier_c = anoint_rep
        .top_tier_c_verification
        .as_ref()
        .expect("Stage 6 top_tier_c_verification must run when verify_top_with_tier_c=true");
    assert!(
        tier_c.verified,
        "Stage 6 #1 anoint must pass Tier C verification when apply_top_anoint=true: {tier_c:?}"
    );
    let top_name = &anoint_rep.recommendations[0].name;
    let amulet = dual_rep
        .spec
        .items
        .iter()
        .find(|it| it.slot.as_deref() == Some("Amulet"))
        .expect("shadow amulet");
    assert!(
        amulet.raw.contains(&format!("Allocates {top_name}")),
        "apply_top_anoint should write 'Allocates {top_name}' onto the Amulet"
    );
}

fn assert_connected_allocation_order(graph: &PassiveGraph, spec: &BuildSpec, strict_ws_pool: bool) {
    let grants = EngineTreeGrants::infer_from_tree_with_strict(graph, spec, strict_ws_pool);
    let mut main_roots: BTreeSet<u32> = BTreeSet::new();
    let cls = graph.class(&spec.character.class).expect("valid class");
    main_roots.insert(cls.start_node_id);
    for &alt in &grants.alternate_class_start_nodes {
        if graph
            .node(alt)
            .is_some_and(poe2lab::tree::PassiveNode::is_class_start)
        {
            main_roots.insert(alt);
        }
    }

    let ws_non_zero: BTreeSet<u32> = spec
        .tree
        .weapon_set_1
        .iter()
        .chain(spec.tree.weapon_set_2.iter())
        .chain(spec.tree.weapon_set_3.iter())
        .copied()
        .collect();
    let expected_set0_main: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&id| {
            !ws_non_zero.contains(&id)
                && graph.node(id).is_some_and(|n| {
                    n.ascendancy_id.is_none() && !n.is_start_node() && !n.is_blighted
                })
        })
        .collect();

    assert_eq!(
        spec.tree.allocation_order.len(),
        expected_set0_main.len(),
        "M15: allocation_order length ({}) must match Set-0 main node count ({})",
        spec.tree.allocation_order.len(),
        expected_set0_main.len()
    );
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut frontier: BTreeSet<u32> = main_roots;
    for (idx, &nid) in spec.tree.allocation_order.iter().enumerate() {
        assert!(
            expected_set0_main.contains(&nid),
            "M15: allocation_order[{idx}]={nid} is not a Set-0 main node"
        );
        assert!(
            seen.insert(nid),
            "M15: duplicate node {nid} in allocation_order"
        );
        assert!(
            graph
                .neighbors(nid)
                .iter()
                .any(|nbr| frontier.contains(nbr)),
            "M15: prefix ending at allocation_order[{idx}]={nid} is disconnected from frontier"
        );
        frontier.insert(nid);
    }
}

#[test]
fn test_f10_c13_duelist1_ascendancy_enumeration_and_rule5b() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let db = common::open_db();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let starter_profiles = common::shared_starter_profiles();

    let mut duelist = common::load_fixture_spec("regress/duelist_maa_triset.toml");
    duelist.meta.milestone = "endgame".to_string();
    let asc_duelist = graph.ascendancy("Duelist1").unwrap();
    duelist.tree.nodes.retain(|&nid| {
        graph
            .node(nid)
            .is_none_or(|n| !graph.node_belongs_to_ascendancy(n, asc_duelist))
    });
    duelist.tree.required = vec![11753];
    duelist.tree.weapon_set_1.clear();
    duelist.tree.weapon_set_2.clear();
    duelist.tree.weapon_set_3.clear();
    duelist
        .tree
        .attributes
        .int
        .retain(|id| duelist.tree.nodes.contains(id));
    duelist
        .tree
        .attributes
        .str
        .retain(|id| duelist.tree.nodes.contains(id));
    duelist
        .tree
        .attributes
        .dex
        .retain(|id| duelist.tree.nodes.contains(id));

    let mut sup = common::shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let rep_full = solve_tree_with_supervisor(
        &paths,
        &mut sup,
        graph,
        &db,
        keys,
        milestones,
        guardrails,
        starter_profiles,
        "duelist_maa_triset.toml".to_string(),
        InputFormat::BuildSpecToml,
        &duelist,
        &SolveTreeOptions {
            ascendancy_mode: AscendancyMode::Enumerate,
            include_unverified_ascendancy: true,
            backbone_only: true,
            allow_unverified: true,
            ..Default::default()
        },
    )
    .expect("C13: Duelist1 --enumerate-ascendancy must not crash or fail to enumerate");

    assert!(rep_full.solved);
    assert!(
        rep_full.tree_legality.legal,
        "C13: Duelist1 enumerated tree must satisfy all legality rules (incl Rule 5b WeaponMasteryLimit): {:?}",
        rep_full.tree_legality.violations
    );
    assert!(
        !rep_full
            .tree_legality
            .has_code(ViolationCode::WeaponMasteryLimitExceeded)
    );
    let asc_rep = rep_full
        .ascendancy
        .as_ref()
        .expect("Stage 1 ascendancy report");
    assert_eq!(asc_rep.ascendancy_id, "Duelist1");
    assert!(
        asc_rep.candidates_enumerated > 0 && asc_rep.candidates_enumerated <= 64,
        "expected 1..=64 Duelist1 candidates, got {}",
        asc_rep.candidates_enumerated
    );
    assert!(asc_rep.candidates_evaluated > 0);
    assert!(asc_rep.points_used > 0 && asc_rep.points_used <= 8);
    let mastery_count = asc_rep
        .selected_nodes
        .iter()
        .filter(|&&id| {
            graph
                .node(id)
                .is_some_and(|n| n.name.starts_with("Weapon Mastery:"))
        })
        .count();
    let max_masteries = if rep_full.tree_legality.budget.additional_weapon_set {
        3
    } else {
        2
    };
    assert!(
        mastery_count <= max_masteries,
        "Rule 5b: selected {mastery_count} Weapon Mastery nodes, max {max_masteries}"
    );

    let mut duelist_req50042 = duelist;
    duelist_req50042.tree.required = vec![11753, 50042];
    let rep_verified = solve_tree_with_supervisor(
        &paths,
        &mut sup,
        graph,
        &db,
        keys,
        milestones,
        guardrails,
        starter_profiles,
        "duelist_maa_triset.toml".to_string(),
        InputFormat::BuildSpecToml,
        &duelist_req50042,
        &SolveTreeOptions {
            ascendancy_mode: AscendancyMode::Enumerate,
            include_unverified_ascendancy: false,
            backbone_only: true,
            allow_unverified: true,
            ..Default::default()
        },
    )
    .expect("C13: Duelist1 verified-only enumeration must also complete cleanly");
    assert!(rep_verified.solved);
    assert!(rep_verified.tree_legality.legal);
}

#[test]
fn test_f10_h14_lv92_full_115pt_1ws_2ws_and_witchhunter_weapon_master_and_m15_alloc_order() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let db = common::open_db();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let starter_profiles = common::shared_starter_profiles();

    let mut sup = common::shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempdir().expect("tempdir");

    let mut lv92_1ws = clean_act6_warrior_required_only_spec();
    lv92_1ws.meta.milestone = "endgame".to_string();
    lv92_1ws.character.level = 92;
    let out_1ws = tmp.path().join("lv92_1ws_solved.toml");
    let rep_1ws = solve_tree_with_supervisor(
        &paths,
        &mut sup,
        graph,
        &db,
        keys,
        milestones,
        guardrails,
        starter_profiles,
        "lv92_1ws.toml".to_string(),
        InputFormat::BuildSpecToml,
        &lv92_1ws,
        &SolveTreeOptions {
            seed: 1,
            max_bundle_cost: 6,
            max_candidates_per_step: Some(8),
            out_spec_path: Some(out_1ws.clone()),
            ..Default::default()
        },
    )
    .expect("H14 Lv92 1-WS solve_tree");

    assert!(rep_1ws.solved);
    assert!(rep_1ws.tree_legality.legal);
    assert!(!rep_1ws.tree_legality.budget.strict_ws_pool);
    assert_eq!(
        rep_1ws.tree_legality.budget.total_points_used, 115,
        "H14: Lv92 1-WS must spend full 115 passive points (not capped at 91!)"
    );
    assert_eq!(rep_1ws.tree_legality.budget.main_set0_used, 115);
    assert_connected_allocation_order(graph, &rep_1ws.spec, false);
    let reloaded_1ws = BuildSpec::from_file(&out_1ws).expect("reload M15 output spec");
    assert_eq!(
        reloaded_1ws.tree.allocation_order, rep_1ws.spec.tree.allocation_order,
        "M15: allocation_order must be persisted verbatim to --out file"
    );

    let mut lv92_2ws = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    if let Some(wand2) = lv92_2ws.items.iter_mut().find(|it| it.key == "wand-ws2") {
        wand2.raw.push_str("+24 to Intelligence\n");
    }
    lv92_2ws.tree.nodes.clear();
    lv92_2ws.tree.weapon_set_1.clear();
    lv92_2ws.tree.weapon_set_2.clear();
    lv92_2ws.tree.required = vec![34300, 42151];

    let rep_2ws = solve_tree_with_supervisor(
        &paths,
        &mut sup,
        graph,
        &db,
        keys,
        milestones,
        guardrails,
        starter_profiles,
        "lv92_2ws.toml".to_string(),
        InputFormat::BuildSpecToml,
        &lv92_2ws,
        &SolveTreeOptions {
            seed: 2,
            max_bundle_cost: 6,
            max_candidates_per_step: Some(8),
            run_weapon_set_split: true,
            allow_unverified: true,
            weapon_set_split_options: WeaponSetSplitOptions {
                max_rounds: 2,
                max_branch_size: 4,
                max_expansion_candidates_per_set: 12,
                max_paired_branches: 4,
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .expect("H14 Lv92 2-WS solve_tree");

    assert!(rep_2ws.solved);
    assert!(rep_2ws.tree_legality.legal);
    assert_eq!(
        rep_2ws.tree_legality.budget.total_points_used,
        115,
        "H14: Lv92 2-WS must spend full 115 passive points (`main_set0={} + max_ws={}`)",
        rep_2ws.tree_legality.budget.main_set0_used,
        rep_2ws.tree_legality.budget.max_weapon_set_used
    );
    assert_connected_allocation_order(graph, &rep_2ws.spec, false);

    let mut wh = lv92_1ws;
    wh.character.class = "Mercenary".to_string();
    wh.character.ascendancy = "Mercenary2".to_string();
    wh.meta.core_mechanics = vec!["passive:8272".to_string()];
    wh.tree.required = vec![8272];
    wh.items.push(common::make_item(
        "mace-ws2",
        Some("Weapon 1 Swap"),
        "Rarity: RARE\nDoom Breaker\nTorment Club\nQuality: 10\nImplicits: 0\n95% increased Physical Damage\nAdds 16 to 28 Physical Damage\n14% increased Attack Speed\n",
    ));
    if let Some(amulet) = wh.items.iter_mut().find(|it| it.key == "amulet") {
        amulet
            .raw
            .push_str("\n+35 to all Attributes\n+25% to all Elemental Resistances\n");
    }

    let rep_wh = solve_tree_with_supervisor(
        &paths,
        &mut sup,
        graph,
        &db,
        keys,
        milestones,
        guardrails,
        starter_profiles,
        "witchhunter_wm.toml".to_string(),
        InputFormat::BuildSpecToml,
        &wh,
        &SolveTreeOptions {
            seed: 3,
            max_bundle_cost: 6,
            max_candidates_per_step: Some(8),
            run_weapon_set_split: true,
            ..Default::default()
        },
    )
    .expect("H14 Witchhunter Weapon Master solve");

    assert!(rep_wh.solved);
    assert!(
        rep_wh.tree_legality.legal,
        "Witchhunter solve must stay strictly legal: {:?}",
        rep_wh.tree_legality.violations
    );
    assert_eq!(rep_wh.tree_legality.budget.converted_ws_points, 100);
    assert_eq!(rep_wh.tree_legality.budget.weapon_set_cap, 124);
    assert_eq!(
        rep_wh.tree_legality.budget.total_points_used, 115,
        "Witchhunter Weapon Master must spend full 115 passive points under default strict_ws_pool=false"
    );
}

#[test]
fn test_f10_h20_pre_stage1_engine_unverified_refusal() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let db = common::open_db();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let starter_profiles = common::shared_starter_profiles();

    let mut shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    shadow.tree.nodes.clear();
    shadow.tree.weapon_set_1.clear();
    shadow.tree.weapon_set_2.clear();
    shadow.tree.required = vec![34300, 42151];

    let mut sup = common::shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let solve_rep = solve_tree_with_supervisor(
        &paths,
        &mut sup,
        graph,
        &db,
        keys,
        milestones,
        guardrails,
        starter_profiles,
        "shadow_unverified.toml".to_string(),
        InputFormat::BuildSpecToml,
        &shadow,
        &SolveTreeOptions {
            ascendancy_mode: AscendancyMode::Enumerate,
            allow_unverified: false,
            ..Default::default()
        },
    )
    .expect("solve_tree preflight refusal");
    assert!(!solve_rep.solved);
    assert!(solve_rep.engine_unverified);
    assert!(solve_rep.aborted_reason.is_some());
    assert!(
        solve_rep.ascendancy.is_none(),
        "H20: engine_unverified refusal must happen BEFORE Stage 1 ascendancy enumeration"
    );
    assert!(solve_rep.backbone.is_none());
    assert!(solve_rep.greedy_fill.is_none());
    assert!(solve_rep.tree_legality.legal);
}

#[test]
fn test_f10_m17_exploration_noise_validation_cli_and_lib() {
    let tmp = tempdir().expect("tempdir");
    let spec_path = tmp.path().join("warrior_req_only.toml");
    let warrior = clean_act6_warrior_required_only_spec();
    write_buildspec_file(&warrior, &spec_path).expect("write temp warrior spec");

    let paths = common::workspace_paths();
    let root = &paths.root;

    for (subcmd, bad) in [("solve-tree", "-0.05"), ("optimize", "0.26")] {
        let out = Command::new(common::poe2lab_bin())
            .current_dir(root)
            .args([
                subcmd,
                spec_path.to_str().unwrap(),
                "--exploration-noise",
                bad,
            ])
            .output()
            .expect("spawn poe2lab CLI");
        assert!(
            !out.status.success(),
            "M17: `{subcmd} --exploration-noise {bad}` must fail validation cleanly"
        );
    }

    for bad in [-0.01_f64, 0.2501_f64, f64::NAN, f64::INFINITY] {
        let solve_err = run_solve_tree(
            &paths,
            spec_path.to_str().unwrap(),
            &SolveTreeOptions {
                exploration_noise: bad,
                ..Default::default()
            },
            Duration::from_secs(5),
            Duration::from_secs(5),
        );
        assert!(
            solve_err.is_err(),
            "M17: run_solve_tree must reject exploration_noise={bad}"
        );

        let opt_err = run_optimize(
            &paths,
            spec_path.to_str().unwrap(),
            &OptimizeOptions {
                exploration_noise: bad,
                ..Default::default()
            },
            Duration::from_secs(5),
            Duration::from_secs(5),
        );
        assert!(
            opt_err.is_err(),
            "M17: run_optimize must reject exploration_noise={bad}"
        );
    }
}
