mod common;

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use poe2lab::buildspec::{
    AttributeOverrides, BuildSpec, ClaimSource, ConfigValue, MilestoneContext,
    QUEST_REWARD_PASSIVE_ACTS, UptimeClaim, buildspec_to_xml,
};
use poe2lab::guardrails::{
    AuditResources, OutputKeyRegistry, derive_milestone_tree_only, primary_skill_group_for_ws,
    run_pass4_survivability,
};
use poe2lab::optimizer::greedy::{ObjectiveOutputs, evaluate_outputs_objective};
use poe2lab::optimizer::{
    AscendancyMode, AttrPruneCandidate, AttrPruneConfig, AttrPruneScreen, AttrPruneVerdict,
    AttributeSolverConfig, BundleScoreEnv, CandidateTargetKind, GreedyFillConfig, ObjectiveMetrics,
    SolveTreeOptions, StageEvalEnv, boss_scoring_spec, enumerate_candidate_bundles, greedy_fill,
    measure_clear_primary_none_dps, prune_attribute_only_picks, score_candidate_bundles,
    solve_attributes, solve_attributes_joint, solve_tree_with_supervisor,
};
use poe2lab::pob::{AttributeChoice, DeltaNodeAdd, DeltaOverride, EvalOutput, OutputScalar};
use poe2lab::tree::{
    EngineTreeGrants, PassiveGraph, SteinerError, SteinerOptions, WeaponSetSplitOptions,
    WeaponSetSplitResources, enumerate_set0_leaf_branches, optimize_weapon_set_split,
    solve_kmb_steiner_subgraph, solve_steiner_backbone, validate_tree, validate_tree_inferred,
};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

fn assert_rel_close(actual: f64, expected: f64, rel_tol: f64, label: &str) {
    let denom = expected.abs().max(1e-9);
    let rel_err = (actual - expected).abs() / denom;
    assert!(
        rel_err <= rel_tol,
        "{label}: actual={actual} vs expected={expected} (rel_err={rel_err:.2e} > {rel_tol:.2e})"
    );
}

fn objective_metrics_from_eval(
    keys: &OutputKeyRegistry,
    eval: &EvalOutput,
    clear_primary_dps: f64,
    clear_dps_floor: f64,
) -> ObjectiveMetrics {
    ObjectiveMetrics {
        feasible: false,
        barrier_violation: 1.0,
        resist_deficit: 0.0,
        max_hit_deficit: 1.0,
        recovery_deficit: 0.0,
        resource_deficit: 0.0,
        clear_dps_deficit: 0.0,
        boss_full_dps: keys.optional_f64(eval, "FullDPS").unwrap().unwrap_or(0.0),
        clear_primary_dps,
        clear_dps_floor,
        total_ehp: keys.require_f64(eval, "TotalEHP").unwrap(),
        phys_max_hit: keys.require_f64(eval, "PhysicalMaximumHitTaken").unwrap(),
        min_elem_max_hit: keys.require_f64(eval, "FireMaximumHitTaken").unwrap(),
        chaos_max_hit: keys.require_f64(eval, "ChaosMaximumHitTaken").unwrap(),
        life: keys.require_f64(eval, "Life").unwrap(),
        energy_shield: keys.require_f64(eval, "EnergyShield").unwrap(),
        spirit_unreserved: keys.require_f64(eval, "SpiritUnreserved").unwrap(),
        mana_unreserved: keys.require_f64(eval, "ManaUnreserved").unwrap(),
        str_deficit: 0.0,
        dex_deficit: 0.0,
        int_deficit: 0.0,
    }
}

#[test]
fn test_kmb_steiner_shadow_and_duelist_backbones_are_minimal_and_legal() {
    let graph = common::shared_graph();

    let mut shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    shadow.tree.required = vec![32671, 12611, 13724, 42151];

    let endgame = MilestoneContext::endgame();
    let opts = SteinerOptions::default();
    let shadow_backbone =
        solve_steiner_backbone(graph, &shadow, &endgame, &opts).expect("Shadow Steiner backbone");

    let shadow_alloc: BTreeSet<u32> = shadow_backbone.all_set0_nodes().into_iter().collect();
    for req in [32671u32, 12611, 13724, 42151] {
        assert!(
            shadow_alloc.contains(&req),
            "Shadow Steiner backbone missing required node {req}"
        );
    }

    for &nid in &shadow_backbone.main_nodes {
        let node = graph.node(nid).expect("node exists");
        assert!(
            !node.is_class_start(),
            "Steiner backbone must never allocate class start node {nid}"
        );
    }

    assert!(
        shadow_backbone.main_point_cost < 38,
        "expected shared KMB Steiner trunk < 38 points, got {}",
        shadow_backbone.main_point_cost
    );

    let shadow_start = graph.class("Shadow").unwrap().start_node_id;
    let main_set: BTreeSet<u32> = shadow_backbone.main_nodes.iter().copied().collect();
    let req_main: BTreeSet<u32> = shadow_backbone
        .required_main_terminals
        .iter()
        .copied()
        .collect();
    for &nid in &main_set {
        if req_main.contains(&nid) {
            continue;
        }
        let mut without = main_set.clone();
        without.remove(&nid);
        let mut vis = BTreeSet::new();
        let mut q = VecDeque::new();
        vis.insert(shadow_start);
        q.push_back(shadow_start);
        while let Some(u) = q.pop_front() {
            for &v in graph.neighbors(u) {
                if without.contains(&v) && vis.insert(v) {
                    q.push_back(v);
                }
            }
        }
        assert!(
            !req_main.iter().all(|t| vis.contains(t)),
            "non-terminal node {nid} in Steiner backbone was redundant and should have been pruned!"
        );
    }

    let shadow_spec = shadow_backbone.apply_to_spec(&shadow, graph);
    for &(_, quest_nid) in QUEST_REWARD_PASSIVE_ACTS {
        assert_eq!(
            shadow.tree.nodes.contains(&quest_nid),
            shadow_spec.tree.nodes.contains(&quest_nid),
            "Steiner backbone must keep quest reward passive {quest_nid} exactly as the spec had it"
        );
    }
    let shadow_grants = EngineTreeGrants::infer_from_tree_with_strict(graph, &shadow_spec, true);
    let shadow_val = validate_tree(graph, &shadow_spec, &endgame, &shadow_grants);
    assert!(
        shadow_val.legal,
        "Shadow Steiner backbone must pass validate_tree: {:?}",
        shadow_val.violations
    );

    let duelist = common::load_fixture_spec("regress/duelist_maa_triset.toml");
    let early_maps = MilestoneContext::for_milestone("early-maps").unwrap();
    let duelist_backbone =
        solve_steiner_backbone(graph, &duelist, &early_maps, &opts).expect("Duelist Steiner");
    let duelist_spec = duelist_backbone.apply_to_spec(&duelist, graph);
    let duelist_grants = EngineTreeGrants::infer_from_tree_with_strict(graph, &duelist_spec, true);
    let duelist_val = validate_tree(graph, &duelist_spec, &early_maps, &duelist_grants);
    assert!(
        duelist_val.legal,
        "Duelist Steiner backbone must pass validate_tree: {:?}",
        duelist_val.violations
    );
    assert!(
        duelist_grants.additional_weapon_set,
        "Duelist backbone should preserve Manifold Master (50042) AdditionalWeaponSet grant"
    );

    let mut sup = common::lock_supervisor();
    let shadow_xml = buildspec_to_xml(&shadow_spec, &endgame).expect("render shadow XML");
    let shadow_load = sup
        .load_xml(&shadow_xml)
        .expect("Shadow Steiner backbone must load with 0 APPLIED_STATE_MISMATCH");
    assert!(shadow_load.applied_state.dropped_passives.is_empty());

    let duelist_xml = buildspec_to_xml(&duelist_spec, &early_maps).expect("render duelist XML");
    let duelist_load = sup
        .load_xml(&duelist_xml)
        .expect("Duelist Steiner backbone must load with 0 APPLIED_STATE_MISMATCH");
    assert!(duelist_load.applied_state.dropped_passives.is_empty());
}

#[test]
fn test_kmb_steiner_unlock_constraints_blocked_mask_and_seeded_fuzz() {
    let graph = common::shared_graph();
    let endgame = MilestoneContext::endgame();

    let mut shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    shadow.tree.required = vec![49819];
    let uc_backbone = solve_steiner_backbone(graph, &shadow, &endgame, &SteinerOptions::default())
        .expect("Brotherhood unlockConstraint chain should solve cleanly");

    for expected_req in [20677u32, 10451, 49819] {
        assert!(
            uc_backbone.required_main_terminals.contains(&expected_req),
            "transitive unlockConstraint expansion must include {expected_req}"
        );
        assert!(
            uc_backbone.main_nodes.contains(&expected_req),
            "Steiner backbone must allocate {expected_req}"
        );
    }

    let uc_spec = uc_backbone.apply_to_spec(&shadow, graph);
    let uc_grants = EngineTreeGrants::infer_from_tree_with_strict(graph, &uc_spec, true);
    let uc_val = validate_tree(graph, &uc_spec, &endgame, &uc_grants);
    assert!(
        uc_val.legal,
        "Brotherhood unlockConstraint backbone must pass validate_tree: {:?}",
        uc_val.violations
    );

    {
        let mut sup = common::lock_supervisor();
        let uc_xml = buildspec_to_xml(&uc_spec, &endgame).expect("render uc XML");
        let uc_load = sup
            .load_xml(&uc_xml)
            .expect("Brotherhood unlockConstraint backbone must load in PoB2 with 0 drops");
        assert!(uc_load.applied_state.dropped_passives.is_empty());
    }

    let mut bad_oracle = shadow.clone();
    bad_oracle.tree.required = vec![17894];
    let err = solve_steiner_backbone(graph, &bad_oracle, &endgame, &SteinerOptions::default())
        .expect_err("Oracle-gated notable must be rejected on Shadow");
    assert!(
        matches!(
            err,
            SteinerError::UnmetUnlockAscendancy { node_id: 17894, .. }
        ),
        "expected UnmetUnlockAscendancy, got {err:?}"
    );

    let mut route_spec = shadow.clone();
    route_spec.tree.required = vec![32671];
    let unblocked =
        solve_steiner_backbone(graph, &route_spec, &endgame, &SteinerOptions::default())
            .expect("unblocked route to 32671");
    let blocked_candidate = unblocked
        .main_nodes
        .iter()
        .copied()
        .find(|&nid| nid != 32671 && nid != 34300 && graph.neighbors(nid).len() >= 2)
        .expect("intermediate node exists");
    let mut blocked_opts = SteinerOptions::default();
    blocked_opts.blocked_nodes.insert(blocked_candidate);
    let rerouted = solve_steiner_backbone(graph, &route_spec, &endgame, &blocked_opts)
        .expect("rerouted path around blocked node");
    assert!(
        !rerouted.main_nodes.contains(&blocked_candidate),
        "blocked node {blocked_candidate} must not appear in rerouted backbone"
    );
    assert!(rerouted.main_nodes.contains(&32671));
    assert!(
        rerouted.main_point_cost >= unblocked.main_point_cost,
        "blocking a shortest-path vertex cannot shorten the shortest path"
    );

    let shadow_start = graph.class("Shadow").unwrap().start_node_id;
    let main_traversable: BTreeSet<u32> = graph
        .nodes()
        .iter()
        .filter(|(_, n)| {
            n.ascendancy_id.is_none()
                && !n.is_unallocatable()
                && !n.is_blighted
                && (!n.is_start_node() || n.skill_id == shadow_start)
                && n.unlock_constraint_nodes.is_empty()
                && n.unlock_constraint_ascendancy.is_none()
        })
        .map(|(&id, _)| id)
        .collect();
    let (sub_nodes, _pruned) = solve_kmb_steiner_subgraph(
        graph,
        &[shadow_start],
        &[32671, 12611, 13724],
        &main_traversable,
    )
    .expect("direct KMB subgraph solve");
    assert_eq!(
        sub_nodes.len(),
        shadow_backbone_count(graph, &shadow, &endgame)
    );

    let eligible_notables: Vec<u32> = graph
        .nodes()
        .iter()
        .filter(|(id, n)| {
            main_traversable.contains(id) && n.is_notable && !n.is_keystone && !n.is_jewel_socket
        })
        .map(|(&id, _)| id)
        .collect();
    let mut rng = StdRng::seed_from_u64(0x5EED_0510);
    let fuzz_opts = SteinerOptions {
        enforce_budget: false,
        ..Default::default()
    };

    for trial in 0..15 {
        let mut picks = BTreeSet::new();
        while picks.len() < 3 {
            let idx = rng.random_range(0..eligible_notables.len());
            picks.insert(eligible_notables[idx]);
        }
        let mut fuzz_spec = shadow.clone();
        fuzz_spec.tree.required = picks.iter().copied().collect();
        let bb = solve_steiner_backbone(graph, &fuzz_spec, &endgame, &fuzz_opts)
            .unwrap_or_else(|e| panic!("fuzz trial {trial} failed for {:?}: {e}", picks));
        for &req in &picks {
            assert!(
                bb.main_nodes.contains(&req),
                "fuzz trial {trial} missing terminal {req}"
            );
        }
        let applied = bb.apply_to_spec(&fuzz_spec, graph);
        let grants = EngineTreeGrants::infer_from_tree_with_strict(graph, &applied, false);
        let report = validate_tree(graph, &applied, &endgame, &grants);
        let structural_violations: Vec<_> =
            report.violations.iter().filter(|v| v.rule != 3).collect();
        assert!(
            structural_violations.is_empty(),
            "fuzz trial {trial} had non-budget violations: {structural_violations:?}"
        );
    }
}

