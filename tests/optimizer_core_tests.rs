use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

use poe2lab::buildspec::{AttributeOverrides, BuildSpec, MilestoneContext, buildspec_to_xml};
use poe2lab::config::WorkspacePaths;
use poe2lab::guardrails::{
    GuardrailsFile, MilestonesFile, OutputKeyRegistry, StarterGearProfileFile,
    primary_skill_group_for_ws,
};
use poe2lab::optimizer::{
    AttributeSolverConfig, CandidateTargetKind, GreedyFillConfig, boss_scoring_spec,
    enumerate_candidate_bundles, greedy_fill, measure_clear_primary_none_dps,
    score_candidate_bundles, solve_attributes,
};
use poe2lab::pob::{DeltaNodeAdd, DeltaOverride, PobSupervisor};
use poe2lab::tree::{
    EngineTreeGrants, PassiveGraph, SteinerError, SteinerOptions, solve_kmb_steiner_subgraph,
    solve_steiner_backbone, validate_tree,
};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

fn workspace_paths() -> WorkspacePaths {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    WorkspacePaths::discover(Some(&root)).expect("discover workspace paths")
}

fn load_fixture_spec(rel: &str) -> BuildSpec {
    let path = workspace_paths().root.join(rel);
    BuildSpec::from_file(&path).unwrap_or_else(|e| panic!("failed to load {rel}: {e}"))
}

