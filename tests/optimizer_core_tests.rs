use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

use poe2lab::buildspec::{
    AttributeOverrides, BuildSpec, ClaimSource, ConfigValue, GemSpec, ItemSpec, MilestoneContext,
    SkillGroup, UptimeClaim, buildspec_to_xml,
};
use poe2lab::config::WorkspacePaths;
use poe2lab::db::{IndexDb, default_db_path};
use poe2lab::guardrails::{
    GuardrailsFile, MilestonesFile, OutputKeyRegistry, StarterGearProfileFile,
    primary_skill_group_for_ws, run_pass4_survivability,
};
use poe2lab::optimizer::greedy::evaluate_outputs_objective;
use poe2lab::optimizer::{
    AttributeSolverConfig, CandidateTargetKind, GreedyFillConfig, boss_scoring_spec,
    enumerate_candidate_bundles, greedy_fill, measure_clear_primary_none_dps,
    score_candidate_bundles, solve_attributes, solve_attributes_joint,
};
use poe2lab::pob::{AttributeChoice, DeltaNodeAdd, DeltaOverride, OutputScalar, PobSupervisor};
use poe2lab::tree::{
    EngineTreeGrants, PassiveGraph, SteinerError, SteinerOptions, WeaponSetSplitOptions,
    optimize_weapon_set_split, solve_kmb_steiner_subgraph, solve_steiner_backbone, validate_tree,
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
    //    the fixed benchmark rare jewel cleanly (once attribute deficits are resolved, Bug 2)!
    let fill_cfg = GreedyFillConfig {
        seed: 7,
        max_bundle_cost: 6,
        max_candidates_per_step: Some(40),
        max_main_points: Some(backbone.main_point_cost + 14),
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
    let eq_res = greedy_fill(
        &graph,
        &equal_pt_baseline,
        endgame_profile,
        balanced,
        &starter_profiles,
        &keys,
        &mut sup,
        &GreedyFillConfig {
            max_main_points: Some(0),
            ..Default::default()
        },
    )
    .expect("eval equal-point BFS baseline");
    let eq_metrics = eq_res.initial_metrics;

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

#[test]
fn test_f10_m14_steiner_mc_option_replacement_default_variant_and_jewel_preservation() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones.toml");
    let early_maps_ctx = milestones.get("early-maps").unwrap().to_milestone_context();
    let act1_ctx = milestones.get("act1").unwrap().to_milestone_context();

    // 1. Replacing an existing `isMultipleChoiceOption` (37 -> 1718 under parent 34566 Traditions of Combat).
    let mut mc_spec = load_fixture_spec("tests/fixtures/regress/duelist_maa_triset.toml");
    mc_spec
        .tree
        .nodes
        .extend([45394, 30726, 27144, 34566, 37]);
    mc_spec.tree.nodes.sort_unstable();
    mc_spec.tree.nodes.dedup();
    mc_spec.tree.required = vec![11753, 50042, 1718];
    let endgame_ctx = milestones.get("endgame").unwrap().to_milestone_context();
    let mc_bb = solve_steiner_backbone(
        &graph,
        &mc_spec,
        &endgame_ctx,
        &SteinerOptions {
            preserve_existing_ascendancy: true,
            ..Default::default()
        },
    )
    .expect("Steiner must legally replace existing MC option 37 with required 1718");
    let mc_applied = mc_bb.apply_to_spec(&mc_spec, &graph);
    assert!(mc_applied.tree.nodes.contains(&1718));
    assert!(
        !mc_applied.tree.nodes.contains(&37),
        "old non-required MC option 37 under parent 34566 must be evicted when replacing with 1718"
    );
    let mc_grants = EngineTreeGrants::infer_from_tree(&graph, &mc_applied);
    assert!(
        validate_tree(&graph, &mc_applied, &endgame_ctx, &mc_grants).legal,
        "MC replacement backbone must be 100% legal"
    );

    // 2. Defaulted `isMultipleChoiceVariant` node (30726 with empty `variants`) populates
    //    `selected_variants` deterministically before main routing.
    let mut var_spec = load_fixture_spec("tests/fixtures/regress/duelist_maa_triset.toml");
    var_spec.tree.variants.clear();
    var_spec.tree.required = vec![11753, 50042, 30726];
    let var_bb = solve_steiner_backbone(
        &graph,
        &var_spec,
        &early_maps_ctx,
        &SteinerOptions::default(),
    )
    .expect("Steiner with unconfigured multiple-choice variant notable");
    let var_applied = var_bb.apply_to_spec(&var_spec, &graph);
    assert!(
        var_applied.tree.variants.contains_key(&30726),
        "defaulted variant grant for 30726 should be recorded on applied spec"
    );
    let var_grants = EngineTreeGrants::infer_from_tree(&graph, &var_applied);
    assert!(validate_tree(&graph, &var_applied, &early_maps_ctx, &var_grants).legal);

    // 3. Non-required user jewel preservation vs tight-budget omission tracking.
    let mut jewel_fit = load_fixture_spec("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    let endgame_ctx = milestones.get("endgame").unwrap().to_milestone_context();
    jewel_fit.tree.required = vec![34300];
    assert!(jewel_fit.tree.jewels.contains_key(&32671));
    let fit_bb = solve_steiner_backbone(&graph, &jewel_fit, &endgame_ctx, &SteinerOptions::default())
        .expect("Steiner preserving user jewel under full budget");
    assert!(
        fit_bb.preserved_jewel_sockets.contains(&32671),
        "non-required user jewel socket 32671 must be preserved when budget fits"
    );
    let fit_applied = fit_bb.apply_to_spec(&jewel_fit, &graph);
    assert!(fit_applied.tree.jewels.contains_key(&32671));

    // Tight Act 1 budget: level 5 (4 + Q=2 = 6 pts); socket 32671 at >10 pts must be cleanly omitted.
    let mut jewel_tight = jewel_fit;
    jewel_tight.character.level = 5;
    jewel_tight.tree.required = vec![52980];
    jewel_tight.tree.nodes = vec![52980, 32671];
    jewel_tight.tree.weapon_set_1.clear();
    jewel_tight.tree.weapon_set_2.clear();
    let tight_bb =
        solve_steiner_backbone(&graph, &jewel_tight, &act1_ctx, &SteinerOptions::default())
            .expect("Steiner omits unaffordable non-required jewel without crashing");
    assert!(
        tight_bb.omitted_jewel_sockets.contains(&32671),
        "unaffordable user jewel socket 32671 must be recorded in omitted_jewel_sockets"
    );
    let tight_applied = tight_bb.apply_to_spec(&jewel_tight, &graph);
    assert!(
        !tight_applied.tree.jewels.contains_key(&32671),
        "omitted socket must also be removed from tree.jewels so XML stays valid"
    );
}

#[test]
fn test_f10_h19_generic_attribute_travel_scoring_and_h20_dead_frontier_and_h18_minion() {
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

    // -----------------------------------------------------------------------
    // A. H19: Generic attribute travel nodes receive deficit-targeted attributes during scoring
    // -----------------------------------------------------------------------
    let mut attr_spec = load_fixture_spec("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    attr_spec.tree.required = vec![34300, 42151];
    attr_spec.skills.push(SkillGroup {
        role: "utility".to_string(),
        enabled: true,
        sets: vec![1],
        full_dps: false,
        label: Some("DexReqSkill".to_string()),
        slot: None,
        source: None,
        group_count: None,
        main_active_skill: 1,
        gems: vec![GemSpec {
            id: "Metadata/Items/Gems/SkillGemLightningArrow".to_string(),
            level: 20,
            quality: 0,
            enabled: true,
            ..Default::default()
        }],
    });

    let attr_bb =
        solve_steiner_backbone(&graph, &attr_spec, &endgame_ctx, &SteinerOptions::default())
            .expect("Shadow backbone for H19");
    let mut attr_backbone_spec = attr_bb.apply_to_spec(&attr_spec, &graph);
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
    };

    let mut sup = spawn_supervisor();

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

    let grants = EngineTreeGrants::infer_from_tree(&graph, &attr_backbone_spec);
    let candidates = enumerate_candidate_bundles(
        &graph,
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

    let base_metrics = poe2lab::optimizer::ObjectiveMetrics {
        feasible: false,
        barrier_violation: 1.0 + dex_def / 100.0,
        resist_deficit: 0.0,
        max_hit_deficit: 0.0,
        recovery_deficit: 0.0,
        resource_deficit: 1.0 + dex_def / 100.0,
        clear_dps_deficit: 0.0,
        boss_full_dps: keys.optional_f64(&base_eval, "FullDPS").unwrap().unwrap_or(0.0),
        clear_primary_dps: 0.0,
        clear_dps_floor: 0.0,
        total_ehp: keys.require_f64(&base_eval, "TotalEHP").unwrap(),
        phys_max_hit: keys.require_f64(&base_eval, "PhysicalMaximumHitTaken").unwrap(),
        min_elem_max_hit: keys.require_f64(&base_eval, "FireMaximumHitTaken").unwrap(),
        chaos_max_hit: keys.require_f64(&base_eval, "ChaosMaximumHitTaken").unwrap(),
        life: keys.require_f64(&base_eval, "Life").unwrap(),
        energy_shield: keys.require_f64(&base_eval, "EnergyShield").unwrap(),
        spirit_unreserved: keys.require_f64(&base_eval, "SpiritUnreserved").unwrap(),
        mana_unreserved: keys.require_f64(&base_eval, "ManaUnreserved").unwrap(),
        str_deficit: 0.0,
        dex_deficit: dex_def,
        int_deficit: 0.0,
    };

    let (scored_h19, _) = score_candidate_bundles(
        &mut sup,
        &boss_attr,
        balanced,
        floors,
        &keys,
        &base_metrics,
        std::slice::from_ref(attr_bundle),
        None,
        None,
        false,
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

    // -----------------------------------------------------------------------
    // B. H20: Dead-frontier advancement under `max_candidates_per_step = Some(1)`
    //    Shortest bundle Open Mind (59636, 25% Mana Regen) scores Tier 0 on a build with
    //    abundant mana regen; greedy_fill must advance to later chunks and select real DPS!
    // -----------------------------------------------------------------------
    let mut df_spec = load_fixture_spec("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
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
    // Give abundant Mana Regen + low-cost L5 Fireball so mana sustain is 100% covered and
    // Open Mind (59636, +25% Mana Regen) genuinely scores Priority Tier 0 inside `greedy_fill`!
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
    let df_grants = EngineTreeGrants::infer_from_tree(&graph, &df_spec);
    let df_val = validate_tree(&graph, &df_spec, &endgame_ctx, &df_grants);
    assert!(df_val.legal, "df_spec illegal: {:?}", df_val.violations);

    let df_cands = enumerate_candidate_bundles(
        &graph,
        &df_spec,
        &df_grants,
        3,
        10,
        true,
        &BTreeSet::new(),
    );
    let mut shortest_cands = df_cands;
    shortest_cands.sort_by_key(|b| (b.point_cost, b.target_node_id));
    assert!(
        !shortest_cands.is_empty(),
        "expected shortest candidate within 3 hops"
    );
    // Guarantee chunk 0 genuinely scores `priority_tier == 0` so greedy_fill MUST advance to
    // chunk 1+ rather than committing chunk 0 (`H20` regression proof).
    let df_boss = boss_scoring_spec(&df_spec);
    sup.load_xml(&buildspec_to_xml(&df_boss, &endgame_ctx).unwrap())
        .unwrap();
    let df_ws = df_boss.character.weapon_set.clamp(1, 3);
    let df_grp = primary_skill_group_for_ws(&df_boss, df_ws);
    let df_ev = sup.eval(Some(df_ws), Some(df_grp)).unwrap();
    let df_base_metrics = poe2lab::optimizer::ObjectiveMetrics {
        feasible: false,
        barrier_violation: 1.0,
        resist_deficit: 0.0,
        max_hit_deficit: 1.0,
        recovery_deficit: 0.0,
        resource_deficit: 0.0,
        clear_dps_deficit: 0.0,
        boss_full_dps: keys.optional_f64(&df_ev, "FullDPS").unwrap().unwrap_or(0.0),
        clear_primary_dps: 0.0,
        clear_dps_floor: 0.0,
        total_ehp: keys.require_f64(&df_ev, "TotalEHP").unwrap(),
        phys_max_hit: keys.require_f64(&df_ev, "PhysicalMaximumHitTaken").unwrap(),
        min_elem_max_hit: keys.require_f64(&df_ev, "FireMaximumHitTaken").unwrap(),
        chaos_max_hit: keys.require_f64(&df_ev, "ChaosMaximumHitTaken").unwrap(),
        life: keys.require_f64(&df_ev, "Life").unwrap(),
        energy_shield: keys.require_f64(&df_ev, "EnergyShield").unwrap(),
        spirit_unreserved: keys.require_f64(&df_ev, "SpiritUnreserved").unwrap(),
        mana_unreserved: keys.require_f64(&df_ev, "ManaUnreserved").unwrap(),
        str_deficit: 0.0,
        dex_deficit: 0.0,
        int_deficit: 0.0,
    };
    let (chunk0_scored, _) = score_candidate_bundles(
        &mut sup,
        &df_boss,
        balanced,
        floors,
        &keys,
        &df_base_metrics,
        std::slice::from_ref(&shortest_cands[0]),
        None,
        None,
        false,
    )
    .unwrap();
    assert_eq!(
        chunk0_scored[0].priority_tier, 0,
        "test setup invariant: chunk 0 candidate {:?} must score priority_tier == 0 (got dps={}, ehp={}, barrier={})",
        chunk0_scored[0].bundle.target_name,
        chunk0_scored[0].dps_gain_per_point,
        chunk0_scored[0].ehp_gain_per_point,
        chunk0_scored[0].barrier_reduction_per_point
    );

    let df_fill = greedy_fill(
        &graph,
        &df_spec,
        endgame_profile,
        balanced,
        &starter_profiles,
        &keys,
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
        df_fill.steps[0].target_node_id,
        shortest_cands[0].target_node_id,
        "H20: step 1 must advance past zero-scoring chunk 0 candidate {} ({})",
        shortest_cands[0].target_node_id,
        shortest_cands[0].target_name
    );
    assert!(
        df_fill.final_metrics.boss_full_dps > df_fill.initial_metrics.boss_full_dps
            || df_fill.final_metrics.barrier_violation + 1e-9 < df_fill.initial_metrics.barrier_violation
            || df_fill.final_metrics.total_ehp > df_fill.initial_metrics.total_ehp,
        "H20: advancing past zero-scoring frontier must improve objective (init={:?}, final={:?}, steps={:?})",
        df_fill.initial_metrics,
        df_fill.final_metrics,
        df_fill.steps
    );

    // -----------------------------------------------------------------------
    // C. H18: Minion outputs DPS fallback in `greedy_fill` when player CombinedDPS == 0
    // -----------------------------------------------------------------------
    let mut minion_spec = df_spec;
    minion_spec.character.class = "Witch".to_string();
    minion_spec.skills = vec![SkillGroup {
        role: "boss".to_string(),
        enabled: true,
        sets: vec![1],
        full_dps: true,
        label: Some("Skeletal Sniper".to_string()),
        slot: None,
        source: None,
        group_count: Some(2),
        main_active_skill: 1,
        gems: vec![GemSpec {
            id: "Metadata/Items/Gems/SkillGemSkeletalSniper".to_string(),
            level: 18,
            quality: 0,
            enabled: true,
            ..Default::default()
        }],
    }];
    minion_spec.items.retain(|it| {
        !matches!(
            it.slot.as_deref(),
            Some("Weapon 1" | "Weapon 1 Swap" | "Weapon 2 Swap")
        )
    });
    minion_spec.items.push(ItemSpec {
        key: "sceptre-1".to_string(),
        slot: Some("Weapon 1".to_string()),
        raw: "Rarity: RARE\nOmen Sceptre\nRattling Sceptre\nQuality: 20\nImplicits: 1\nGrants Skill: Level 10 Skeletal Warrior\n+80 to Spirit\n40% increased Spirit\n+60 to maximum Life\nAllies in your Presence deal 25% increased Damage\n".to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
    });
    minion_spec.tree.nodes = vec![44871, 56216, 9485];

    let minion_fill = greedy_fill(
        &graph,
        &minion_spec,
        endgame_profile,
        balanced,
        &starter_profiles,
        &keys,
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

    let _ = sup.shutdown();
}

#[test]
fn test_f10_c12_stage5_resist_cap_preservation_3ws_dualsplit_and_joint_attrs() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output_keys.json");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones.toml");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails.toml");
    let balanced = guardrails.get("balanced").unwrap();
    let endgame_profile = milestones.get("endgame").unwrap();
    let endgame_ctx = endgame_profile.to_milestone_context();

    let mut sup = spawn_supervisor();

    // -----------------------------------------------------------------------
    // A. C12: Stage 5 must NEVER evict a Set 0 resistance node when doing so
    //    breaks Pass 4 Cold/Elemental resist caps on ANY active weapon set!
    // -----------------------------------------------------------------------
    let mut resist_spec = load_fixture_spec("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    if let Some(wand2) = resist_spec.items.iter_mut().find(|it| it.key == "wand-ws2") {
        wand2.raw.push_str("+24 to Intelligence\n");
    }
    if let Some(focus2) = resist_spec.items.iter_mut().find(|it| it.key == "focus-ws2") {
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
    resist_spec.tree.attributes.str.retain(|id| attr_pre.contains(id));
    resist_spec.tree.attributes.dex.retain(|id| attr_pre.contains(id));
    resist_spec.tree.attributes.int.retain(|id| attr_pre.contains(id));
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
            r2.raw.push_str(&format!("+{add_needed}% to Cold Resistance\n"));
        }
    }
    // Check both weapon sets are at exact cap (e.g. 76%, ~0-1% overcap) before running Stage 5!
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

    let ws_c12 = optimize_weapon_set_split(
        &paths,
        &mut sup,
        &graph,
        &keys,
        &milestones,
        &guardrails,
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

    // -----------------------------------------------------------------------
    // B. M14: 3-WS Duelist Stage 5 split (`active_sets.len() == 3`, generalizing DualSplit!)
    // -----------------------------------------------------------------------
    let duelist = load_fixture_spec("tests/fixtures/regress/duelist_maa_triset.toml");
    let duelist_ws = optimize_weapon_set_split(
        &paths,
        &mut sup,
        &graph,
        &keys,
        &milestones,
        &guardrails,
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

    // -----------------------------------------------------------------------
    // C. M14: Joint target + starter attribute reconciliation (`solve_attributes_joint`)
    // -----------------------------------------------------------------------
    let early_maps = milestones.get("early-maps").unwrap();
    let mut joint_seed = duelist;
    if let Some(amulet) = joint_seed.items.iter_mut().find(|it| it.key == "amulet") {
        amulet.raw = amulet
            .raw
            .replace("+22 to all Attributes", "+40 to all Attributes");
    }
    let solved_target = solve_attributes(
        &graph,
        &joint_seed,
        early_maps,
        balanced,
        &keys,
        &mut sup,
        &AttributeSolverConfig::default(),
    )
    .expect("baseline solve_attributes for M14 joint test");
    let joint_target = solved_target.spec;

    let mut joint_starter = joint_target.clone();
    if let Some(q) = joint_starter.items.iter_mut().find(|it| it.key == "quiver-ws1") {
        q.raw = q.raw.replace("+22 to Dexterity\n", "");
    }
    let joint_res = solve_attributes_joint(
        &graph,
        &joint_target,
        &joint_starter,
        early_maps,
        balanced,
        &keys,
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

    let _ = sup.shutdown();
}

#[test]
fn test_m7_bug1_and_bug2_objective_matches_pass4_recovery_and_ci_life_cost() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let db = IndexDb::open_readonly(&default_db_path(&paths)).expect("open poe2.db");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output_keys.json");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones.toml");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails.toml");
    let balanced = guardrails.get("balanced").unwrap();
    let endgame_floors = balanced.survivability_for_milestone("endgame").unwrap();
    let endgame_ctx = milestones.get("endgame").unwrap().to_milestone_context();

    let mut spec = load_fixture_spec("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    spec.objective.clear_dps_floor = 0.0;
    let mut sup = spawn_supervisor();
    sup.load_xml(&buildspec_to_xml(&spec, &endgame_ctx).unwrap())
        .unwrap();
    let base_eval = sup.eval(Some(1), Some(1)).unwrap();
    let _ = sup.shutdown();

    // Common capped/healthy baseline overrides so only the tested deficit isolates cleanly.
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
        healthy.outputs.insert(k.to_string(), OutputScalar::Number(v));
    }

    // 1. Bug 2A: Delayed ES recharge alone (>=15% of ES) must NOT satisfy recovery_deficit.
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
    delayed_only
        .outputs
        .insert("EnergyShieldRecharge".to_string(), OutputScalar::Number(1260.6));
    delayed_only
        .outputs
        .insert("LifeRegenRecovery".to_string(), OutputScalar::Number(0.0));
    delayed_only.outputs.insert(
        "EnergyShieldRegenRecovery".to_string(),
        OutputScalar::Number(0.0),
    );
    let p4_delayed =
        run_pass4_survivability(&spec, endgame_floors, &keys, &delayed_only, &graph, &db).unwrap();
    let obj_delayed = evaluate_outputs_objective(
        &spec,
        balanced,
        endgame_floors,
        &keys,
        &delayed_only.outputs,
        &delayed_only.non_finite_outputs,
        None,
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

    // 2. Bug 2B: Negative Life regen masked by positive ES regen must fail BOTH Pass 4 and objective.
    let mut life_degen = healthy.clone();
    life_degen
        .outputs
        .insert("LifeRegenRecovery".to_string(), OutputScalar::Number(-120.0));
    life_degen.outputs.insert(
        "EnergyShieldRegenRecovery".to_string(),
        OutputScalar::Number(1500.0),
    );
    let p4_degen =
        run_pass4_survivability(&spec, endgame_floors, &keys, &life_degen, &graph, &db).unwrap();
    let obj_degen = evaluate_outputs_objective(
        &spec,
        balanced,
        endgame_floors,
        &keys,
        &life_degen.outputs,
        &life_degen.non_finite_outputs,
        None,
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

    // 3. Bug 2C: Genuine continuous ES regen >= 15% of ES satisfies BOTH Pass 4 and objective.
    let mut cont_ci = delayed_only.clone();
    cont_ci
        .outputs
        .insert("EnergyShield".to_string(), OutputScalar::Number(8000.0));
    cont_ci.outputs.insert(
        "EnergyShieldRegenRecovery".to_string(),
        OutputScalar::Number(1400.0),
    );
    let p4_cont =
        run_pass4_survivability(&spec, endgame_floors, &keys, &cont_ci, &graph, &db).unwrap();
    let obj_cont = evaluate_outputs_objective(
        &spec,
        balanced,
        endgame_floors,
        &keys,
        &cont_ci.outputs,
        &cont_ci.non_finite_outputs,
        None,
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

    // 4. Bug 1A: CI + LifePerSecondCost > 0 triggers strong hard barrier even with a life claim.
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
        &keys,
        &ci_life_cost.outputs,
        &ci_life_cost.non_finite_outputs,
        None,
        None,
        false,
    )
    .unwrap();
    assert!(
        obj_ci_cost.resource_deficit >= 10.0 && !obj_ci_cost.feasible,
        "Bug 1: CI + LifePerSecondCost > 0 must trigger strong resource_deficit >= 10.0, got {:?}",
        obj_ci_cost
    );

    // 5. Bug 1B: Non-CI + LifePerSecondCost > life_regen+leech without claim penalizes resource_deficit.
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
        &keys,
        &non_ci_life_cost.outputs,
        &non_ci_life_cost.non_finite_outputs,
        None,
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

    // Build a clean legal Lv 92 Witch CI spellcaster whose backbone reaches node 1433
    // (immediately adjacent to 48530 `8% of Spell Mana Cost Converted to Life Cost` -> 39130 -> 14294 `Sacrificial Blood`).
    let mut ci_seed = load_fixture_spec("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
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
    ci_seed.skills = vec![SkillGroup {
        role: "boss".to_string(),
        enabled: true,
        sets: vec![1],
        full_dps: true,
        label: Some("Fireball".to_string()),
        slot: None,
        source: None,
        group_count: None,
        main_active_skill: 1,
        gems: vec![
            GemSpec {
                id: "Metadata/Items/Gem/SkillGemFireball".to_string(),
                level: 20,
                quality: 20,
                enabled: true,
                ..Default::default()
            },
            GemSpec {
                id: "Metadata/Items/Gems/SupportGemControlledDestruction".to_string(),
                level: 1,
                quality: 0,
                enabled: true,
                ..Default::default()
            },
            GemSpec {
                id: "Metadata/Items/Gems/SupportGemElementalFocus".to_string(),
                level: 1,
                quality: 0,
                enabled: true,
                ..Default::default()
            },
        ],
    }];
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

    let bb = solve_steiner_backbone(&graph, &ci_seed, &endgame_ctx, &SteinerOptions::default())
        .expect("Witch CI + 1433 Steiner backbone");
    let bb_spec = bb.apply_to_spec(&ci_seed, &graph);
    assert!(bb_spec.tree.nodes.contains(&56349));
    assert!(bb_spec.tree.nodes.contains(&1433));

    // Verify 14294 (via 48530) is indeed a reachable candidate within 6 hops from the backbone!
    let grants = EngineTreeGrants::infer_from_tree(&graph, &bb_spec);
    let cands = enumerate_candidate_bundles(&graph, &bb_spec, &grants, 6, 20, true, &BTreeSet::new());
    let sacrificial = cands
        .iter()
        .find(|b| b.target_node_id == 14294)
        .expect("Sacrificial Blood (14294) via 48530 must be reachable from 1433 within 6 hops");
    assert!(
        sacrificial.nodes.contains(&48530),
        "path to 14294 must traverse life-cost conversion node 48530: {:?}",
        sacrificial.nodes
    );

    let mut sup = spawn_supervisor();
    let fill_res = greedy_fill(
        &graph,
        &bb_spec,
        endgame_profile,
        balanced,
        &starter_profiles,
        &keys,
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

    let _ = sup.shutdown();
}