fn shadow_backbone_count(
    graph: &PassiveGraph,
    shadow_base: &BuildSpec,
    endgame: &MilestoneContext,
) -> usize {
    let mut spec = shadow_base.clone();
    spec.tree.required = vec![32671, 12611, 13724, 42151];
    solve_steiner_backbone(graph, &spec, endgame, &SteinerOptions::default())
        .unwrap()
        .main_nodes
        .len()
}

#[test]
fn test_benchmark_jewel_socket_tier_a_matches_tier_c_and_is_selected_by_greedy() {
    let graph = common::shared_graph();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let starter_profiles = common::shared_starter_profiles();

    let endgame_profile = milestones.get("endgame").unwrap();
    let endgame_ctx = endgame_profile.to_milestone_context();
    let balanced = guardrails.get("balanced").unwrap();
    let floors = balanced.survivability_for_milestone("endgame").unwrap();

    let mut base_fixture = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    base_fixture.tree.required = vec![34300, 42151];
    base_fixture.tree.jewels.clear();
    let backbone = solve_steiner_backbone(
        graph,
        &base_fixture,
        &endgame_ctx,
        &SteinerOptions::default(),
    )
    .expect("backbone to Conservative Casting 34300");
    assert!(backbone.main_nodes.contains(&34300));
    assert!(
        !backbone.main_nodes.contains(&32671),
        "socket 32671 must start unallocated behind notable 34300"
    );
    let backbone_spec = backbone.apply_to_spec(&base_fixture, graph);

    let grants = EngineTreeGrants::infer_from_tree_with_strict(graph, &backbone_spec, true);
    let bundles = enumerate_candidate_bundles(
        graph,
        &backbone_spec,
        &grants,
        1,
        10,
        true,
        &BTreeSet::new(),
    );
    let socket_bundle = bundles
        .iter()
        .find(|b| b.target_node_id == 32671)
        .expect("empty jewel socket 32671 must be enumerated as a 1-point bundle behind 34300");
    assert_eq!(socket_bundle.target_kind, CandidateTargetKind::JewelSocket);
    assert_eq!(socket_bundle.point_cost, 1);
    assert_eq!(socket_bundle.benchmark_socket_id, Some(32671));

    let sapphire = starter_profiles
        .benchmark_jewel_for_base("sapphire")
        .expect("benchmark sapphire in profiles/starter_gear.toml");

    let mut sup = common::lock_supervisor();
    let boss_spec = boss_scoring_spec(&backbone_spec);
    let boss_xml = buildspec_to_xml(&boss_spec, &endgame_ctx).unwrap();
    sup.load_xml(&boss_xml).expect("load boss view");

    let primary_ws = boss_spec.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(&boss_spec, primary_ws);
    let base_eval = sup.eval(Some(primary_ws), Some(primary_group)).unwrap();
    let clear_none = measure_clear_primary_none_dps(&mut sup, &boss_spec, &endgame_ctx, keys)
        .unwrap()
        .map(|(n, _)| n);

    let base_metrics = objective_metrics_from_eval(
        keys,
        &base_eval,
        clear_none.unwrap_or(0.0),
        boss_spec.objective.clear_dps_floor,
    );
    let dummy_base = score_candidate_bundles(
        &mut sup,
        &BundleScoreEnv {
            spec: &boss_spec,
            profile: balanced,
            floors,
            keys,
            base_metrics: &base_metrics,
            benchmark_jewel: None,
            clear_scaling_ratio: None,
            need_clear_delta: false,
        },
        std::slice::from_ref(socket_bundle),
    )
    .unwrap()
    .0;
    assert_eq!(dummy_base.len(), 1);
    assert!(
        dummy_base[0].dps_gain_per_point.abs() < 1e-6
            && dummy_base[0].ehp_gain_per_point.abs() < 1e-6,
        "empty socket without benchmark jewel should score 0 (got dps={}, ehp={})",
        dummy_base[0].dps_gain_per_point,
        dummy_base[0].ehp_gain_per_point
    );

    let with_bench = score_candidate_bundles(
        &mut sup,
        &BundleScoreEnv {
            spec: &boss_spec,
            profile: balanced,
            floors,
            keys,
            base_metrics: &dummy_base[0].metrics,
            benchmark_jewel: Some(sapphire),
            clear_scaling_ratio: None,
            need_clear_delta: false,
        },
        std::slice::from_ref(socket_bundle),
    )
    .unwrap()
    .0;
    assert_eq!(with_bench.len(), 1);
    assert!(
        with_bench[0].dps_gain_per_point > 1.0,
        "Jewel-behind-Notable socket 32671 WITH Benchmark Sapphire must score strictly positive DPS gain (got {})",
        with_bench[0].dps_gain_per_point
    );
    assert!(
        with_bench[0].ehp_gain_per_point > 1.0,
        "Jewel-behind-Notable socket 32671 WITH Benchmark Sapphire must score strictly positive EHP gain (got {})",
        with_bench[0].ehp_gain_per_point
    );
    assert!(
        with_bench[0].priority_tier > 0,
        "Jewel-behind-Notable socket with Benchmark Sapphire must have selectable priority_tier > 0"
    );

    let tier_a_out = sup
        .delta(&[DeltaOverride {
            add_nodes: Some(vec![DeltaNodeAdd::global(32671)]),
            rep_slot_name: Some("Jewel 32671".to_string()),
            rep_item_raw: Some(sapphire.raw.trim().to_string()),
            weapon_set: Some(primary_ws),
            main_socket_group: Some(primary_group),
            use_full_dps: Some(true),
            ..Default::default()
        }])
        .expect("Tier A joint jewel socket delta")
        .into_iter()
        .next()
        .unwrap();

    let mut tier_c_spec = boss_spec.clone();
    tier_c_spec.tree.nodes.push(32671);
    tier_c_spec.tree.nodes.sort_unstable();
    tier_c_spec.items.push(common::make_item(
        "bench-check-32671",
        None,
        sapphire.raw.trim(),
    ));
    tier_c_spec
        .tree
        .jewels
        .insert(32671, "bench-check-32671".to_string());
    let tier_c_xml = buildspec_to_xml(&tier_c_spec, &endgame_ctx).unwrap();
    sup.load_xml(&tier_c_xml)
        .expect("Tier C load with socketed Benchmark Sapphire");
    let tier_c_out = sup.eval(Some(primary_ws), Some(primary_group)).unwrap();

    for key in ["FullDPS", "EnergyShield", "TotalEHP", "ManaRegenRecovery"] {
        let a_val = tier_a_out.get_f64(key).expect(key);
        let c_val = tier_c_out.get_f64(key).expect(key);
        assert_rel_close(a_val, c_val, 1e-6, &format!("Tier A vs Tier C jewel {key}"));
    }

    let fill_cfg = GreedyFillConfig {
        seed: 7,
        max_bundle_cost: 6,
        max_candidates_per_step: Some(40),
        max_main_points: Some(backbone.main_point_cost + 14),
        ..Default::default()
    };
    let stage_env = StageEvalEnv {
        graph,
        milestone: endgame_profile,
        profile: balanced,
        keys,
    };
    let fill_res = greedy_fill(
        &stage_env,
        &backbone_spec,
        starter_profiles,
        &mut sup,
        &fill_cfg,
    )
    .expect("greedy_fill with Jewel-behind-Notable socket");

    assert_eq!(
        fill_res.benchmark_jewel_used, "Sapphire",
        "auto-probe on Shadow spellcaster should lock Benchmark Sapphire"
    );
    assert!(
        fill_res.spec.tree.nodes.contains(&32671),
        "greedy_fill should select the 1-point Jewel-behind-Notable socket 32671! steps={:?}",
        fill_res
            .steps
            .iter()
            .map(|s| (s.target_node_id, &s.target_name, s.point_cost))
            .collect::<Vec<_>>()
    );
    assert!(
        fill_res.benchmark_jewel_sockets.contains(&32671)
            && fill_res.spec.tree.jewels.contains_key(&32671),
        "selected empty socket 32671 must have the fixed benchmark jewel socketed in spec.tree.jewels"
    );
    assert!(fill_res.tree_validation.legal);
}

#[test]
fn test_greedy_fill_seeded_determinism_legality_and_beats_backbone_at_equal_points() {
    let graph = common::shared_graph();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let starter_profiles = common::shared_starter_profiles();

    let endgame_profile = milestones.get("endgame").unwrap();
    let endgame_ctx = endgame_profile.to_milestone_context();
    let balanced = guardrails.get("balanced").unwrap();

    let shadow_fixture = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    let backbone = solve_steiner_backbone(
        graph,
        &shadow_fixture,
        &endgame_ctx,
        &SteinerOptions::default(),
    )
    .expect("Shadow backbone");
    let backbone_spec = backbone.apply_to_spec(&shadow_fixture, graph);

    let target_points = backbone.main_point_cost + 8;
    let cfg = GreedyFillConfig {
        seed: 1337,
        exploration_noise: 0.0,
        max_bundle_cost: 6,
        max_candidates_per_step: Some(25),
        max_main_points: Some(target_points),
        ..Default::default()
    };

    let mut sup = common::lock_supervisor();
    let stage_env = StageEvalEnv {
        graph,
        milestone: endgame_profile,
        profile: balanced,
        keys,
    };
    let run1 = greedy_fill(&stage_env, &backbone_spec, starter_profiles, &mut sup, &cfg)
        .expect("greedy_fill run 1");

    let run2 = greedy_fill(&stage_env, &backbone_spec, starter_profiles, &mut sup, &cfg)
        .expect("greedy_fill run 2");

    assert_eq!(run1.spec.tree.nodes, run2.spec.tree.nodes);
    assert_eq!(run1.allocation_order, run2.allocation_order);
    assert_eq!(run1.benchmark_jewel_sockets, run2.benchmark_jewel_sockets);
    assert_eq!(run1.final_metrics, run2.final_metrics);

    let noisy_cfg = GreedyFillConfig {
        seed: 20261211,
        exploration_noise: 0.04,
        max_bundle_cost: 6,
        max_candidates_per_step: Some(25),
        max_main_points: Some(backbone.main_point_cost + 8),
        ..Default::default()
    };
    let noisy1 = greedy_fill(
        &stage_env,
        &backbone_spec,
        starter_profiles,
        &mut sup,
        &noisy_cfg,
    )
    .expect("seeded noisy greedy_fill run 1");
    let noisy2 = greedy_fill(
        &stage_env,
        &backbone_spec,
        starter_profiles,
        &mut sup,
        &noisy_cfg,
    )
    .expect("seeded noisy greedy_fill run 2");
    assert_eq!(noisy1.spec.tree.nodes, noisy2.spec.tree.nodes);
    assert_eq!(noisy1.allocation_order, noisy2.allocation_order);
    assert_eq!(noisy1.final_metrics, noisy2.final_metrics);

    assert!(run1.tree_validation.legal);
    assert!(
        run1.final_points_used > run1.initial_points_used,
        "greedy fill must allocate beyond backbone ({} -> {})",
        run1.initial_points_used,
        run1.final_points_used
    );
    let final_xml = buildspec_to_xml(&run1.spec, &endgame_ctx).unwrap();
    let final_load = sup
        .load_xml(&final_xml)
        .expect("final greedy spec must load with 0 APPLIED_STATE_MISMATCH");
    assert!(final_load.applied_state.dropped_passives.is_empty());

    let equal_pt_baseline =
        common::expand_backbone_bfs_to_points(graph, &backbone_spec, run1.final_points_used);
    let eq_res = greedy_fill(
        &stage_env,
        &equal_pt_baseline,
        starter_profiles,
        &mut sup,
        &GreedyFillConfig {
            max_main_points: Some(0),
            ..Default::default()
        },
    )
    .expect("eval equal-point BFS baseline");
    assert!(eq_res.tree_validation.legal);
    let eq_metrics = eq_res.initial_metrics;

    let beats_raw_backbone = run1.final_metrics.barrier_violation + 1e-6
        < run1.initial_metrics.barrier_violation
        || (run1.final_metrics.barrier_violation <= run1.initial_metrics.barrier_violation + 1e-6
            && run1.final_metrics.boss_full_dps > run1.initial_metrics.boss_full_dps + 1.0);
    assert!(
        beats_raw_backbone,
        "greedy_fill must beat raw backbone: initial={:?}, final={:?}",
        run1.initial_metrics, run1.final_metrics
    );

    let beats_equal_pt_baseline = run1.final_metrics.barrier_violation + 1e-6
        < eq_metrics.barrier_violation
        || (run1.final_metrics.barrier_violation <= eq_metrics.barrier_violation + 1e-6
            && run1.final_metrics.boss_full_dps > eq_metrics.boss_full_dps + 1.0);
    assert!(
        beats_equal_pt_baseline,
        "greedy_fill ({:.1} Boss FullDPS, barrier={:.4}) must beat equal-point ({} pts) unguided BFS baseline ({:.1} Boss FullDPS, barrier={:.4})",
        run1.final_metrics.boss_full_dps,
        run1.final_metrics.barrier_violation,
        run1.final_points_used,
        eq_metrics.boss_full_dps,
        eq_metrics.barrier_violation
    );
}