fn spawn_supervisor() -> PobSupervisor {
    PobSupervisor::new(
        workspace_paths(),
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("spawn PoB2 worker supervisor")
}

fn assert_rel_close(actual: f64, expected: f64, rel_tol: f64, label: &str) {
    let denom = expected.abs().max(1e-9);
    let rel_err = (actual - expected).abs() / denom;
    assert!(
        rel_err <= rel_tol,
        "{label}: actual={actual} vs expected={expected} (rel_err={rel_err:.2e} > {rel_tol:.2e})"
    );
}

/// Deterministically expands a backbone spec to exactly `target_main_points` Set-0 main-tree
/// passives using unguided breadth-first order (for equal-point baseline comparison).
fn expand_backbone_bfs_to_points(
    graph: &PassiveGraph,
    backbone_spec: &BuildSpec,
    target_main_points: u32,
) -> BuildSpec {
    let mut spec = backbone_spec.clone();
    let class_info = graph
        .class(&spec.character.class)
        .expect("valid class in fixture");
    let asc_info = if spec.character.ascendancy.is_empty() {
        None
    } else {
        graph.ascendancy(&spec.character.ascendancy)
    };

    let mut alloc: BTreeSet<u32> = spec.tree.nodes.iter().copied().collect();
    let mut main_count = alloc
        .iter()
        .filter(|&&id| {
            graph
                .node(id)
                .is_some_and(|n| n.ascendancy_id.is_none() && !n.is_start_node() && !n.is_free)
        })
        .count() as u32;

    let mut queue: VecDeque<u32> = VecDeque::new();
    let mut visited: BTreeSet<u32> = BTreeSet::new();
    queue.push_back(class_info.start_node_id);
    visited.insert(class_info.start_node_id);
    for &nid in &alloc {
        if graph
            .node(nid)
            .is_some_and(|n| n.ascendancy_id.is_none() && !n.is_start_node())
            && visited.insert(nid)
        {
            queue.push_back(nid);
        }
    }

    while main_count < target_main_points {
        let Some(u) = queue.pop_front() else {
            break;
        };
        for &v in graph.neighbors(u) {
            if main_count >= target_main_points {
                break;
            }
            if !visited.insert(v) {
                continue;
            }
            let Some(node) = graph.node(v) else {
                continue;
            };
            if node.ascendancy_id.is_some()
                || node.is_start_node()
                || node.is_unallocatable()
                || node.is_blighted
                || node.is_keystone
                || node.is_multiple_choice_variant
                || node.is_multiple_choice_option
                || !node.unlock_constraint_nodes.is_empty()
                || node.unlock_constraint_ascendancy.is_some()
            {
                continue;
            }
            if alloc.insert(v) {
                main_count += 1;
                if node.is_generic_attribute {
                    spec.tree.attributes.int.push(v);
                }
            }
            queue.push_back(v);
        }
    }

    spec.tree.nodes = alloc.into_iter().collect();
    spec.tree.attributes.str.sort_unstable();
    spec.tree.attributes.str.dedup();
    spec.tree.attributes.dex.sort_unstable();
    spec.tree.attributes.dex.dedup();
    spec.tree.attributes.int.sort_unstable();
    spec.tree.attributes.int.dedup();

    let milestone = MilestoneContext::for_milestone(&spec.meta.milestone).unwrap_or_else(|_| {
        MilestoneContext::endgame()
    });
    let grants = EngineTreeGrants::infer_from_tree_with_strict(graph, &spec, true);
    let val = validate_tree(graph, &spec, &milestone, &grants);
    assert!(
        val.legal,
        "BFS equal-point baseline must be legal (asc={:?}): {:?}",
        asc_info.map(|a| &a.id),
        val.violations
    );
    spec
}

#[test]
fn test_kmb_steiner_shadow_and_duelist_backbones_are_minimal_and_legal() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load 1.0 PassiveGraph");

    // 1. Shadow multi-terminal Steiner backbone (3 spread-out notables/sockets + ascendancy 42151)
    let mut shadow = load_fixture_spec("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    // 32671 (Jewel Socket behind Conservative Casting), 12611 (Harness the Elements),
    // 13724 (Silent Steps), plus ascendancy notable 42151.
    shadow.tree.required = vec![32671, 12611, 13724, 42151];

    let endgame = MilestoneContext::endgame();
    let opts = SteinerOptions::default();
    let shadow_backbone =
        solve_steiner_backbone(&graph, &shadow, &endgame, &opts).expect("Shadow Steiner backbone");

    // Every required terminal must be present.
    let shadow_alloc: BTreeSet<u32> = shadow_backbone.all_set0_nodes().into_iter().collect();
    for req in [32671u32, 12611, 13724, 42151] {
        assert!(
            shadow_alloc.contains(&req),
            "Shadow Steiner backbone missing required node {req}"
        );
    }

    // Must never allocate any foreign class start node.
    for &nid in &shadow_backbone.main_nodes {
        let node = graph.node(nid).expect("node exists");
        assert!(
            !node.is_class_start(),
            "Steiner backbone must never allocate class start node {nid}"
        );
    }

    // Must strictly beat naive union of independent shortest paths from Shadow start 44683
    // (12 + 13 + 17 = 42 separate hops -> shared Steiner trunk must be far smaller).
    assert!(
        shadow_backbone.main_point_cost < 38,
        "expected shared KMB Steiner trunk < 38 points, got {}",
        shadow_backbone.main_point_cost
    );

    // Must be strictly minimal: deleting any single non-terminal main node disconnects at least
    // one required main terminal from Shadow start 44683.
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
        // BFS from shadow_start restricted to `without`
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

    let shadow_spec = shadow_backbone.apply_to_spec(&shadow, &graph);
    let shadow_grants = EngineTreeGrants::infer_from_tree_with_strict(&graph, &shadow_spec, true);
    let shadow_val = validate_tree(&graph, &shadow_spec, &endgame, &shadow_grants);
    assert!(
        shadow_val.legal,
        "Shadow Steiner backbone must pass validate_tree: {:?}",
        shadow_val.violations
    );

    // 2. Duelist (Master at Arms) Steiner backbone with required socket 11753 & Manifold Master 50042.
    let duelist = load_fixture_spec("tests/fixtures/regress/duelist_maa_triset.toml");
    let early_maps = MilestoneContext::for_milestone("early-maps").unwrap();
    let duelist_backbone =
        solve_steiner_backbone(&graph, &duelist, &early_maps, &opts).expect("Duelist Steiner");
    let duelist_spec = duelist_backbone.apply_to_spec(&duelist, &graph);
    let duelist_grants = EngineTreeGrants::infer_from_tree_with_strict(&graph, &duelist_spec, true);
    let duelist_val = validate_tree(&graph, &duelist_spec, &early_maps, &duelist_grants);
    assert!(
        duelist_val.legal,
        "Duelist Steiner backbone must pass validate_tree: {:?}",
        duelist_val.violations
    );
    assert!(
        duelist_grants.additional_weapon_set,
        "Duelist backbone should preserve Manifold Master (50042) AdditionalWeaponSet grant"
    );

    // 3. Verify both backbones load in live PoB2 worker with 0 dropped passives & 0 mismatches.
    let mut sup = spawn_supervisor();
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

    let _ = sup.shutdown();
}

#[test]
fn test_kmb_steiner_unlock_constraints_blocked_mask_and_seeded_fuzz() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load 1.0 PassiveGraph");
    let endgame = MilestoneContext::endgame();

    // 1. Transitive unlockConstraint chain: 49819 (Commandments of Silence) requires 10451
    //    (Teachings of the Brotherhood), which requires 20677 (Oath of the Brotherhood).
    let mut shadow = load_fixture_spec("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    shadow.tree.required = vec![49819];
    let uc_backbone = solve_steiner_backbone(&graph, &shadow, &endgame, &SteinerOptions::default())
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

    let uc_spec = uc_backbone.apply_to_spec(&shadow, &graph);
    let uc_grants = EngineTreeGrants::infer_from_tree_with_strict(&graph, &uc_spec, true);
    let uc_val = validate_tree(&graph, &uc_spec, &endgame, &uc_grants);
    assert!(
        uc_val.legal,
        "Brotherhood unlockConstraint backbone must pass validate_tree: {:?}",
        uc_val.violations
    );

    // Verify it loads cleanly into PoB2 with 0 dropped nodes!
    let mut sup = spawn_supervisor();
    let uc_xml = buildspec_to_xml(&uc_spec, &endgame).expect("render uc XML");
    let uc_load = sup
        .load_xml(&uc_xml)
        .expect("Brotherhood unlockConstraint backbone must load in PoB2 with 0 drops");
    assert!(uc_load.applied_state.dropped_passives.is_empty());
    let _ = sup.shutdown();

    // 2. Oracle-only gated notable (17894 `Her Final Bite` requires ascendancy 'Druid1') must fail
    //    cleanly on Shadow with UnmetUnlockAscendancy.
    let mut bad_oracle = shadow.clone();
    bad_oracle.tree.required = vec![17894];
    let err = solve_steiner_backbone(&graph, &bad_oracle, &endgame, &SteinerOptions::default())
        .expect_err("Oracle-gated notable must be rejected on Shadow");
    assert!(
        matches!(err, SteinerError::UnmetUnlockAscendancy { node_id: 17894, .. }),
        "expected UnmetUnlockAscendancy, got {err:?}"
    );

    // 3. Non-traversable `blocked_nodes` mask must force routing around a blocked path vertex.
    let mut route_spec = shadow.clone();
    route_spec.tree.required = vec![32671];
    let unblocked =
        solve_steiner_backbone(&graph, &route_spec, &endgame, &SteinerOptions::default())
            .expect("unblocked route to 32671");
    // Pick an intermediate non-terminal node along the route to 32671 (not directly adjacent to
    // degree-1 socket 32671, so an alternate path exists).
    let blocked_candidate = unblocked
        .main_nodes
        .iter()
        .copied()
        .find(|&nid| nid != 32671 && nid != 34300 && graph.neighbors(nid).len() >= 2)
        .expect("intermediate node exists");
    let mut blocked_opts = SteinerOptions::default();
    blocked_opts.blocked_nodes.insert(blocked_candidate);
    let rerouted = solve_steiner_backbone(&graph, &route_spec, &endgame, &blocked_opts)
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

    // 4. Verify pure graph-level KMB redundant-node pruning on a cycle-rich subgraph.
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
        &graph,
        &[shadow_start],
        &[32671, 12611, 13724],
        &main_traversable,
    )
    .expect("direct KMB subgraph solve");
    assert_eq!(sub_nodes.len(), shadow_backbone_count(&graph, &shadow, &endgame));

    // 5. Seeded randomized Steiner legality fuzz over 15 random 3-notable sets on Shadow.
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
        let bb = solve_steiner_backbone(&graph, &fuzz_spec, &endgame, &fuzz_opts)
            .unwrap_or_else(|e| panic!("fuzz trial {trial} failed for {:?}: {e}", picks));
        for &req in &picks {
            assert!(
                bb.main_nodes.contains(&req),
                "fuzz trial {trial} missing terminal {req}"
            );
        }
        let applied = bb.apply_to_spec(&fuzz_spec, &graph);
        let grants = EngineTreeGrants::infer_from_tree_with_strict(&graph, &applied, false);
        let report = validate_tree(&graph, &applied, &endgame, &grants);
        // Only budget rules are allowed to trip when 3 random far-side notables are picked.
        let structural_violations: Vec<_> = report
            .violations
            .iter()
            .filter(|v| v.rule != 3)
            .collect();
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
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output_keys.json");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones.toml");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails.toml");
    let starter_profiles =
        StarterGearProfileFile::load_from_workspace(&paths).expect("load starter_gear.toml");

    let endgame_profile = milestones.get("endgame").unwrap();
    let endgame_ctx = endgame_profile.to_milestone_context();
    let balanced = guardrails.get("balanced").unwrap();
    let floors = balanced.survivability_for_milestone("endgame").unwrap();

    // Build a Shadow backbone that allocates 34300 (`Conservative Casting`), stopping right in
    // front of the degree-1 Jewel-behind-Notable socket 32671 (which is NOT yet allocated!).
    let mut base_fixture = load_fixture_spec("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    base_fixture.tree.required = vec![34300, 42151];
    base_fixture.tree.jewels.clear();
    let backbone =
        solve_steiner_backbone(&graph, &base_fixture, &endgame_ctx, &SteinerOptions::default())
            .expect("backbone to Conservative Casting 34300");
    assert!(backbone.main_nodes.contains(&34300));
    assert!(
        !backbone.main_nodes.contains(&32671),
        "socket 32671 must start unallocated behind notable 34300"
    );
    let backbone_spec = backbone.apply_to_spec(&base_fixture, &graph);

    // Confirm 32671 is a 1-point Jewel-behind-Notable bundle right behind 34300.
    let grants = EngineTreeGrants::infer_from_tree_with_strict(&graph, &backbone_spec, true);
    let bundles = enumerate_candidate_bundles(
        &graph,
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

    let mut sup = spawn_supervisor();
    let boss_spec = boss_scoring_spec(&backbone_spec);
    let boss_xml = buildspec_to_xml(&boss_spec, &endgame_ctx).unwrap();
    sup.load_xml(&boss_xml).expect("load boss view");

    let primary_ws = boss_spec.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(&boss_spec, primary_ws);
    let base_eval = sup.eval(Some(primary_ws), Some(primary_group)).unwrap();
    let clear_none = measure_clear_primary_none_dps(&mut sup, &boss_spec, &endgame_ctx, &keys)
        .unwrap()
        .map(|(n, _)| n);

    // 1. Score socket 32671 WITHOUT benchmark jewel -> must score ZERO gain!
    let dummy_base = score_candidate_bundles(
        &mut sup,
        &boss_spec,
        balanced,
        floors,
        &keys,
        &poe2lab::optimizer::ObjectiveMetrics {
            feasible: false,
            barrier_violation: 1.0,
            resist_deficit: 0.0,
            max_hit_deficit: 1.0,
            recovery_deficit: 0.0,
            resource_deficit: 0.0,
            clear_dps_deficit: 0.0,
            boss_full_dps: keys.require_f64(&base_eval, "FullDPS").unwrap(),
            clear_primary_dps: clear_none.unwrap_or(0.0),
            clear_dps_floor: boss_spec.objective.clear_dps_floor,
            total_ehp: keys.require_f64(&base_eval, "TotalEHP").unwrap(),
            phys_max_hit: keys.require_f64(&base_eval, "PhysicalMaximumHitTaken").unwrap(),
            min_elem_max_hit: keys.require_f64(&base_eval, "FireMaximumHitTaken").unwrap(),
            chaos_max_hit: keys.require_f64(&base_eval, "ChaosMaximumHitTaken").unwrap(),
            life: keys.require_f64(&base_eval, "Life").unwrap(),
            energy_shield: keys.require_f64(&base_eval, "EnergyShield").unwrap(),
            spirit_unreserved: keys.require_f64(&base_eval, "SpiritUnreserved").unwrap(),
            mana_unreserved: keys.require_f64(&base_eval, "ManaUnreserved").unwrap(),
            str_deficit: 0.0,
            dex_deficit: 0.0,
            int_deficit: 0.0,
        },
        std::slice::from_ref(socket_bundle),
        None,
        None,
        false,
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

    // 2. Score socket 32671 WITH fixed Benchmark Sapphire -> strictly positive DPS AND EHP gain!
    let with_bench = score_candidate_bundles(
        &mut sup,
        &boss_spec,
        balanced,
        floors,
        &keys,
        &dummy_base[0].metrics, // exact baseline metrics (since empty socket == base)
        std::slice::from_ref(socket_bundle),
        Some(sapphire),
        None,
        false,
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

    // 3. Prove Tier A joint override (`add_nodes=[32671]`, `rep_slot_name="Jewel 32671"`,
    //    `rep_item_raw=sapphire.raw`) matches Tier C `load_xml` to 6 significant figures!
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
    tier_c_spec.items.push(poe2lab::buildspec::ItemSpec {
        key: "bench-check-32671".to_string(),
        slot: None,
        raw: sapphire.raw.trim().to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
    });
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

    // 4. Prove `greedy_fill` ACTUALLY SELECTS empty Jewel-behind-Notable socket 32671 and slots
    //    the fixed benchmark rare jewel cleanly!
    let fill_cfg = GreedyFillConfig {
        seed: 7,
        max_bundle_cost: 6,
        max_candidates_per_step: Some(40),
        max_main_points: Some(backbone.main_point_cost + 6),
        ..Default::default()
    };
    let fill_res = greedy_fill(
        &graph,
        &backbone_spec,
        endgame_profile,
        balanced,
        &starter_profiles,
        &keys,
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

    let _ = sup.shutdown();
}

#[test]
fn test_greedy_fill_seeded_determinism_legality_and_beats_backbone_at_equal_points() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output_keys.json");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones.toml");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails.toml");
    let starter_profiles =
        StarterGearProfileFile::load_from_workspace(&paths).expect("load starter_gear.toml");

    let endgame_profile = milestones.get("endgame").unwrap();
    let endgame_ctx = endgame_profile.to_milestone_context();
    let balanced = guardrails.get("balanced").unwrap();

    let shadow_fixture = load_fixture_spec("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    let backbone = solve_steiner_backbone(
        &graph,
        &shadow_fixture,
        &endgame_ctx,
        &SteinerOptions::default(),
    )
    .expect("Shadow backbone");
    let backbone_spec = backbone.apply_to_spec(&shadow_fixture, &graph);

    let target_points = backbone.main_point_cost + 14;
    let cfg = GreedyFillConfig {
        seed: 1337,
        exploration_noise: 0.0,
        max_bundle_cost: 6,
        max_candidates_per_step: Some(36),
        max_main_points: Some(target_points),
        ..Default::default()
    };

    let mut sup = spawn_supervisor();
    let run1 = greedy_fill(
        &graph,
        &backbone_spec,
        endgame_profile,
        balanced,
        &starter_profiles,
        &keys,
        &mut sup,
        &cfg,
    )
    .expect("greedy_fill run 1");

    let run2 = greedy_fill(
        &graph,
        &backbone_spec,
        endgame_profile,
        balanced,
        &starter_profiles,
        &keys,
        &mut sup,
        &cfg,
    )
    .expect("greedy_fill run 2");

    // 1. Exact determinism for pure greedy with identical seed.
    assert_eq!(run1.spec.tree.nodes, run2.spec.tree.nodes);
    assert_eq!(run1.allocation_order, run2.allocation_order);
    assert_eq!(run1.benchmark_jewel_sockets, run2.benchmark_jewel_sockets);
    assert_eq!(run1.final_metrics, run2.final_metrics);

    // 2. Exact determinism with non-zero seeded exploration_noise via `rand::StdRng`.
    let noisy_cfg = GreedyFillConfig {
        seed: 20261211,
        exploration_noise: 0.04,
        max_bundle_cost: 6,
        max_candidates_per_step: Some(25),
        max_main_points: Some(backbone.main_point_cost + 8),
        ..Default::default()
    };
    let noisy1 = greedy_fill(
        &graph,
        &backbone_spec,
        endgame_profile,
        balanced,
        &starter_profiles,
        &keys,
        &mut sup,
        &noisy_cfg,
    )
    .expect("seeded noisy greedy_fill run 1");
    let noisy2 = greedy_fill(
        &graph,
        &backbone_spec,
        endgame_profile,
        balanced,
        &starter_profiles,
        &keys,
        &mut sup,
        &noisy_cfg,
    )
    .expect("seeded noisy greedy_fill run 2");
    assert_eq!(noisy1.spec.tree.nodes, noisy2.spec.tree.nodes);
    assert_eq!(noisy1.allocation_order, noisy2.allocation_order);
    assert_eq!(noisy1.final_metrics, noisy2.final_metrics);

    // 3. 100% legal tree + 0 engine drops on Tier C load.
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

    // 4. Strictly beats raw backbone AND equal-point BFS-padded backbone on objective!
    let equal_pt_baseline =
        expand_backbone_bfs_to_points(&graph, &backbone_spec, run1.final_points_used);
    let equal_pt_boss = boss_scoring_spec(&equal_pt_baseline);
    let equal_pt_xml = buildspec_to_xml(&equal_pt_boss, &endgame_ctx).unwrap();
    sup.load_xml(&equal_pt_xml)
        .expect("load equal-point baseline");
    let primary_ws = equal_pt_boss.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(&equal_pt_boss, primary_ws);
    let eq_eval = sup.eval(Some(primary_ws), Some(primary_group)).unwrap();
    let eq_dps = keys.require_f64(&eq_eval, "FullDPS").unwrap();

    // Greedy fill must strictly improve objective (lower barrier violation, or higher Boss FullDPS
    // if barrier is equal/better) over BOTH the raw backbone and the equal-point BFS baseline.
    let beats_raw_backbone = run1.final_metrics.barrier_violation + 1e-6
        < run1.initial_metrics.barrier_violation
        || (run1.final_metrics.barrier_violation <= run1.initial_metrics.barrier_violation + 1e-6
            && run1.final_metrics.boss_full_dps > run1.initial_metrics.boss_full_dps + 1.0);
    assert!(
        beats_raw_backbone,
        "greedy_fill must beat raw backbone: initial={:?}, final={:?}",
        run1.initial_metrics, run1.final_metrics
    );

    assert!(
        run1.final_metrics.boss_full_dps > eq_dps
            || run1.final_metrics.barrier_violation + 1e-6 < run1.initial_metrics.barrier_violation,
        "greedy_fill ({:.1} Boss FullDPS, barrier={:.4}) must beat equal-point ({} pts) unguided backbone ({:.1} Boss FullDPS)",
        run1.final_metrics.boss_full_dps,
        run1.final_metrics.barrier_violation,
        run1.final_points_used,
        eq_dps
    );

    let _ = sup.shutdown();
}

#[test]
fn test_attribute_solver_eliminates_deficits_and_maximizes_surplus_gain() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output_keys.json");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones.toml");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails.toml");
    let balanced = guardrails.get("balanced").unwrap();

    let mut sup = spawn_supervisor();

    // -----------------------------------------------------------------------
    // Case A: Shadow (WS1 + WS2) — plant severe Int/Dex deficit by putting ALL
    //         23 generic attribute nodes into Strength!
    // -----------------------------------------------------------------------
    let mut shadow = load_fixture_spec("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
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
    };

    let endgame_profile = milestones.get("endgame").unwrap();
    let shadow_res = solve_attributes(
        &graph,
        &shadow,
        endgame_profile,
        balanced,
        &keys,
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

    // -----------------------------------------------------------------------
    // Case B: Duelist (Master at Arms, WS1 + WS2 + WS3 including WS3 generic node 59881) —
    //         plant severe Str/Dex deficit by setting ALL generic attribute nodes to Int!
    //         Bump the amulet's +all Attributes from +22 to +32 so 0 deficit across all 3 sets
    //         is achievable within the fixture's 19 generic attribute nodes.
    // -----------------------------------------------------------------------
    let mut duelist = load_fixture_spec("tests/fixtures/regress/duelist_maa_triset.toml");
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
    };

    let early_maps_profile = milestones.get("early-maps").unwrap();
    let duelist_res = solve_attributes(
        &graph,
        &duelist,
        early_maps_profile,
        balanced,
        &keys,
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
        duelist_res.final_metrics.barrier_violation <= duelist_res.initial_metrics.barrier_violation + 1e-6,
        "attribute solver must not worsen guardrail barrier"
    );

    let _ = sup.shutdown();
}