#[test]
fn test_attribute_solver_eliminates_deficits_and_maximizes_surplus_gain() {
    let graph = common::shared_graph();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let balanced = guardrails.get("balanced").unwrap();

    let mut sup = common::lock_supervisor();

    let mut shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    let all_shadow_generic: Vec<u32> = shadow
        .tree
        .nodes
        .iter()
        .chain(shadow.tree.weapon_set_1.iter())
        .chain(shadow.tree.weapon_set_2.iter())
        .copied()
        .filter(|&id| graph.node(id).is_some_and(|n| n.is_generic_attribute))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    assert!(
        all_shadow_generic.len() >= 15,
        "expected >=15 generic attribute nodes in Shadow fixture"
    );
    shadow.tree.attributes = AttributeOverrides {
        str: all_shadow_generic.clone(),
        dex: Vec::new(),
        int: Vec::new(),
        other: Default::default(),
    };

    let endgame_profile = milestones.get("endgame").unwrap();
    let shadow_res = solve_attributes(
        graph,
        &shadow,
        endgame_profile,
        balanced,
        keys,
        &mut sup,
        &AttributeSolverConfig::default(),
    )
    .expect("solve_attributes on Shadow");

    assert!(
        shadow_res.initial_deficits.total_deficit > 0.0,
        "planted Shadow spec must start with positive attribute deficit"
    );
    assert!(
        shadow_res.final_deficits.all_requirements_met
            && shadow_res.final_deficits.total_deficit <= 1e-6,
        "solve_attributes must eliminate ALL Shadow deficits across WS1 & WS2: {:?}",
        shadow_res.final_deficits
    );
    assert!(shadow_res.tree_validation.legal);
    assert!(shadow_res.changes_made > 0);
    assert_eq!(
        shadow_res.final_counts.0 + shadow_res.final_counts.1 + shadow_res.final_counts.2,
        all_shadow_generic.len()
    );

    let mut duelist = common::load_fixture_spec("regress/duelist_maa_triset.toml");
    let amulet = duelist
        .items
        .iter_mut()
        .find(|it| it.key == "amulet")
        .expect("amulet item in Duelist fixture");
    amulet.raw = amulet
        .raw
        .replace("+22 to all Attributes", "+32 to all Attributes");
    let all_duelist_generic: Vec<u32> = duelist
        .tree
        .nodes
        .iter()
        .chain(duelist.tree.weapon_set_1.iter())
        .chain(duelist.tree.weapon_set_2.iter())
        .chain(duelist.tree.weapon_set_3.iter())
        .copied()
        .filter(|&id| graph.node(id).is_some_and(|n| n.is_generic_attribute))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    duelist.tree.attributes = AttributeOverrides {
        str: Vec::new(),
        dex: Vec::new(),
        int: all_duelist_generic.clone(),
        other: Default::default(),
    };

    let early_maps_profile = milestones.get("early-maps").unwrap();
    let duelist_res = solve_attributes(
        graph,
        &duelist,
        early_maps_profile,
        balanced,
        keys,
        &mut sup,
        &AttributeSolverConfig::default(),
    )
    .expect("solve_attributes on 3-weapon-set Duelist");

    assert!(
        duelist_res.initial_deficits.total_deficit > 0.0,
        "planted Duelist spec must start with positive Str/Dex deficit"
    );
    assert!(
        duelist_res.final_deficits.all_requirements_met
            && duelist_res.final_deficits.total_deficit <= 1e-6,
        "solve_attributes must eliminate ALL Duelist deficits across WS1, WS2 & WS3: {:?}",
        duelist_res.final_deficits
    );
    assert_eq!(
        duelist_res.final_deficits.per_weapon_set.len(),
        3,
        "Duelist attribute solver must verify all 3 active weapon sets"
    );
    assert!(duelist_res.tree_validation.legal);
    assert!(
        duelist_res.final_metrics.barrier_violation
            <= duelist_res.initial_metrics.barrier_violation + 1e-6,
        "attribute solver must not worsen guardrail barrier"
    );
}

#[test]
fn test_f10_m14_steiner_mc_option_replacement_default_variant_and_jewel_preservation() {
    let graph = common::shared_graph();
    let milestones = common::shared_milestones();
    let early_maps_ctx = milestones.get("early-maps").unwrap().to_milestone_context();
    let act1_ctx = milestones.get("act1").unwrap().to_milestone_context();

    let mut mc_spec = common::load_fixture_spec("regress/duelist_maa_triset.toml");
    mc_spec.tree.nodes.extend([45394, 30726, 27144, 34566, 37]);
    mc_spec.tree.nodes.sort_unstable();
    mc_spec.tree.nodes.dedup();
    mc_spec.tree.required = vec![11753, 50042, 1718];
    let endgame_ctx = milestones.get("endgame").unwrap().to_milestone_context();
    let mc_bb = solve_steiner_backbone(
        graph,
        &mc_spec,
        &endgame_ctx,
        &SteinerOptions {
            preserve_existing_ascendancy: true,
            ..Default::default()
        },
    )
    .expect("Steiner must legally replace existing MC option 37 with required 1718");
    let mc_applied = mc_bb.apply_to_spec(&mc_spec, graph);
    assert!(mc_applied.tree.nodes.contains(&1718));
    assert!(
        !mc_applied.tree.nodes.contains(&37),
        "old non-required MC option 37 under parent 34566 must be evicted when replacing with 1718"
    );
    let mc_grants = EngineTreeGrants::infer_from_tree(graph, &mc_applied);
    assert!(
        validate_tree(graph, &mc_applied, &endgame_ctx, &mc_grants).legal,
        "MC replacement backbone must be 100% legal"
    );

    let mut var_spec = common::load_fixture_spec("regress/duelist_maa_triset.toml");
    var_spec.tree.variants.clear();
    var_spec.tree.required = vec![11753, 50042, 30726];
    let var_bb = solve_steiner_backbone(
        graph,
        &var_spec,
        &early_maps_ctx,
        &SteinerOptions::default(),
    )
    .expect("Steiner with unconfigured multiple-choice variant notable");
    let var_applied = var_bb.apply_to_spec(&var_spec, graph);
    assert!(
        var_applied.tree.variants.contains_key(&30726),
        "defaulted variant grant for 30726 should be recorded on applied spec"
    );
    let var_grants = EngineTreeGrants::infer_from_tree(graph, &var_applied);
    assert!(validate_tree(graph, &var_applied, &early_maps_ctx, &var_grants).legal);

    let mut jewel_fit = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    let endgame_ctx = milestones.get("endgame").unwrap().to_milestone_context();
    jewel_fit.tree.required = vec![34300];
    assert!(jewel_fit.tree.jewels.contains_key(&32671));
    let fit_bb =
        solve_steiner_backbone(graph, &jewel_fit, &endgame_ctx, &SteinerOptions::default())
            .expect("Steiner preserving user jewel under full budget");
    assert!(
        fit_bb.preserved_jewel_sockets.contains(&32671),
        "non-required user jewel socket 32671 must be preserved when budget fits"
    );
    let fit_applied = fit_bb.apply_to_spec(&jewel_fit, graph);
    assert!(fit_applied.tree.jewels.contains_key(&32671));

    let mut jewel_tight = jewel_fit;
    jewel_tight.character.level = 5;
    jewel_tight.tree.required = vec![52980];
    jewel_tight.tree.nodes = vec![52980, 32671];
    jewel_tight.tree.weapon_set_1.clear();
    jewel_tight.tree.weapon_set_2.clear();
    let tight_bb =
        solve_steiner_backbone(graph, &jewel_tight, &act1_ctx, &SteinerOptions::default())
            .expect("Steiner omits unaffordable non-required jewel without crashing");
    assert!(
        tight_bb.omitted_jewel_sockets.contains(&32671),
        "unaffordable user jewel socket 32671 must be recorded in omitted_jewel_sockets"
    );
    let tight_applied = tight_bb.apply_to_spec(&jewel_tight, graph);
    assert!(
        !tight_applied.tree.jewels.contains_key(&32671),
        "omitted socket must also be removed from tree.jewels so XML stays valid"
    );
}

#[test]
fn test_f10_h19_generic_attribute_travel_scoring_and_h20_dead_frontier_and_h18_minion() {
    let graph = common::shared_graph();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let starter_profiles = common::shared_starter_profiles();

    let endgame_profile = milestones.get("endgame").unwrap();
    let endgame_ctx = endgame_profile.to_milestone_context();
    let balanced = guardrails.get("balanced").unwrap();
    let floors = balanced.survivability_for_milestone("endgame").unwrap();

    let mut attr_spec = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    attr_spec.tree.required = vec![34300, 42151];
    attr_spec.skills.push(common::make_group(
        "utility",
        vec![1],
        false,
        "DexReqSkill",
        vec![common::make_gem(
            "Metadata/Items/Gems/SkillGemLightningArrow",
            20,
        )],
    ));

    let attr_bb =
        solve_steiner_backbone(graph, &attr_spec, &endgame_ctx, &SteinerOptions::default())
            .expect("Shadow backbone for H19");
    let mut attr_backbone_spec = attr_bb.apply_to_spec(&attr_spec, graph);
    let bb_generic: Vec<u32> = attr_backbone_spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&id| graph.node(id).is_some_and(|n| n.is_generic_attribute))
        .collect();
    attr_backbone_spec.tree.attributes = AttributeOverrides {
        str: Vec::new(),
        dex: Vec::new(),
        int: bb_generic,
        other: Default::default(),
    };

    let mut sup = common::lock_supervisor();

    let boss_attr = boss_scoring_spec(&attr_backbone_spec);
    sup.load_xml(&buildspec_to_xml(&boss_attr, &endgame_ctx).unwrap())
        .expect("load H19 base");
    let primary_ws = boss_attr.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(&boss_attr, primary_ws);
    let base_eval = sup.eval(Some(primary_ws), Some(primary_group)).unwrap();
    let dex_val = keys.require_f64(&base_eval, "Dex").unwrap();
    let req_dex = keys
        .require_f64_with_fallback(&base_eval, "ReqDex", "ReqDexString")
        .unwrap();
    let dex_def = (req_dex - dex_val).max(0.0);
    assert!(
        dex_def > 0.0,
        "H19 test setup expects positive base dex_deficit (dex={dex_val}, req_dex={req_dex})"
    );

    let grants = EngineTreeGrants::infer_from_tree(graph, &attr_backbone_spec);
    let candidates = enumerate_candidate_bundles(
        graph,
        &attr_backbone_spec,
        &grants,
        8,
        24,
        true,
        &BTreeSet::new(),
    );
    let attr_bundle = candidates
        .iter()
        .find(|b| !b.generic_attribute_nodes.is_empty())
        .expect("at least one reachable bundle must traverse a generic attribute travel node");

    let mut base_metrics = objective_metrics_from_eval(keys, &base_eval, 0.0, 0.0);
    base_metrics.barrier_violation = 1.0 + dex_def / 100.0;
    base_metrics.max_hit_deficit = 0.0;
    base_metrics.resource_deficit = 1.0 + dex_def / 100.0;
    base_metrics.dex_deficit = dex_def;

    let (scored_h19, _) = score_candidate_bundles(
        &mut sup,
        &BundleScoreEnv {
            spec: &boss_attr,
            profile: balanced,
            floors,
            keys,
            base_metrics: &base_metrics,
            benchmark_jewel: None,
            clear_scaling_ratio: None,
            need_clear_delta: false,
        },
        std::slice::from_ref(attr_bundle),
    )
    .expect("score generic attribute bundle");
    assert_eq!(scored_h19.len(), 1);
    assert!(
        scored_h19[0]
            .chosen_attributes
            .values()
            .any(|c| *c == AttributeChoice::Dexterity),
        "H19: Tier A scoring must choose Dexterity on generic attribute travel node(s): {:?}",
        scored_h19[0].chosen_attributes
    );
    assert!(
        scored_h19[0].metrics.dex_deficit < dex_def,
        "H19: scoring with DeltaNodeAdd::with_attribute must reduce dex_deficit ({} -> {})",
        dex_def,
        scored_h19[0].metrics.dex_deficit
    );

    let mut df_spec = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    df_spec.character.class = "Witch".to_string();
    df_spec.character.ascendancy.clear();
    df_spec.tree.required = Vec::new();
    df_spec.tree.weapon_set_1.clear();
    df_spec.tree.weapon_set_2.clear();
    df_spec.tree.jewels.clear();
    df_spec.tree.variants.clear();
    df_spec.tree.attributes = AttributeOverrides::default();
    df_spec.tree.nodes = vec![4739, 18845, 55807, 6686, 51184, 3242];
    df_spec.objective.clear_dps_floor = 0.0;
    if let Some(amulet) = df_spec.items.iter_mut().find(|it| it.key == "amulet") {
        amulet
            .raw
            .push_str("\n500% increased Mana Regeneration Rate\n+200 to maximum Mana\n");
    }
    if let Some(g1) = df_spec.skills.first_mut()
        && let Some(fireball) = g1.gems.first_mut()
    {
        fireball.level = 5;
    }
    let df_grants = EngineTreeGrants::infer_from_tree(graph, &df_spec);
    let df_val = validate_tree(graph, &df_spec, &endgame_ctx, &df_grants);
    assert!(df_val.legal, "df_spec illegal: {:?}", df_val.violations);

    let df_cands =
        enumerate_candidate_bundles(graph, &df_spec, &df_grants, 3, 10, true, &BTreeSet::new());
    let mut shortest_cands = df_cands;
    shortest_cands.sort_by_key(|b| (b.point_cost, b.target_node_id));
    assert!(
        !shortest_cands.is_empty(),
        "expected shortest candidate within 3 hops"
    );
    let df_boss = boss_scoring_spec(&df_spec);
    sup.load_xml(&buildspec_to_xml(&df_boss, &endgame_ctx).unwrap())
        .unwrap();
    let df_ws = df_boss.character.weapon_set.clamp(1, 3);
    let df_grp = primary_skill_group_for_ws(&df_boss, df_ws);
    let df_ev = sup.eval(Some(df_ws), Some(df_grp)).unwrap();
    let df_base_metrics = objective_metrics_from_eval(keys, &df_ev, 0.0, 0.0);
    let (chunk0_scored, _) = score_candidate_bundles(
        &mut sup,
        &BundleScoreEnv {
            spec: &df_boss,
            profile: balanced,
            floors,
            keys,
            base_metrics: &df_base_metrics,
            benchmark_jewel: None,
            clear_scaling_ratio: None,
            need_clear_delta: false,
        },
        std::slice::from_ref(&shortest_cands[0]),
    )
    .unwrap();
    assert_eq!(
        chunk0_scored[0].priority_tier,
        0,
        "test setup invariant: chunk 0 candidate {:?} must score priority_tier == 0 (got dps={}, ehp={}, barrier={})",
        chunk0_scored[0].bundle.target_name,
        chunk0_scored[0].dps_gain_per_point,
        chunk0_scored[0].ehp_gain_per_point,
        chunk0_scored[0].barrier_reduction_per_point
    );

    let stage_env = StageEvalEnv {
        graph,
        milestone: endgame_profile,
        profile: balanced,
        keys,
    };
    let df_fill = greedy_fill(
        &stage_env,
        &df_spec,
        starter_profiles,
        &mut sup,
        &GreedyFillConfig {
            seed: 5,
            max_bundle_cost: 3,
            max_candidates_per_step: Some(1),
            max_main_points: Some(df_spec.tree.nodes.len() as u32 + 3),
            fill_remaining_small_nodes: false,
            ..Default::default()
        },
    )
    .expect("H20 greedy_fill with dead chunk 0");
    assert!(
        !df_fill.steps.is_empty(),
        "H20: greedy_fill must advance past dead chunk 0 rather than stopping at 0 steps!"
    );
    assert_ne!(
        df_fill.steps[0].target_node_id, shortest_cands[0].target_node_id,
        "H20: step 1 must advance past zero-scoring chunk 0 candidate {} ({})",
        shortest_cands[0].target_node_id, shortest_cands[0].target_name
    );
    assert!(
        df_fill.final_metrics.boss_full_dps > df_fill.initial_metrics.boss_full_dps
            || df_fill.final_metrics.barrier_violation + 1e-9
                < df_fill.initial_metrics.barrier_violation
            || df_fill.final_metrics.total_ehp > df_fill.initial_metrics.total_ehp,
        "H20: advancing past zero-scoring frontier must improve objective (init={:?}, final={:?}, steps={:?})",
        df_fill.initial_metrics,
        df_fill.final_metrics,
        df_fill.steps
    );

    let mut minion_spec = df_spec;
    minion_spec.character.class = "Witch".to_string();
    let mut sniper_group = common::make_group(
        "boss",
        vec![1],
        true,
        "Skeletal Sniper",
        vec![common::make_gem(
            "Metadata/Items/Gems/SkillGemSkeletalSniper",
            18,
        )],
    );
    sniper_group.group_count = Some(2);
    minion_spec.skills = vec![sniper_group];
    minion_spec.items.retain(|it| {
        !matches!(
            it.slot.as_deref(),
            Some("Weapon 1" | "Weapon 1 Swap" | "Weapon 2 Swap")
        )
    });
    minion_spec.items.push(common::make_item(
        "sceptre-1",
        Some("Weapon 1"),
        "Rarity: RARE\nOmen Sceptre\nRattling Sceptre\nQuality: 20\nImplicits: 1\nGrants Skill: Level 10 Skeletal Warrior\n+80 to Spirit\n40% increased Spirit\n+60 to maximum Life\nAllies in your Presence deal 25% increased Damage\n",
    ));
    minion_spec.tree.nodes = vec![44871, 56216, 9485];

    let minion_fill = greedy_fill(
        &stage_env,
        &minion_spec,
        starter_profiles,
        &mut sup,
        &GreedyFillConfig {
            seed: 9,
            max_bundle_cost: 6,
            max_candidates_per_step: Some(12),
            max_main_points: Some(12),
            ..Default::default()
        },
    )
    .expect("H18 greedy_fill on Skeletal Sniper minion spec");
    assert!(
        minion_fill.initial_metrics.boss_full_dps > 0.0,
        "H18: Skeletal Sniper must read positive minion DPS (got {})",
        minion_fill.initial_metrics.boss_full_dps
    );
    assert!(
        !minion_fill.steps.is_empty(),
        "H18: minion build greedy_fill must find improving steps via minion_outputs/FullDPS"
    );
}

#[test]
fn test_f10_c12_stage5_resist_cap_preservation_3ws_dualsplit_and_joint_attrs() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let balanced = guardrails.get("balanced").unwrap();
    let endgame_profile = milestones.get("endgame").unwrap();
    let endgame_ctx = endgame_profile.to_milestone_context();

    let mut sup = common::lock_supervisor();

    let mut resist_spec = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    if let Some(wand2) = resist_spec.items.iter_mut().find(|it| it.key == "wand-ws2") {
        wand2.raw.push_str("+24 to Intelligence\n");
    }
    if let Some(focus2) = resist_spec
        .items
        .iter_mut()
        .find(|it| it.key == "focus-ws2")
    {
        focus2.raw.push_str("+28% to Cold Resistance\n");
    }
    resist_spec.tree.required.clear();
    resist_spec.tree.weapon_set_1.clear();
    resist_spec.tree.weapon_set_2.clear();
    for &nid in &[51741, 57821, 31765, 59538, 13701, 17871, 32672, 9928] {
        if !resist_spec.tree.nodes.contains(&nid) {
            resist_spec.tree.nodes.push(nid);
        }
    }
    resist_spec.tree.nodes.sort_unstable();
    let keep: BTreeSet<u32> = [
        51741, 57821, 31765, 59538, 13701, 17871, 32672, 9928, 32671, 34300, 42151,
    ]
    .into_iter()
    .collect();
    let start = graph.class("Shadow").unwrap().start_node_id;
    while resist_spec.tree.nodes.len() > 110 {
        let alloc: BTreeSet<u32> = resist_spec.tree.nodes.iter().copied().collect();
        let leaf = resist_spec.tree.nodes.iter().copied().find(|&id| {
            !keep.contains(&id)
                && !graph.node(id).is_some_and(|n| n.ascendancy_id.is_some())
                && graph
                    .neighbors(id)
                    .iter()
                    .filter(|&&nb| nb == start || alloc.contains(&nb))
                    .count()
                    <= 1
        });
        let Some(rem) = leaf else { break };
        resist_spec.tree.nodes.retain(|&id| id != rem);
    }
    let attr_pre: BTreeSet<u32> = resist_spec.tree.nodes.iter().copied().collect();
    resist_spec
        .tree
        .attributes
        .str
        .retain(|id| attr_pre.contains(id));
    resist_spec
        .tree
        .attributes
        .dex
        .retain(|id| attr_pre.contains(id));
    resist_spec
        .tree
        .attributes
        .int
        .retain(|id| attr_pre.contains(id));
    for &nid in &resist_spec.tree.nodes {
        if graph.node(nid).is_some_and(|n| n.is_generic_attribute)
            && !resist_spec.tree.attributes.str.contains(&nid)
            && !resist_spec.tree.attributes.dex.contains(&nid)
            && !resist_spec.tree.attributes.int.contains(&nid)
        {
            resist_spec.tree.attributes.int.push(nid);
        }
    }
    if let Some(r2) = resist_spec.items.iter_mut().find(|it| it.key == "ring-2") {
        r2.raw = r2.raw.replace("+28% to Cold Resistance\n", "");
    }
    sup.load_xml(&buildspec_to_xml(&resist_spec, &endgame_ctx).unwrap())
        .expect("load C12 baseline probe");
    let mut worst_cold_missing = 0.0_f64;
    let mut cap_ws1 = 75.0_f64;
    for ws in [1u8, 2u8] {
        let ev = sup
            .eval(Some(ws), Some(primary_skill_group_for_ws(&resist_spec, ws)))
            .unwrap();
        let c = keys.require_f64(&ev, "ColdResist").unwrap();
        let m = keys.require_f64(&ev, "MissingColdResist").unwrap();
        cap_ws1 = c + m;
        worst_cold_missing = worst_cold_missing.max(m);
    }
    let cur_cap = cap_ws1;
    if worst_cold_missing > 0.5 {
        let add_needed = worst_cold_missing.ceil() as i32;
        if let Some(r2) = resist_spec.items.iter_mut().find(|it| it.key == "ring-2") {
            r2.raw
                .push_str(&format!("+{add_needed}% to Cold Resistance\n"));
        }
    }
    sup.load_xml(&buildspec_to_xml(&resist_spec, &endgame_ctx).unwrap())
        .unwrap();
    for ws in [1u8, 2u8] {
        let ev = sup
            .eval(Some(ws), Some(primary_skill_group_for_ws(&resist_spec, ws)))
            .unwrap();
        assert!(
            keys.require_f64(&ev, "MissingColdResist").unwrap() <= 1e-6,
            "C12 setup precondition: WS{ws} ColdResist must start capped"
        );
    }

    let ws_res = WeaponSetSplitResources {
        paths: &paths,
        graph,
        db: None,
        keys,
        milestones,
        guardrails,
    };
    let ws_c12 = optimize_weapon_set_split(
        &mut sup,
        &ws_res,
        &resist_spec,
        &WeaponSetSplitOptions {
            max_rounds: 3,
            max_branch_size: 4,
            max_expansion_candidates_per_set: 16,
            max_paired_branches: 8,
            ..Default::default()
        },
    )
    .expect("C12 optimize_weapon_set_split");
    assert!(
        !ws_c12.spec.tree.weapon_set_1.contains(&9928)
            && !ws_c12.spec.tree.weapon_set_2.contains(&9928),
        "C12: Stage 5 must NOT evict Set-0 Cold Resist node 9928 into a single weapon set (ws1={:?}, ws2={:?})",
        ws_c12.spec.tree.weapon_set_1,
        ws_c12.spec.tree.weapon_set_2
    );
    sup.load_xml(&buildspec_to_xml(&ws_c12.spec, &endgame_ctx).unwrap())
        .unwrap();
    for ws in [1u8, 2u8] {
        let ev = sup
            .eval(Some(ws), Some(primary_skill_group_for_ws(&ws_c12.spec, ws)))
            .unwrap();
        let miss = keys.require_f64(&ev, "MissingColdResist").unwrap();
        let res = keys.require_f64(&ev, "ColdResist").unwrap();
        assert!(
            miss <= 1e-6 && res >= cur_cap - 1.5,
            "C12: WS{ws} ColdResist collapsed after Stage 5 (res={res}, missing={miss})"
        );
    }

    let duelist = common::load_fixture_spec("regress/duelist_maa_triset.toml");
    let duelist_ws = optimize_weapon_set_split(
        &mut sup,
        &ws_res,
        &duelist,
        &WeaponSetSplitOptions {
            max_rounds: 2,
            max_branch_size: 4,
            max_expansion_candidates_per_set: 12,
            max_paired_branches: 4,
            ..Default::default()
        },
    )
    .expect("M14 3-WS Duelist Stage 5 optimize_weapon_set_split");
    assert_eq!(duelist_ws.active_weapon_sets, vec![1, 2, 3]);
    assert!(duelist_ws.tier_c_verified);
    assert!(
        duelist_ws.tree_legality.legal,
        "3-WS Duelist Stage 5 output must stay 100% legal: {:?}",
        duelist_ws.tree_legality.violations
    );

    let early_maps = milestones.get("early-maps").unwrap();
    let mut joint_seed = duelist;
    if let Some(amulet) = joint_seed.items.iter_mut().find(|it| it.key == "amulet") {
        amulet.raw = amulet
            .raw
            .replace("+22 to all Attributes", "+40 to all Attributes");
    }
    let solved_target = solve_attributes(
        graph,
        &joint_seed,
        early_maps,
        balanced,
        keys,
        &mut sup,
        &AttributeSolverConfig::default(),
    )
    .expect("baseline solve_attributes for M14 joint test");
    let joint_target = solved_target.spec;

    let mut joint_starter = joint_target.clone();
    if let Some(q) = joint_starter
        .items
        .iter_mut()
        .find(|it| it.key == "quiver-ws1")
    {
        q.raw = q.raw.replace("+22 to Dexterity\n", "");
    }
    let joint_res = solve_attributes_joint(
        &StageEvalEnv {
            graph,
            milestone: early_maps,
            profile: balanced,
            keys,
        },
        &joint_target,
        &joint_starter,
        &mut sup,
        &AttributeSolverConfig::default(),
    )
    .expect("solve_attributes_joint");
    assert!(
        joint_res.target_after.all_requirements_met,
        "M14: joint attribute reconciliation MUST preserve target gear requirements: {:?}",
        joint_res.target_after
    );
    assert!(
        joint_res.starter_after.total_deficit <= joint_res.starter_before.total_deficit + 1e-6,
        "M14: joint solver must not worsen starter deficits"
    );
}