#[test]
fn test_m5_1_core_pipeline_steiner_then_greedy_then_attrs() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output_keys.json");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones.toml");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails.toml");
    let starter_profiles =
        StarterGearProfileFile::load_from_workspace(&paths).expect("load starter_gear.toml");

    let endgame_profile = milestones.get("endgame").unwrap();
    let endgame_ctx = endgame_profile.to_milestone_context();
    let balanced = guardrails.get("balanced").unwrap();

    // Start from Shadow fixture stripped to required=[34300, 42151] (leaving Jewel-behind-Notable
    // socket 32671 empty for Stage 3 greedy fill to discover and socket).
    let mut seed_spec = load_fixture_spec("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    seed_spec.tree.required = vec![34300, 42151];
    seed_spec.tree.jewels.clear();

    // Stage 2: KMB Steiner backbone
    let backbone =
        solve_steiner_backbone(&graph, &seed_spec, &endgame_ctx, &SteinerOptions::default())
            .expect("Stage 2 Steiner backbone");
    let backbone_spec = backbone.apply_to_spec(&seed_spec, &graph);

    let mut sup = spawn_supervisor();

    // Stage 3: Greedy path-bundle fill (with joint benchmark rare jewel scoring).
    // Fill to 65 Set-0 points (realistic level-92 tree size so enough attribute travel nodes exist
    // for Stage 4 to satisfy level-20 Fireball/Ice Nova/Spark requirements across WS1 & WS2).
    let fill_res = greedy_fill(
        &graph,
        &backbone_spec,
        endgame_profile,
        balanced,
        &starter_profiles,
        &keys,
        &mut sup,
        &GreedyFillConfig {
            seed: 42,
            max_bundle_cost: 6,
            max_candidates_per_step: Some(36),
            max_main_points: Some(65),
            ..Default::default()
        },
    )
    .expect("Stage 3 greedy fill");

    assert!(fill_res.tree_validation.legal);
    assert!(
        fill_res.benchmark_jewel_sockets.contains(&32671),
        "Stage 3 should discover and socket Jewel-behind-Notable 32671"
    );
    assert!(
        fill_res.final_metrics.boss_full_dps > fill_res.initial_metrics.boss_full_dps,
        "Stage 3 greedy fill must increase Boss FullDPS ({} -> {})",
        fill_res.initial_metrics.boss_full_dps,
        fill_res.final_metrics.boss_full_dps
    );

    // Stage 4: Generic attribute solver
    let attr_res = solve_attributes(
        &graph,
        &fill_res.spec,
        endgame_profile,
        balanced,
        &keys,
        &mut sup,
        &AttributeSolverConfig::default(),
    )
    .expect("Stage 4 attribute solver");

    assert!(attr_res.tree_validation.legal);
    assert!(
        attr_res.final_deficits.all_requirements_met,
        "Stage 4 must leave 0 attribute deficits across all weapon sets: {:?}",
        attr_res.final_deficits
    );

    // Final Tier C load of complete M5.1 output must have 0 dropped nodes & 0 mismatches.
    let final_xml = buildspec_to_xml(&attr_res.spec, &endgame_ctx).unwrap();
    let load = sup
        .load_xml(&final_xml)
        .expect("final M5.1 pipeline output must load cleanly in PoB2");
    assert!(load.applied_state.dropped_passives.is_empty());
    assert!(load.applied_state.unassigned_attribute_nodes.is_empty());
    assert!(load.applied_state.unequipped_items.is_empty());

    let _ = sup.shutdown();
}