#[test]
fn test_m7_bug1_and_bug2_objective_matches_pass4_recovery_and_ci_life_cost() {
    let graph = common::shared_graph();
    let db = common::open_db();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let balanced = guardrails.get("balanced").unwrap();
    let endgame_floors = balanced.survivability_for_milestone("endgame").unwrap();
    let endgame_ctx = milestones.get("endgame").unwrap().to_milestone_context();

    let mut spec = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    spec.objective.clear_dps_floor = 0.0;
    let base_eval = {
        let mut sup = common::lock_supervisor();
        sup.load_xml(&buildspec_to_xml(&spec, &endgame_ctx).unwrap())
            .unwrap();
        sup.eval(Some(1), Some(1)).unwrap()
    };

    let mut healthy = base_eval.clone();
    for (k, v) in [
        ("FireResist", 75.0),
        ("ColdResist", 75.0),
        ("LightningResist", 75.0),
        ("ChaosResist", 75.0),
        ("FireResistOverCap", 40.0),
        ("ColdResistOverCap", 40.0),
        ("LightningResistOverCap", 40.0),
        ("MissingFireResist", 0.0),
        ("MissingColdResist", 0.0),
        ("MissingLightningResist", 0.0),
        ("MissingChaosResist", 0.0),
        ("PhysicalMaximumHitTaken", 9000.0),
        ("FireMaximumHitTaken", 30000.0),
        ("ColdMaximumHitTaken", 30000.0),
        ("LightningMaximumHitTaken", 30000.0),
        ("ChaosMaximumHitTaken", 9000.0),
        ("Life", 2000.0),
        ("EnergyShield", 2000.0),
        ("LifeRegenRecovery", 400.0),
        ("EnergyShieldRegenRecovery", 400.0),
        ("LifeLeechRateTotal", 0.0),
        ("EnergyShieldLeechRateTotal", 0.0),
        ("EnergyShieldRecharge", 0.0),
        ("LifeFlaskRecovery", 0.0),
        ("ManaPerSecondCost", 10.0),
        ("ManaRegenRecovery", 100.0),
        ("ManaLeechRateTotal", 0.0),
        ("LifePerSecondCost", 0.0),
        ("Str", 200.0),
        ("Dex", 200.0),
        ("Int", 200.0),
        ("ReqStr", 10.0),
        ("ReqDex", 10.0),
        ("ReqInt", 10.0),
        ("SpiritUnreserved", 50.0),
        ("ManaUnreserved", 500.0),
    ] {
        healthy
            .outputs
            .insert(k.to_string(), OutputScalar::Number(v));
    }

    let mut delayed_only = healthy.clone();
    delayed_only
        .outputs
        .insert("Life".to_string(), OutputScalar::Number(1.0));
    delayed_only.outputs.insert(
        "ChaosMaximumHitTaken".to_string(),
        OutputScalar::Number(f64::INFINITY),
    );
    delayed_only
        .outputs
        .insert("EnergyShield".to_string(), OutputScalar::Number(8266.0));
    delayed_only.outputs.insert(
        "EnergyShieldRecharge".to_string(),
        OutputScalar::Number(1260.6),
    );
    delayed_only
        .outputs
        .insert("LifeRegenRecovery".to_string(), OutputScalar::Number(0.0));
    delayed_only.outputs.insert(
        "EnergyShieldRegenRecovery".to_string(),
        OutputScalar::Number(0.0),
    );
    let p4_delayed =
        run_pass4_survivability(&spec, endgame_floors, keys, &delayed_only, graph, &db).unwrap();
    let obj_delayed = evaluate_outputs_objective(
        &spec,
        balanced,
        endgame_floors,
        keys,
        ObjectiveOutputs {
            outputs: &delayed_only.outputs,
            non_finite: &delayed_only.non_finite_outputs,
            minion_outputs: None,
        },
        None,
        false,
    )
    .unwrap();
    assert!(
        p4_delayed
            .findings
            .iter()
            .any(|f| f.code == "MISSING_RECOVERY_PLAN")
            && p4_delayed
                .findings
                .iter()
                .any(|f| f.code == "BELOW_RECOVERY_FLOOR"),
        "Pass 4 must reject delayed-ES-recharge-only recovery: {:?}",
        p4_delayed.findings
    );
    assert!(
        obj_delayed.recovery_deficit > 1.0 && !obj_delayed.feasible,
        "Bug 2: greedy objective must report recovery_deficit > 1.0 on delayed-ES-recharge-only CI build, got {:?}",
        obj_delayed
    );

    let mut life_degen = healthy.clone();
    life_degen.outputs.insert(
        "LifeRegenRecovery".to_string(),
        OutputScalar::Number(-120.0),
    );
    life_degen.outputs.insert(
        "EnergyShieldRegenRecovery".to_string(),
        OutputScalar::Number(1500.0),
    );
    let p4_degen =
        run_pass4_survivability(&spec, endgame_floors, keys, &life_degen, graph, &db).unwrap();
    let obj_degen = evaluate_outputs_objective(
        &spec,
        balanced,
        endgame_floors,
        keys,
        ObjectiveOutputs {
            outputs: &life_degen.outputs,
            non_finite: &life_degen.non_finite_outputs,
            minion_outputs: None,
        },
        None,
        false,
    )
    .unwrap();
    assert!(
        p4_degen
            .findings
            .iter()
            .any(|f| f.code == "NEGATIVE_NET_REGEN"),
        "Pass 4 must emit NEGATIVE_NET_REGEN when ES regen masks Life degen: {:?}",
        p4_degen.findings
    );
    assert!(
        obj_degen.recovery_deficit > 0.0 && !obj_degen.feasible,
        "Bug 2: greedy objective must penalize Life degen even when ES regen > |Life degen|, got {:?}",
        obj_degen
    );

    let mut cont_ci = delayed_only.clone();
    cont_ci
        .outputs
        .insert("EnergyShield".to_string(), OutputScalar::Number(8000.0));
    cont_ci.outputs.insert(
        "EnergyShieldRegenRecovery".to_string(),
        OutputScalar::Number(1400.0),
    );
    let p4_cont =
        run_pass4_survivability(&spec, endgame_floors, keys, &cont_ci, graph, &db).unwrap();
    let obj_cont = evaluate_outputs_objective(
        &spec,
        balanced,
        endgame_floors,
        keys,
        ObjectiveOutputs {
            outputs: &cont_ci.outputs,
            non_finite: &cont_ci.non_finite_outputs,
            minion_outputs: None,
        },
        None,
        false,
    )
    .unwrap();
    assert!(
        !p4_cont.findings.iter().any(|f| matches!(
            f.code.as_str(),
            "MISSING_RECOVERY_PLAN" | "BELOW_RECOVERY_FLOOR" | "NEGATIVE_NET_REGEN"
        )),
        "continuous ES regen >= 15% must pass Pass 4 recovery: {:?}",
        p4_cont.findings
    );
    assert_eq!(obj_cont.recovery_deficit, 0.0);

    let mut ci_life_cost = cont_ci;
    ci_life_cost
        .outputs
        .insert("LifePerSecondCost".to_string(), OutputScalar::Number(12.0));
    let mut spec_with_life_claim = spec.clone();
    spec_with_life_claim.uptime_claims.push(UptimeClaim {
        var: "conditionFullLife".to_string(),
        value: ConfigValue::Bool(true),
        uptime: 1.0,
        source: ClaimSource {
            kind: "flask".to_string(),
            id: "flask:flask-life".to_string(),
        },
    });
    let obj_ci_cost = evaluate_outputs_objective(
        &spec_with_life_claim,
        balanced,
        endgame_floors,
        keys,
        ObjectiveOutputs {
            outputs: &ci_life_cost.outputs,
            non_finite: &ci_life_cost.non_finite_outputs,
            minion_outputs: None,
        },
        None,
        false,
    )
    .unwrap();
    assert!(
        obj_ci_cost.resource_deficit >= 10.0 && !obj_ci_cost.feasible,
        "Bug 1: CI + LifePerSecondCost > 0 must trigger strong resource_deficit >= 10.0, got {:?}",
        obj_ci_cost
    );

    let mut non_ci_life_cost = healthy;
    non_ci_life_cost
        .outputs
        .insert("LifePerSecondCost".to_string(), OutputScalar::Number(40.0));
    non_ci_life_cost
        .outputs
        .insert("LifeRegenRecovery".to_string(), OutputScalar::Number(10.0));
    let obj_non_ci_cost = evaluate_outputs_objective(
        &spec,
        balanced,
        endgame_floors,
        keys,
        ObjectiveOutputs {
            outputs: &non_ci_life_cost.outputs,
            non_finite: &non_ci_life_cost.non_finite_outputs,
            minion_outputs: None,
        },
        None,
        false,
    )
    .unwrap();
    assert!(
        (obj_non_ci_cost.resource_deficit - 0.75).abs() < 1e-6 && !obj_non_ci_cost.feasible,
        "Bug 1: expected resource_deficit == 0.75 ((40-10)/40), got {:?}",
        obj_non_ci_cost
    );
}

#[test]
fn test_m7_bug1_greedy_fill_rejects_life_cost_nodes_on_ci_build() {
    let graph = common::shared_graph();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let starter_profiles = common::shared_starter_profiles();

    let endgame_profile = milestones.get("endgame").unwrap();
    let endgame_ctx = endgame_profile.to_milestone_context();
    let balanced = guardrails.get("balanced").unwrap();

    let mut ci_seed = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    ci_seed.character.class = "Witch".to_string();
    ci_seed.character.ascendancy.clear();
    ci_seed.tree.nodes.clear();
    ci_seed.tree.weapon_set_1.clear();
    ci_seed.tree.weapon_set_2.clear();
    ci_seed.tree.weapon_set_3.clear();
    ci_seed.tree.jewels.clear();
    ci_seed.tree.variants.clear();
    ci_seed.tree.attributes = AttributeOverrides::default();
    ci_seed.tree.required = vec![56349, 1433];
    ci_seed.objective.clear_dps_floor = 0.0;
    let mut fireball = common::make_gem("Metadata/Items/Gem/SkillGemFireball", 20);
    fireball.quality = 20;
    ci_seed.skills = vec![common::make_group(
        "boss",
        vec![1],
        true,
        "Fireball",
        vec![
            fireball,
            common::make_gem("Metadata/Items/Gems/SupportGemControlledDestruction", 1),
            common::make_gem("Metadata/Items/Gems/SupportGemElementalFocus", 1),
        ],
    )];
    ci_seed.items.retain(|it| {
        !matches!(
            it.slot.as_deref(),
            Some("Weapon 1 Swap" | "Weapon 2 Swap" | "Flask 1")
        )
    });
    if let Some(body) = ci_seed
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Body Armour"))
    {
        body.raw = "Rarity: RARE\nAstral Robe\nSacramental Robe\nQuality: 20\nImplicits: 0\n+250 to maximum Energy Shield\n120% increased Energy Shield\n+45 to Spirit\n+40% to Fire Resistance\n+40% to Cold Resistance\n+40% to Lightning Resistance\n+120 to Intelligence\n".to_string();
    }

    let bb = solve_steiner_backbone(graph, &ci_seed, &endgame_ctx, &SteinerOptions::default())
        .expect("Witch CI + 1433 Steiner backbone");
    let bb_spec = bb.apply_to_spec(&ci_seed, graph);
    assert!(bb_spec.tree.nodes.contains(&56349));
    assert!(bb_spec.tree.nodes.contains(&1433));

    let grants = EngineTreeGrants::infer_from_tree(graph, &bb_spec);
    let cands =
        enumerate_candidate_bundles(graph, &bb_spec, &grants, 6, 20, true, &BTreeSet::new());
    let sacrificial = cands
        .iter()
        .find(|b| b.target_node_id == 14294)
        .expect("Sacrificial Blood (14294) via 48530 must be reachable from 1433 within 6 hops");
    assert!(
        sacrificial.nodes.contains(&48530),
        "path to 14294 must traverse life-cost conversion node 48530: {:?}",
        sacrificial.nodes
    );

    let mut sup = common::lock_supervisor();
    let fill_res = greedy_fill(
        &StageEvalEnv {
            graph,
            milestone: endgame_profile,
            profile: balanced,
            keys,
        },
        &bb_spec,
        starter_profiles,
        &mut sup,
        &GreedyFillConfig {
            seed: 1,
            max_bundle_cost: 6,
            max_candidates_per_step: Some(40),
            max_main_points: Some(bb.main_point_cost + 10),
            ..Default::default()
        },
    )
    .expect("greedy_fill on CI spellcaster near 48530/14294");

    assert!(
        !fill_res.spec.tree.nodes.contains(&48530) && !fill_res.spec.tree.nodes.contains(&14294),
        "Bug 1: greedy_fill must REJECT life-cost conversion node 48530 / Sacrificial Blood 14294 on CI build! steps={:?}",
        fill_res
            .steps
            .iter()
            .map(|s| (s.target_node_id, &s.target_name))
            .collect::<Vec<_>>()
    );
    assert!(
        !fill_res.steps.is_empty(),
        "greedy_fill should take non-fatal spell/ES bundles instead of stalling"
    );

    let final_xml = buildspec_to_xml(&fill_res.spec, &endgame_ctx).unwrap();
    sup.load_xml(&final_xml).unwrap();
    let final_eval = sup.eval(Some(1), Some(1)).unwrap();
    let life_cost = keys
        .optional_f64(&final_eval, "LifePerSecondCost")
        .unwrap()
        .unwrap_or(0.0);
    assert!(
        life_cost <= 1e-6,
        "CI build after greedy_fill must have LifePerSecondCost == 0, got {life_cost}"
    );
    assert_eq!(keys.require_f64(&final_eval, "Life").unwrap(), 1.0);
}

#[test]
fn audit_sensitivity_probes_cover_poe2_1_0_axes_and_lineage_caps_support_level() {
    let probes = poe2lab::optimizer::default_sensitivity_probes();
    assert_eq!(probes.len(), 23);
    for id in ["spirit_30", "chaos_res_10", "deflection_10"] {
        assert!(
            probes.iter().any(|p| p.id == id),
            "missing PoE 2 1.0 sensitivity probe '{id}'"
        );
    }

    let db = common::open_db();
    let lineage_count: i64 = db
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM entities WHERE kind = 'support' AND (flags & ?1) != 0",
            [poe2lab::db::ENTITY_FLAG_LINEAGE],
            |r| r.get(0),
        )
        .expect("count lineage supports");
    assert!(lineage_count > 0, "expected lineage supports in poe2.db");
}

#[test]
fn objective_metrics_ci_chaos_max_hit_round_trips_json() {
    let paths = common::workspace_paths();
    let guardrails = poe2lab::guardrails::GuardrailsFile::load_from_workspace(&paths).unwrap();
    let balanced = guardrails.get("balanced").unwrap();
    let floors = balanced.survivability_for_milestone("endgame").unwrap();
    let keys = common::shared_keys();
    let spec = BuildSpec::from_file(&common::fixture_path(
        "regress/shadow_infiltrator_endgame.toml",
    ))
    .unwrap();
    let mut outputs = std::collections::BTreeMap::new();
    for (k, v) in [
        ("FullDPS", 25000.0),
        ("CombinedDPS", 25000.0),
        ("PhysicalMaximumHitTaken", 15000.0),
        ("FireMaximumHitTaken", 25000.0),
        ("ColdMaximumHitTaken", 25000.0),
        ("LightningMaximumHitTaken", 25000.0),
        ("ChaosMaximumHitTaken", f64::INFINITY),
        ("FireResist", 75.0),
        ("ColdResist", 75.0),
        ("LightningResist", 75.0),
        ("ChaosResist", 0.0),
        ("FireResistOverCap", 10.0),
        ("ColdResistOverCap", 10.0),
        ("LightningResistOverCap", 10.0),
        ("MissingFireResist", 0.0),
        ("MissingColdResist", 0.0),
        ("MissingLightningResist", 0.0),
        ("MissingChaosResist", 0.0),
        ("TotalEHP", 25000.0),
        ("Life", 1.0),
        ("EnergyShield", 6000.0),
        ("EnergyShieldRegenRecovery", 1000.0),
        ("SpiritUnreserved", 20.0),
        ("Mana", 500.0),
        ("ManaUnreserved", 500.0),
        ("Str", 200.0),
        ("Dex", 200.0),
        ("Int", 200.0),
        ("ReqStr", 10.0),
        ("ReqDex", 10.0),
        ("ReqInt", 10.0),
    ] {
        outputs.insert(k.to_string(), OutputScalar::Number(v));
    }
    let nf = std::collections::BTreeMap::new();
    let obj = evaluate_outputs_objective(
        &spec,
        balanced,
        floors,
        keys,
        ObjectiveOutputs {
            outputs: &outputs,
            non_finite: &nf,
            minion_outputs: None,
        },
        None,
        false,
    )
    .unwrap();
    let json = serde_json::to_string(&obj).unwrap();
    assert!(json.contains("\"chaos_max_hit\":\"inf\""));
    assert!(!json.contains("\"chaos_max_hit\":null"));
    let parsed: ObjectiveMetrics = serde_json::from_str(&json).unwrap();
    assert!(parsed.chaos_max_hit.is_infinite());
}

#[test]
fn objective_resource_penalties_match_pass5_parity() {
    let paths = common::workspace_paths();
    let guardrails = poe2lab::guardrails::GuardrailsFile::load_from_workspace(&paths).unwrap();
    let balanced = guardrails.get("balanced").unwrap();
    let floors = balanced.survivability_for_milestone("endgame").unwrap();
    let keys = common::shared_keys();
    let spec = BuildSpec::from_file(&common::fixture_path(
        "regress/shadow_infiltrator_endgame.toml",
    ))
    .unwrap();
    let mut base = std::collections::BTreeMap::new();
    for (k, v) in [
        ("FullDPS", 25000.0),
        ("CombinedDPS", 25000.0),
        ("PhysicalMaximumHitTaken", 15000.0),
        ("FireMaximumHitTaken", 25000.0),
        ("ColdMaximumHitTaken", 25000.0),
        ("LightningMaximumHitTaken", 25000.0),
        ("ChaosMaximumHitTaken", 15000.0),
        ("FireResist", 75.0),
        ("ColdResist", 75.0),
        ("LightningResist", 75.0),
        ("ChaosResist", 75.0),
        ("FireResistOverCap", 10.0),
        ("ColdResistOverCap", 10.0),
        ("LightningResistOverCap", 10.0),
        ("MissingFireResist", 0.0),
        ("MissingColdResist", 0.0),
        ("MissingLightningResist", 0.0),
        ("MissingChaosResist", 0.0),
        ("TotalEHP", 25000.0),
        ("Life", 3000.0),
        ("LifeUnreserved", 3000.0),
        ("EnergyShield", 500.0),
        ("LifeRegenRecovery", 600.0),
        ("EnergyShieldRegenRecovery", 0.0),
        ("EnergyShieldRecharge", 500.0),
        ("SpiritUnreserved", 20.0),
        ("Mana", 500.0),
        ("ManaUnreserved", 500.0),
        ("Str", 200.0),
        ("Dex", 200.0),
        ("Int", 200.0),
        ("ReqStr", 10.0),
        ("ReqDex", 10.0),
        ("ReqInt", 10.0),
    ] {
        base.insert(k.to_string(), OutputScalar::Number(v));
    }
    let nf = std::collections::BTreeMap::new();
    let eval_map = |m: &std::collections::BTreeMap<String, OutputScalar>| {
        evaluate_outputs_objective(
            &spec,
            balanced,
            floors,
            keys,
            ObjectiveOutputs {
                outputs: m,
                non_finite: &nf,
                minion_outputs: None,
            },
            None,
            false,
        )
        .unwrap()
    };

    let mut es_delayed = base.clone();
    es_delayed.insert("ESPerSecondCost".to_string(), OutputScalar::Number(50.0));
    let m_es_delayed = eval_map(&es_delayed);
    assert!(m_es_delayed.resource_deficit > 0.0 && !m_es_delayed.feasible);

    let mut es_zero = base.clone();
    es_zero.insert("EnergyShield".to_string(), OutputScalar::Number(0.0));
    es_zero.insert(
        "EnergyShieldRegenRecovery".to_string(),
        OutputScalar::Number(100.0),
    );
    es_zero.insert("ESPerSecondCost".to_string(), OutputScalar::Number(50.0));
    let m_es_zero = eval_map(&es_zero);
    assert!(m_es_zero.resource_deficit >= 1.0 && !m_es_zero.feasible);

    let mut ward_zero = base.clone();
    ward_zero.insert("Ward".to_string(), OutputScalar::Number(0.0));
    ward_zero.insert("WardRegenRecovery".to_string(), OutputScalar::Number(100.0));
    ward_zero.insert("WardPerSecondCost".to_string(), OutputScalar::Number(50.0));
    let m_ward_zero = eval_map(&ward_zero);
    assert!(m_ward_zero.resource_deficit >= 1.0 && !m_ward_zero.feasible);

    let mut neg_life = base.clone();
    neg_life.insert("LifeUnreserved".to_string(), OutputScalar::Number(0.0));
    let m_neg_life = eval_map(&neg_life);
    assert!(m_neg_life.resource_deficit >= 1.0 && !m_neg_life.feasible);

    let mut neg_ng = base.clone();
    neg_ng.insert(
        "UnreservedNightguard".to_string(),
        OutputScalar::Number(-20.0),
    );
    let m_neg_ng = eval_map(&neg_ng);
    assert!(m_neg_ng.resource_deficit > 0.0 && !m_neg_ng.feasible);

    let mut mom = base;
    mom.insert("EnergyShield".to_string(), OutputScalar::Number(0.0));
    mom.insert("LifeRegenRecovery".to_string(), OutputScalar::Number(100.0));
    mom.insert("Mana".to_string(), OutputScalar::Number(1000.0));
    mom.insert("ManaRegenRecovery".to_string(), OutputScalar::Number(500.0));
    let m_no_mom = eval_map(&mom);
    mom.insert(
        "sharedMindOverMatter".to_string(),
        OutputScalar::Number(50.0),
    );
    let m_with_mom = eval_map(&mom);
    assert!(m_no_mom.recovery_deficit > 0.0 && m_with_mom.recovery_deficit == 0.0);
}

#[test]
fn test_oracle_entwined_realities_radius_nodes_stay_legal_during_fill() {
    let graph = common::shared_graph();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let starter_profiles = common::shared_starter_profiles();
    let endgame_profile = milestones.get("endgame").unwrap();
    let endgame_ctx = endgame_profile.to_milestone_context();
    let balanced = guardrails.get("balanced").unwrap();

    let mut oracle = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    oracle.character.class = "Druid".to_string();
    oracle.character.ascendancy = "Druid1".to_string();
    oracle.character.weapon_set = 1;
    oracle.character.main_socket_group = 1;
    oracle.tree.nodes.clear();
    oracle.tree.weapon_set_1.clear();
    oracle.tree.weapon_set_2.clear();
    oracle.tree.weapon_set_3.clear();
    oracle.tree.attributes = AttributeOverrides::default();
    oracle.tree.variants.clear();
    oracle.tree.jewels.clear();
    oracle.tree.required = vec![32905, 45918];
    oracle.objective.clear_dps_floor = 0.0;
    oracle.skills.retain(|s| s.sets.contains(&1));
    if let Some(first) = oracle.skills.first_mut() {
        first.role = "boss".to_string();
        first.sets = vec![1];
        first.full_dps = true;
    }

    let backbone = solve_steiner_backbone(graph, &oracle, &endgame_ctx, &SteinerOptions::default())
        .expect("Oracle Steiner backbone");
    let backbone_spec = backbone.apply_to_spec(&oracle, graph);

    let mut radius_probe = backbone_spec.clone();
    radius_probe.tree.nodes.push(36474);
    radius_probe.tree.nodes.sort_unstable();
    radius_probe.tree.nodes.dedup();
    let (probe_grants, probe_val) =
        validate_tree_inferred(graph, &radius_probe, &endgame_ctx, false);
    assert!(
        probe_val.legal,
        "unconnected inside-radius notable 36474 should be legal under Entwined Realities: {:?}",
        probe_val.violations
    );

    let blocked = BTreeSet::new();
    let bundles =
        enumerate_candidate_bundles(graph, &radius_probe, &probe_grants, 10, 10, true, &blocked);
    assert!(!bundles.is_empty());
    for bundle in &bundles {
        let mut cand = radius_probe.clone();
        cand.tree.nodes.extend(bundle.nodes.iter().copied());
        cand.tree.nodes.sort_unstable();
        cand.tree.nodes.dedup();
        cand.tree
            .attributes
            .int
            .extend(bundle.generic_attribute_nodes.iter().copied());
        cand.tree.attributes.int.sort_unstable();
        cand.tree.attributes.int.dedup();
        let (_, val) = validate_tree_inferred(graph, &cand, &endgame_ctx, false);
        assert!(
            val.legal,
            "frontier bundle targeting {} ({}) produced illegal tree {:?}: nodes={:?}",
            bundle.target_node_id, bundle.target_name, val.violations, bundle.nodes
        );
    }
    let cut_branches =
        enumerate_set0_leaf_branches(graph, &radius_probe, &probe_grants, 1, 10, true);
    for br in &cut_branches {
        if !br.node_ids.contains(&36474) {
            continue;
        }
        assert_eq!(
            br.node_ids,
            vec![36474],
            "unconnected radius notable 36474 must not be swept into connected cut branches: {:?}",
            br.node_ids
        );
    }

    let mut sup = common::lock_supervisor();
    let fill_cfg = GreedyFillConfig {
        seed: 0,
        max_bundle_cost: 10,
        max_candidates_per_step: Some(60),
        max_main_points: None,
        ..Default::default()
    };
    let fill_res = greedy_fill(
        &StageEvalEnv {
            graph,
            milestone: endgame_profile,
            profile: balanced,
            keys,
        },
        &backbone_spec,
        starter_profiles,
        &mut sup,
        &fill_cfg,
    )
    .expect("Oracle endgame greedy_fill must not fail tree validation");

    assert!(
        fill_res.tree_validation.legal,
        "Oracle filled tree must pass validate_tree: {:?}",
        fill_res.tree_validation.violations
    );
    assert!(
        fill_res.final_points_used >= fill_res.initial_points_used + 20,
        "Oracle fill must allocate substantially beyond backbone ({} -> {})",
        fill_res.initial_points_used,
        fill_res.final_points_used
    );
    let final_xml = buildspec_to_xml(&fill_res.spec, &endgame_ctx).unwrap();
    let final_load = sup
        .load_xml(&final_xml)
        .expect("Oracle filled tree must load in Tier C with 0 drops");
    assert!(final_load.applied_state.dropped_passives.is_empty());

    let mut prefix_spec = backbone_spec.clone();
    let mut prefix_set: BTreeSet<u32> = prefix_spec.tree.nodes.iter().copied().collect();
    for &nid in &fill_res.allocation_order {
        if prefix_set.insert(nid) {
            prefix_spec.tree.nodes = prefix_set.iter().copied().collect();
            if graph.node(nid).is_some_and(|n| n.is_generic_attribute) {
                prefix_spec.tree.attributes.int.push(nid);
                prefix_spec.tree.attributes.int.sort_unstable();
                prefix_spec.tree.attributes.int.dedup();
            }
            let (_, step_val) = validate_tree_inferred(graph, &prefix_spec, &endgame_ctx, false);
            assert!(
                step_val.legal,
                "allocation_order prefix adding {nid} became illegal: {:?}",
                step_val.violations
            );
        }
    }
}

#[test]
fn test_stormweaver_tree_search_escapes_local_optima_and_matches_lich_tree() {
    let graph = common::shared_graph();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let starter_profiles = common::shared_starter_profiles();
    let endgame_profile = milestones.get("endgame").unwrap();
    let endgame_ctx = endgame_profile.to_milestone_context();
    let balanced = guardrails.get("balanced").unwrap();
    let floors = balanced.survivability_for_milestone("endgame").unwrap();

    let make_caster = |class_name: &str, asc_id: &str, asc_nodes: &[u32]| -> BuildSpec {
        let mut s = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
        s.character.class = class_name.to_string();
        s.character.ascendancy = asc_id.to_string();
        s.character.weapon_set = 1;
        s.character.main_socket_group = 1;
        s.tree.nodes = asc_nodes.to_vec();
        s.tree.weapon_set_1.clear();
        s.tree.weapon_set_2.clear();
        s.tree.weapon_set_3.clear();
        s.tree.attributes = AttributeOverrides::default();
        s.tree.variants.clear();
        s.tree.jewels.clear();
        s.tree.required = asc_nodes.to_vec();
        s.objective.clear_dps_floor = 0.0;
        s.skills = vec![poe2lab::buildspec::SkillGroup {
            role: "boss".to_string(),
            sets: vec![1],
            full_dps: true,
            label: Some("Spark".to_string()),
            gems: vec![
                poe2lab::buildspec::GemSpec {
                    id: "Metadata/Items/Gems/SkillGemSpark".to_string(),
                    level: 20,
                    quality: 20,
                    ..Default::default()
                },
                poe2lab::buildspec::GemSpec {
                    id: "Metadata/Items/Gems/SupportGemControlledDestruction".to_string(),
                    ..Default::default()
                },
                poe2lab::buildspec::GemSpec {
                    id: "Metadata/Items/Gems/SupportGemElementalFocus".to_string(),
                    ..Default::default()
                },
                poe2lab::buildspec::GemSpec {
                    id: "Metadata/Items/Gem/SupportGemConsideredCasting".to_string(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }];
        if let Some(body) = s
            .items
            .iter_mut()
            .find(|it| it.slot.as_deref() == Some("Body Armour"))
        {
            body.raw = "\
Rarity: RARE
Astral Robe
Sacramental Robe
Quality: 20
LevelReq: 80
Implicits: 0
+900 to maximum Energy Shield
200% increased Energy Shield
+1200 to maximum Life
Regenerate 2000 Life per second
+150 to Strength
+150 to Dexterity
+150 to Intelligence
500% increased Mana Regeneration Rate
+40% to Fire Resistance
+40% to Cold Resistance
+40% to Lightning Resistance
+40% to Chaos Resistance"
                .to_string();
        }
        s
    };

    let sw_asc: &[u32] = &[2857, 7998, 8867, 12882, 39640, 49759, 64789, 65413];
    let li_asc: &[u32] = &[2877, 20772, 26085, 28431, 33141, 33570, 36696, 51142];
    let sw_base = make_caster("Sorceress", "Sorceress1", sw_asc);
    let li_base = make_caster("Witch", "Witch3", li_asc);
    let sw_bb = solve_steiner_backbone(graph, &sw_base, &endgame_ctx, &SteinerOptions::default())
        .expect("Stormweaver backbone")
        .apply_to_spec(&sw_base, graph);
    let li_bb = solve_steiner_backbone(graph, &li_base, &endgame_ctx, &SteinerOptions::default())
        .expect("Lich backbone")
        .apply_to_spec(&li_base, graph);

    let mut sup = common::lock_supervisor();
    let cfg = GreedyFillConfig {
        seed: 0,
        max_bundle_cost: 10,
        max_candidates_per_step: None,
        max_main_points: Some(75),
        ..Default::default()
    };
    let stage_env = StageEvalEnv {
        graph,
        milestone: endgame_profile,
        profile: balanced,
        keys,
    };
    let sw_res = greedy_fill(&stage_env, &sw_bb, starter_profiles, &mut sup, &cfg)
        .expect("Stormweaver endgame greedy_fill");
    let li_res = greedy_fill(&stage_env, &li_bb, starter_profiles, &mut sup, &cfg)
        .expect("Lich endgame greedy_fill");

    assert!(sw_res.tree_validation.legal);
    assert!(sw_res.final_metrics.feasible);
    assert!(li_res.tree_validation.legal);

    let mut transplanted = sw_res.spec.clone();
    let sw_asc_set: BTreeSet<u32> = sw_res
        .spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&id| graph.node(id).is_some_and(|n| n.ascendancy_id.is_some()))
        .collect();
    let li_main_nodes: Vec<u32> = li_res
        .spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&id| graph.node(id).is_some_and(|n| n.ascendancy_id.is_none()))
        .collect();
    let mut tx_nodes: BTreeSet<u32> = sw_asc_set;
    tx_nodes.extend(li_main_nodes);
    transplanted.tree.nodes = tx_nodes.into_iter().collect();
    transplanted.tree.attributes = li_res.spec.tree.attributes.clone();
    transplanted.tree.jewels = li_res.spec.tree.jewels.clone();
    for item in &li_res.spec.items {
        if !transplanted.items.iter().any(|it| it.key == item.key) {
            transplanted.items.push(item.clone());
        }
    }
    let (_, tx_val) = validate_tree_inferred(graph, &transplanted, &endgame_ctx, false);
    assert!(
        tx_val.legal,
        "Lich main tree transplanted onto Stormweaver must be legal: {:?}",
        tx_val.violations
    );

    let tx_boss = boss_scoring_spec(&transplanted);
    let tx_xml = buildspec_to_xml(&tx_boss, &endgame_ctx).unwrap();
    let tx_load = sup.load_xml(&tx_xml).expect("load transplanted SW+LI tree");
    assert!(tx_load.applied_state.dropped_passives.is_empty());
    let primary_ws = tx_boss.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(&tx_boss, primary_ws);
    let tx_eval = sup.eval(Some(primary_ws), Some(primary_group)).unwrap();
    let tx_metrics = evaluate_outputs_objective(
        &tx_boss,
        balanced,
        floors,
        keys,
        ObjectiveOutputs {
            outputs: &tx_eval.outputs,
            non_finite: &tx_eval.non_finite_outputs,
            minion_outputs: tx_eval.minion_outputs.as_ref(),
        },
        None,
        false,
    )
    .unwrap();

    if tx_metrics.feasible {
        assert!(
            sw_res.final_metrics.boss_full_dps >= tx_metrics.boss_full_dps * 0.95,
            "Stormweaver tree ({:.1} DPS) must not collapse below Lich-transplanted tree ({:.1} DPS)",
            sw_res.final_metrics.boss_full_dps,
            tx_metrics.boss_full_dps
        );
    }
    assert!(
        sw_res.spec.tree.nodes.contains(&45918)
            && sw_res.spec.tree.nodes.contains(&57513)
            && sw_res.spec.tree.nodes.contains(&19044),
        "Stormweaver endgame caster search should escape local optimum to Mind Over Matter + Eldritch Battery + Arcane Intensity (dps={:.1})",
        sw_res.final_metrics.boss_full_dps
    );
}

#[test]
fn test_ranger_leveling_allocation_order_completes_early_notables_and_preserves_prefix() {
    let paths = common::workspace_paths();
    let db = common::open_db();
    let graph = common::shared_graph();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let starter_profiles = common::shared_starter_profiles();
    let act1_profile = milestones.get("act1").unwrap();
    let act6_profile = milestones.get("act6").unwrap();
    let act6_ctx = act6_profile.to_milestone_context();
    let balanced = guardrails.get("balanced").unwrap();

    let base_toml = r#"
[meta]
slug = "test-deadeye-leveling-order"
milestone = "act6"
profile = "balanced"
core_mechanics = ["gem:Metadata/Items/Gem/SkillGemPoisonBurstArrow"]

[character]
class = "Ranger"
ascendancy = "Ranger1"
level = 62
main_socket_group = 1
weapon_set = 1

[tree]
nodes = [50459]
required = []

[[skills]]
role = "boss"
sets = [1]
full_dps = true
label = "Poisonburst Arrow"
gems = [
  { id = "Metadata/Items/Gem/SkillGemPoisonBurstArrow", level = 14, quality = 0 },
]

[[skills]]
role = "maintenance_buff"
sets = [1]
full_dps = false
label = "Attrition"
gems = [
  { id = "Metadata/Items/Gem/SkillGemAttrition", level = 14, quality = 0 },
]

[[items]]
key = "bow"
slot = "Weapon 1"
raw = """
Rarity: RARE
Wind Piercer
Zealot Bow
Implicits: 0
Adds 45 to 95 Physical Damage
100% increased Physical Damage
15% increased Attack Speed
+250 to Accuracy Rating
"""

[[items]]
key = "quiver"
slot = "Weapon 2"
raw = """
Rarity: RARE
Test Quiver
Volant Quiver
Implicits: 0
Adds 12 to 24 Physical Damage to Attacks
+80 to maximum Life
+25 to Dexterity
"""

[[items]]
key = "amulet"
slot = "Amulet"
raw = """
Rarity: RARE
Test Amulet
Jade Amulet
Implicits: 1
+15 to Dexterity
+90 to maximum Life
+40 to maximum Energy Shield
+25% to Fire Resistance
+25% to Cold Resistance
+25% to Lightning Resistance
"""

[[items]]
key = "ring1"
slot = "Ring 1"
raw = """
Rarity: RARE
Test Ring One
Ruby Ring
Implicits: 1
+25% to Fire Resistance
+75 to maximum Life
+30% to Cold Resistance
+30% to Lightning Resistance
+20% to Chaos Resistance
"""

[[items]]
key = "ring2"
slot = "Ring 2"
raw = """
Rarity: RARE
Test Ring Two
Sapphire Ring
Implicits: 1
+25% to Cold Resistance
+75 to maximum Life
+30% to Fire Resistance
+30% to Lightning Resistance
+20% to Chaos Resistance
"""

[[items]]
key = "belt"
slot = "Belt"
raw = """
Rarity: RARE
Test Belt
Rawhide Belt
Implicits: 1
+30% increased Life Recovery from Flasks
+100 to maximum Life
+30% to Fire Resistance
+30% to Cold Resistance
+25% to Chaos Resistance
"""

[[items]]
key = "body"
slot = "Body Armour"
raw = """
Rarity: RARE
Test Armour
Scoundrel Jacket
Implicits: 0
+140 to maximum Life
+180 to maximum Energy Shield
100% increased Evasion and Energy Shield
+35% to Fire Resistance
+35% to Cold Resistance
+35% to Lightning Resistance
"""

[[items]]
key = "helm"
slot = "Helmet"
raw = """
Rarity: RARE
Test Helm
Feathered Tiara
Implicits: 0
+100 to maximum Life
+150 to maximum Energy Shield
100% increased Energy Shield
+30% to Lightning Resistance
"""

[[items]]
key = "gloves"
slot = "Gloves"
raw = """
Rarity: RARE
Test Gloves
Intricate Gloves
Implicits: 0
+80 to maximum Life
+80 to maximum Energy Shield
+25% to Fire Resistance
+25% to Cold Resistance
"""

[[items]]
key = "boots"
slot = "Boots"
raw = """
Rarity: RARE
Test Boots
Threaded Shoes
Implicits: 0
+80 to maximum Life
+80 to maximum Energy Shield
25% increased Movement Speed
+25% to Lightning Resistance
"""
"#;
    let base_spec: BuildSpec = toml::from_str(base_toml).expect("parse ranger base spec");

    let mut sup = common::lock_supervisor();

    let solve_opts = SolveTreeOptions {
        profile: Some("balanced".to_string()),
        milestone: Some("act6".to_string()),
        extra_required: vec![58397],
        ascendancy_mode: AscendancyMode::FromSpec,
        max_candidates_per_step: Some(45),
        run_weapon_set_split: false,
        ..Default::default()
    };
    let solved = solve_tree_with_supervisor(
        &mut sup,
        AuditResources {
            paths: &paths,
            graph,
            db: &db,
            keys,
            milestones,
            guardrails,
            starter_profiles,
        },
        "<ranger-leveling-order>".to_string(),
        poe2lab::eval::InputFormat::BuildSpecToml,
        &base_spec,
        &solve_opts,
    )
    .expect("solve_tree_with_supervisor for act6 Ranger");
    assert!(
        solved.tree_legality.legal,
        "solved Ranger tree must be legal: {:?}",
        solved.tree_legality.violations
    );

    let expected_main: BTreeSet<u32> = solved
        .spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&nid| {
            graph
                .node(nid)
                .is_some_and(|n| !n.is_class_start() && n.ascendancy_id.is_none())
        })
        .collect();
    let order = &solved.spec.tree.allocation_order;
    let order_set: BTreeSet<u32> = order.iter().copied().collect();
    assert_eq!(
        order.len(),
        order_set.len(),
        "allocation_order must not repeat nodes"
    );
    assert_eq!(
        order_set, expected_main,
        "allocation_order must cover all Set-0 main nodes"
    );

    let mut prefix_spec = base_spec.clone();
    prefix_spec.tree.variants = solved.spec.tree.variants.clone();
    let mut prefix_nodes: BTreeSet<u32> = [50459].into_iter().collect();
    for &nid in order {
        prefix_nodes.insert(nid);
        prefix_spec.tree.nodes = prefix_nodes.iter().copied().collect();
        if graph.node(nid).is_some_and(|n| n.is_generic_attribute) {
            prefix_spec.tree.attributes.dex.push(nid);
        }
        let (_, step_val) = validate_tree_inferred(graph, &prefix_spec, &act6_ctx, false);
        assert!(
            step_val.legal,
            "solved allocation_order prefix adding {nid} became illegal: {:?}",
            step_val.violations
        );
    }

    let act1_staged = derive_milestone_tree_only(&solved.spec, None, act1_profile, graph, false, 0)
        .expect("stage Act 1 tree from Act 6 solved spec");
    let act1_notables = act1_staged
        .spec
        .tree
        .nodes
        .iter()
        .filter(|&&nid| {
            graph
                .node(nid)
                .is_some_and(|n| n.is_notable && n.ascendancy_id.is_none())
        })
        .count();
    let act1_set: BTreeSet<u32> = act1_staged.spec.tree.nodes.iter().copied().collect();
    let mut cur_attr_run = 0usize;
    let mut max_attr_run = 0usize;
    for &nid in order.iter().filter(|nid| act1_set.contains(nid)) {
        if graph.node(nid).is_some_and(|n| n.is_generic_attribute) {
            cur_attr_run += 1;
            max_attr_run = max_attr_run.max(cur_attr_run);
        } else {
            cur_attr_run = 0;
        }
    }
    let first_notable_idx = order
        .iter()
        .position(|&nid| graph.node(nid).is_some_and(|n| n.is_notable))
        .expect("allocation_order must contain a notable");
    assert!(
        act1_notables >= 3,
        "Act 1 staged prefix should allocate >=3 notables instead of front-loading bare travel (got {act1_notables}, max_attr_run={max_attr_run}, first_notable_idx={first_notable_idx})"
    );
    assert!(
        max_attr_run <= 6,
        "Act 1 staged prefix must not front-load a long consecutive Attribute highway (got run of {max_attr_run})"
    );
    assert!(
        !act1_set.contains(&58397),
        "distant pure-attribute highway notable Proficiency (58397) must be deferred past Act 1"
    );
    assert!(
        first_notable_idx <= 6,
        "first notable should appear early in leveling order (got index {first_notable_idx})"
    );

    let two_spoke_nodes = vec![50459, 56651, 35234, 6789, 4313, 28992, 13828, 49691];
    let explicit_prefix = vec![13828, 49691, 56651, 35234, 6789, 4313, 28992];
    let mut preserved_spec = base_spec.clone();
    preserved_spec.tree.nodes = two_spoke_nodes.clone();
    preserved_spec.tree.allocation_order = explicit_prefix.clone();

    let small_fill_cfg = GreedyFillConfig {
        seed: 0,
        max_bundle_cost: 6,
        max_candidates_per_step: Some(25),
        max_main_points: Some(15),
        ..Default::default()
    };
    let act6_stage = StageEvalEnv {
        graph,
        milestone: act6_profile,
        profile: balanced,
        keys,
    };
    let preserved_res = greedy_fill(
        &act6_stage,
        &preserved_spec,
        starter_profiles,
        &mut sup,
        &small_fill_cfg,
    )
    .expect("greedy_fill with explicit pre-existing allocation_order");
    assert_eq!(
        &preserved_res.allocation_order[..explicit_prefix.len()],
        explicit_prefix.as_slice(),
        "greedy_fill must preserve valid pre-existing allocation_order prefix"
    );
    assert_eq!(
        preserved_res.spec.tree.allocation_order, preserved_res.allocation_order,
        "returned spec must carry reconciled allocation_order"
    );

    let mut empty_order_spec = base_spec;
    empty_order_spec.tree.nodes = two_spoke_nodes;
    empty_order_spec.tree.allocation_order.clear();
    let cluster_res = greedy_fill(
        &act6_stage,
        &empty_order_spec,
        starter_profiles,
        &mut sup,
        &small_fill_cfg,
    )
    .expect("greedy_fill with pre-allocated spokes and empty allocation_order");
    assert_eq!(
        &cluster_res.allocation_order[..5],
        &[56651, 35234, 6789, 4313, 28992],
        "empty allocation_order on pre-allocated spokes must complete Honed Instincts cluster before branching instead of interleaving BFS: {:?}",
        &cluster_res.allocation_order[..7.min(cluster_res.allocation_order.len())]
    );
}

#[test]
fn test_attribute_only_prune_drops_redundant_notable_and_refills() {
    let graph = common::shared_graph();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let starter_profiles = common::shared_starter_profiles();
    let act6_profile = milestones.get("act6").expect("act6 milestone");
    let act6_ctx = act6_profile.to_milestone_context();
    let balanced = guardrails.get("balanced").expect("balanced profile");

    let mut spec = common::clean_act6_warrior_baseline();
    spec.tree.nodes.extend([26532, 41657, 45992, 17029]);

    let mut sup = common::lock_supervisor();
    let incumbent = solve_attributes(
        graph,
        &spec,
        act6_profile,
        balanced,
        keys,
        &mut sup,
        &AttributeSolverConfig::default(),
    )
    .expect("solve_attributes incumbent");
    assert!(
        incumbent.final_metrics.feasible,
        "incumbent must be feasible: {:?}",
        incumbent.final_metrics
    );

    let stage_env = StageEvalEnv {
        graph,
        milestone: act6_profile,
        profile: balanced,
        keys,
    };
    let candidates = vec![
        AttrPruneCandidate {
            node_id: 5710,
            name: "Brutal".to_string(),
            step: 0,
            dps_gain_per_point: 0.0,
            terms: BTreeMap::new(),
        },
        AttrPruneCandidate {
            node_id: 17029,
            name: "Blade Catcher".to_string(),
            step: 0,
            dps_gain_per_point: 0.0,
            terms: BTreeMap::new(),
        },
    ];
    let config = AttrPruneConfig {
        greedy: GreedyFillConfig {
            seed: 0,
            max_bundle_cost: 6,
            max_candidates_per_step: Some(36),
            max_main_points: Some(42),
            ..Default::default()
        },
        attributes: AttributeSolverConfig::default(),
        user_jewel_sockets: BTreeSet::new(),
    };

    let out = prune_attribute_only_picks(
        &stage_env,
        &incumbent,
        &candidates,
        starter_profiles,
        &mut sup,
        &config,
    )
    .expect("prune_attribute_only_picks");

    let pruned = out
        .attributes
        .as_ref()
        .expect("prune must accept an improved Blade Catcher removal");
    assert!(
        !pruned.spec.tree.nodes.contains(&17029),
        "pruned tree must drop Blade Catcher (17029)"
    );
    assert!(
        pruned.spec.tree.nodes.contains(&5710),
        "pruned tree must keep Brutal (5710)"
    );
    assert_eq!(out.report.dropped, vec![17029]);

    let brutal_screen = out
        .report
        .screened
        .iter()
        .find(|s| s.node_id == 5710)
        .expect("Brutal must appear in screened");
    match &brutal_screen.screen {
        AttrPruneScreen::DpsLoss { pct } => assert!(
            *pct < -5.0,
            "expected Brutal removal DPS loss < -5.0%, got {pct}%"
        ),
        other => panic!("expected Brutal screen DpsLoss, got {other:?}"),
    }

    let bc_trials: Vec<_> = out
        .report
        .trials
        .iter()
        .filter(|t| t.node_id == 17029)
        .collect();
    assert_eq!(
        bc_trials.len(),
        2,
        "expected exactly 2 trials for Blade Catcher, got {bc_trials:?}"
    );
    assert_eq!(
        bc_trials
            .iter()
            .filter(|t| t.verdict == AttrPruneVerdict::Accepted)
            .count(),
        1,
        "expected exactly 1 accepted trial for Blade Catcher, got {bc_trials:?}"
    );

    assert!(pruned.final_metrics.feasible);
    assert_eq!(pruned.tree_validation.budget.main_set0_used, 42);
    let (_, reval) = validate_tree_inferred(graph, &pruned.spec, &act6_ctx, false);
    assert!(reval.legal, "pruned spec illegal: {:?}", reval.violations);
    assert!(
        pruned.final_metrics.boss_full_dps > incumbent.final_metrics.boss_full_dps * 1.15,
        "expected pruned FullDPS ({:.2}) > 1.15x incumbent ({:.2})",
        pruned.final_metrics.boss_full_dps,
        incumbent.final_metrics.boss_full_dps
    );
}
