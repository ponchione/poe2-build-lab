mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use poe2lab::buildspec::{
    AttributeOverrides, BuildSpec, ItemSpec, MilestoneContext, buildspec_to_xml,
};
use poe2lab::config::WorkspacePaths;
use poe2lab::tree::{
    CheckTreeCliReport, EngineTreeGrants, PassiveGraph, ViolationCode, check_tree, validate_tree,
};
use serde::Deserialize;
use tempfile::tempdir;

use common::empty_spec;

/// Deterministic 64-bit SplitMix64 PRNG (zero external dependencies) for seeded fuzz tests.
#[derive(Debug, Clone)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn gen_range(&mut self, upper: usize) -> usize {
        assert!(upper > 0);
        (self.next_u64() as usize) % upper
    }
}

/// Shortest path on the main passive tree from `class_start` to `target` avoiding ascendancy,
/// mastery, blighted, blank, foreign start, and optionally gated nodes.
fn shortest_main_path(
    graph: &PassiveGraph,
    class_start: u32,
    target: u32,
    allow_gated: bool,
) -> Option<Vec<u32>> {
    common::bfs_node_path(graph, class_start, target, false, |_, n| {
        !(n.is_unallocatable() || n.is_blighted || n.is_start_node() || n.ascendancy_id.is_some())
            && (allow_gated
                || (n.unlock_constraint_nodes.is_empty() && n.variant_requirement.is_none()))
    })
}

/// Shortest path inside an ascendancy subgraph from `asc_start` to `target`.
fn shortest_asc_path(graph: &PassiveGraph, asc_id: &str, target: u32) -> Option<Vec<u32>> {
    let asc = graph.ascendancy(asc_id)?;
    common::bfs_node_path(graph, asc.start_node_id, target, false, |_, n| {
        !(n.is_unallocatable() || n.is_blighted || n.is_ascendancy_start)
            && graph.node_belongs_to_ascendancy(n, asc)
    })
}

/// Assign deterministic attributes (rotating Str/Dex/Int) to every allocated generic attribute node.
fn assign_all_generic_attributes(graph: &PassiveGraph, spec: &mut BuildSpec) {
    let mut all_ids: BTreeSet<u32> = BTreeSet::new();
    all_ids.extend(&spec.tree.nodes);
    all_ids.extend(&spec.tree.weapon_set_1);
    all_ids.extend(&spec.tree.weapon_set_2);
    all_ids.extend(&spec.tree.weapon_set_3);

    spec.tree.attributes = AttributeOverrides::default();
    for (idx, nid) in all_ids.into_iter().enumerate() {
        if graph.node(nid).is_some_and(|n| n.is_generic_attribute) {
            match idx % 3 {
                0 => spec.tree.attributes.str.push(nid),
                1 => spec.tree.attributes.dex.push(nid),
                _ => spec.tree.attributes.int.push(nid),
            }
        }
    }
}

/// Assign first valid variant effect to every allocated variant node lacking an explicit selection.
fn assign_missing_variants(graph: &PassiveGraph, spec: &mut BuildSpec) {
    let all_ids: Vec<u32> = spec.tree.nodes.clone();
    for nid in all_ids {
        if let Some(n) = graph.node(nid)
            && n.is_multiple_choice_variant
            && !spec.tree.variants.contains_key(&nid)
            && let Some(first) = n.variant_effects.first()
        {
            spec.tree.variants.insert(nid, first.effect_id);
        }
    }
}

#[derive(Debug, Deserialize)]
struct PobGraphDump {
    nodes: Vec<u32>,
    edges: Vec<[u32; 2]>,
    only_image_count: usize,
}

#[test]
fn m3_1_graph_invariant_exact_match_with_pob2_spec_linked() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let stats = graph.stats();

    assert_eq!(graph.node_count(), 5_459, "exact 5,459 real passive nodes");
    assert_eq!(
        graph.edge_count(),
        5_720,
        "exact 5,720 cleaned symmetric edges"
    );
    assert_eq!(
        stats.playable_classes, 10,
        "10 playable classes (Marauder/Templar excluded)"
    );
    assert_eq!(
        stats.named_ascendancies, 27,
        "27 named ascendancies (including Witch3b)"
    );
    assert_eq!(stats.notables, 1_328);
    assert_eq!(stats.keystones, 38);
    assert_eq!(stats.jewel_sockets, 67);
    assert_eq!(stats.masteries, 436);
    assert_eq!(stats.generic_attributes, 305);
    assert_eq!(stats.blighted, 23);
    assert_eq!(stats.free_nodes, 29);
    assert_eq!(stats.variant_nodes, 21);
    assert_eq!(stats.multiple_choice_parents, 2);
    assert_eq!(stats.multiple_choice_options, 5);
    assert_eq!(
        stats.unlock_constraint_nodes + stats.variant_requirement_nodes,
        225,
        "213 node unlockConstraints + 12 variant-effect requirements == 225"
    );
    assert_eq!(stats.blank_placeholders, 4);

    assert!(graph.class("Marauder").is_none());
    assert!(graph.class("Templar").is_none());
    assert!(graph.ascendancy("Shadow3").is_none());
    assert!(graph.ascendancy("Duelist3").is_none());
    assert!(graph.ascendancy("Ranger2").is_none());
    assert!(graph.ascendancy("Druid3").is_none());
    assert!(graph.ascendancy("Witch3b").is_some());

    assert!(
        !graph.neighbors(35653).contains(&35653),
        "self-loop on node 35653 must be dropped"
    );
    for node in graph.nodes() {
        let id = node.skill_id;
        if node.is_mastery {
            assert!(
                graph.neighbors(id).is_empty(),
                "mastery node {id} must have 0 edges"
            );
        }
        if node.is_blighted {
            assert!(
                graph.neighbors(id).is_empty(),
                "blighted node {id} must have 0 edges"
            );
        }
    }

    let lua_probe = r#"
local orig_print = print
print = function() end
dofile("HeadlessWrapper.lua")
print = orig_print

local spec = build.spec
local nodes = {}
local edges = {}
local seen = {}
local only_image = 0

for id, node in pairs(spec.nodes) do
    if type(id) == "number" then
        nodes[#nodes + 1] = id
        if node.type == "OnlyImage" then
            only_image = only_image + 1
        end
        for _, other in ipairs(node.linked or {}) do
            if other and type(other.id) == "number" then
                local a, b = id, other.id
                if a > b then a, b = b, a end
                local key = a .. ":" .. b
                if not seen[key] then
                    seen[key] = true
                    edges[#edges + 1] = { a, b }
                end
            end
        end
    end
end
table.sort(nodes)
local dkjson = require("dkjson")
print(dkjson.encode({ nodes = nodes, edges = edges, only_image_count = only_image }))
"#;

    let out = common::run_luajit_probe(&paths, lua_probe, &[]);
    assert!(
        out.status.success(),
        "LuaJIT PoB2 graph probe failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    let pob: PobGraphDump =
        serde_json::from_slice(&out.stdout).expect("parse PoB2 graph dump JSON");

    let pob_nodes: BTreeSet<u32> = pob.nodes.into_iter().collect();
    let rust_nodes: BTreeSet<u32> = graph.nodes().iter().map(|n| n.skill_id).collect();
    assert_eq!(pob_nodes.len(), 5_459);
    assert_eq!(pob.only_image_count, 436);
    assert_eq!(
        rust_nodes, pob_nodes,
        "PassiveGraph node IDs must match PoB2 spec.nodes 1:1"
    );

    let pob_edges: BTreeSet<(u32, u32)> = pob.edges.into_iter().map(|[a, b]| (a, b)).collect();
    let rust_edges: BTreeSet<(u32, u32)> = graph.edges().iter().copied().collect();
    assert_eq!(pob_edges.len(), 5_720);
    assert_eq!(
        rust_edges, pob_edges,
        "PassiveGraph undirected edges must match PoB2 spec.nodes[*].linked 1:1"
    );
}

#[test]
fn m3_1_override_pairs_replace_content_without_changing_edges() {
    let graph = common::shared_graph();

    assert_eq!(graph.class("Shadow").unwrap().override_pairs.len(), 35);
    assert_eq!(graph.class("Duelist").unwrap().override_pairs.len(), 30);
    assert_eq!(graph.class("Witch").unwrap().override_pairs.len(), 23);
    assert_eq!(
        graph.ascendancy("Witch3b").unwrap().override_pairs.len(),
        13
    );

    let abyssal = graph
        .apply_overrides("Witch", Some("Witch3b"))
        .expect("apply Witch + Witch3b overrides");
    assert_eq!(abyssal.node_count(), graph.node_count());
    assert_eq!(
        abyssal.edges(),
        graph.edges(),
        "overridePairs must never change graph edges"
    );
    assert_eq!(graph.node(4739).unwrap().name, "Spell Damage");
    assert_eq!(abyssal.node(4739).unwrap().name, "Spell and Minion Damage");
    assert_eq!(abyssal.neighbors(4739), graph.neighbors(4739));
    assert_eq!(graph.node(23352).unwrap().name, "Rupture the Soul");
    assert_eq!(abyssal.node(23352).unwrap().name, "Rupture the Flesh");
    assert_eq!(abyssal.neighbors(23352), graph.neighbors(23352));

    let duelist_resolved = graph
        .resolve_node_ref(59915, Some("Duelist"), Some("Duelist1"))
        .expect("resolve 59915 for Duelist");
    assert_eq!(graph.node(59915).unwrap().name, "Projectile Damage");
    assert_eq!(duelist_resolved.name, "Attack Damage");

    let merc_notable = graph
        .resolve_node_ref(44836, Some("Mercenary"), None)
        .expect("resolve 44836 for Mercenary");
    assert!(
        merc_notable.is_notable,
        "sparse skillOverride omitting isNotable must retain base notable flag"
    );
}

#[test]
fn m3_1_shadow_and_triset_duelist_fixtures_pass_validator_and_cli() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();

    let shadow_toml = common::fixture_path("regress/shadow_infiltrator_endgame.toml");
    let shadow_spec = BuildSpec::from_file(&shadow_toml).expect("load shadow fixture");
    let shadow_ms = MilestoneContext::for_milestone(&shadow_spec.meta.milestone).unwrap();
    let shadow_grants = EngineTreeGrants::infer_from_tree(graph, &shadow_spec);
    assert_eq!(shadow_grants.extra_points, 0);
    assert_eq!(shadow_grants.passive_points_to_weapon_set_points, 0);
    assert!(!shadow_grants.additional_weapon_set);

    let shadow_report = validate_tree(graph, &shadow_spec, &shadow_ms, &shadow_grants);
    assert!(
        shadow_report.legal,
        "Shadow fixture must be legal; violations: {:?}",
        shadow_report.violations
    );
    assert_eq!(shadow_report.budget.main_set0_used, 86);
    assert_eq!(shadow_report.budget.weapon_set_1_used, 4);
    assert_eq!(shadow_report.budget.weapon_set_2_used, 4);
    assert_eq!(shadow_report.budget.weapon_set_3_used, 0);
    assert_eq!(shadow_report.budget.ascendancy_points_used, 8);
    assert_eq!(shadow_report.budget.free_nodes_allocated, 9);

    let mut bad_quest_ws = shadow_spec.clone();
    bad_quest_ws.tree.nodes.retain(|&id| id != 34570);
    bad_quest_ws.tree.weapon_set_1.push(34570);
    let bad_quest_rep = validate_tree(graph, &bad_quest_ws, &shadow_ms, &shadow_grants);
    assert!(!bad_quest_rep.legal);
    assert!(
        bad_quest_rep
            .violations
            .iter()
            .any(|v| v.code == ViolationCode::GlobalNodeInWeaponSet && v.node_ids == vec![34570])
    );

    let duelist_toml = common::fixture_path("regress/duelist_maa_triset.toml");
    let duelist_spec = BuildSpec::from_file(&duelist_toml).expect("load duelist fixture");
    let duelist_ms = MilestoneContext::for_milestone(&duelist_spec.meta.milestone).unwrap();
    let duelist_grants = EngineTreeGrants::infer_from_tree(graph, &duelist_spec);
    assert_eq!(
        duelist_grants.extra_points, 1,
        "34463 grants +1 passive point"
    );
    assert_eq!(
        duelist_grants.passive_points_to_weapon_set_points, 6,
        "50042 converts 6 passive points to WS points"
    );
    assert!(
        duelist_grants.additional_weapon_set,
        "50042 grants AdditionalWeaponSet"
    );

    let duelist_report = validate_tree(graph, &duelist_spec, &duelist_ms, &duelist_grants);
    assert!(
        duelist_report.legal,
        "3-weapon-set Duelist fixture must be legal; violations: {:?}",
        duelist_report.violations
    );
    assert_eq!(duelist_report.budget.main_set0_used, 64);
    assert_eq!(duelist_report.budget.weapon_set_1_used, 5);
    assert_eq!(duelist_report.budget.weapon_set_2_used, 5);
    assert_eq!(duelist_report.budget.weapon_set_3_used, 5);
    assert_eq!(duelist_report.budget.ascendancy_points_used, 4);
    assert_eq!(duelist_report.budget.weapon_set_cap, 30);

    for (path, expected_ws3) in [(&shadow_toml, 0u64), (&duelist_toml, 5u64)] {
        let parsed = common::run_cli_json(&paths.root, &["check-tree", path.to_str().unwrap()]);
        assert_eq!(parsed["legal"], true);
        assert_eq!(parsed["violations"].as_array().unwrap().len(), 0);
        assert_eq!(parsed["budget"]["weapon_set_3_used"], expected_ws3);
    }

    let act1_json = common::run_cli_json_failing(
        &paths.root,
        &[
            "check-tree",
            shadow_toml.to_str().unwrap(),
            "--milestone",
            "act1",
        ],
    );
    assert_eq!(act1_json["legal"], false);
    assert_eq!(act1_json["milestone"], "act1");
    let codes: Vec<&str> = act1_json["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["code"].as_str())
        .collect();
    assert!(
        codes.contains(&"ASCENDANCY_POINTS_OVERSPENT"),
        "expected ASCENDANCY_POINTS_OVERSPENT at act1, got {codes:?}"
    );
}

#[test]
fn m3_1_planted_faults_rejected_with_specific_codes() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let endgame = MilestoneContext::for_milestone("endgame").unwrap();
    let act1 = MilestoneContext::for_milestone("act1").unwrap();

    let base_shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    let base_duelist = common::load_fixture_spec("regress/duelist_maa_triset.toml");

    {
        let mut spec = base_shadow.clone();
        spec.tree.nodes.push(3936);
        let grants = EngineTreeGrants::infer_from_tree(graph, &spec);
        let rep = validate_tree(graph, &spec, &endgame, &grants);
        assert!(!rep.legal);
        assert!(
            rep.violations.iter().any(|v| v.rule == 1
                && v.code == ViolationCode::DisconnectedNode
                && v.node_ids.contains(&3936)),
            "expected DISCONNECTED_NODE for 3936, got {:?}",
            rep.violations
        );
    }

    {
        let mut spec = empty_spec("Duelist", "Duelist1", 80, "endgame");
        spec.tree.nodes.push(50042);
        let grants = EngineTreeGrants::infer_from_tree(graph, &spec);
        assert!(
            !grants.additional_weapon_set,
            "disconnected 50042 must not grant AdditionalWeaponSet"
        );
        let rep = validate_tree(graph, &spec, &endgame, &grants);
        assert!(!rep.legal);
        assert!(
            rep.violations.iter().any(|v| v.rule == 1
                && v.code == ViolationCode::DisconnectedNode
                && v.node_ids.contains(&50042)),
            "expected DISCONNECTED_NODE for ascendancy node 50042, got {:?}",
            rep.violations
        );
    }

    {
        let mut spec = empty_spec("Shadow", "Shadow2", 80, "endgame");
        let ws1_node = 10364u32;
        let ws2_node = graph
            .neighbors(ws1_node)
            .iter()
            .copied()
            .find(|&n| {
                n != 44683
                    && !graph.neighbors(44683).contains(&n)
                    && graph
                        .node(n)
                        .is_some_and(|nd| !nd.is_global_only() && !nd.is_unallocatable())
            })
            .expect("find WS2 node behind 10364");
        spec.tree.weapon_set_1.push(ws1_node);
        spec.tree.weapon_set_2.push(ws2_node);
        assign_all_generic_attributes(graph, &mut spec);
        let grants = EngineTreeGrants::infer_from_tree(graph, &spec);
        let rep = validate_tree(graph, &spec, &endgame, &grants);
        assert!(!rep.legal);
        assert!(
            rep.violations.iter().any(|v| v.rule == 1
                && v.code == ViolationCode::WeaponSetPathViolation
                && v.node_ids.contains(&ws2_node)),
            "expected WEAPON_SET_PATH_VIOLATION for Set 2 node {ws2_node} behind Set 1 node, got {:?}",
            rep.violations
        );
    }

    {
        let mut spec = empty_spec("Shadow", "Shadow2", 80, "endgame");
        let ws1_node = 10364u32;
        let set0_behind = graph
            .neighbors(ws1_node)
            .iter()
            .copied()
            .find(|&n| {
                n != 44683
                    && !graph.neighbors(44683).contains(&n)
                    && graph
                        .node(n)
                        .is_some_and(|nd| !nd.is_global_only() && !nd.is_unallocatable())
            })
            .expect("find Set 0 node behind 10364");
        spec.tree.weapon_set_1.push(ws1_node);
        spec.tree.nodes.push(set0_behind);
        assign_all_generic_attributes(graph, &mut spec);
        let grants = EngineTreeGrants::infer_from_tree(graph, &spec);
        let rep = validate_tree(graph, &spec, &endgame, &grants);
        assert!(!rep.legal);
        assert!(
            rep.violations.iter().any(|v| v.rule == 1
                && v.code == ViolationCode::WeaponSetPathViolation
                && v.node_ids.contains(&set0_behind)),
            "expected WEAPON_SET_PATH_VIOLATION for Set 0 node {set0_behind} behind Set 1, got {:?}",
            rep.violations
        );
    }

    {
        let mut spec = base_shadow.clone();
        spec.tree.nodes.retain(|&id| id != 32671);
        spec.tree.weapon_set_1.push(32671);
        let grants = EngineTreeGrants::infer_from_tree(graph, &spec);
        let rep = validate_tree(graph, &spec, &endgame, &grants);
        assert!(!rep.legal);
        assert!(
            rep.violations.iter().any(|v| v.rule == 2
                && v.code == ViolationCode::GlobalNodeInWeaponSet
                && v.node_ids.contains(&32671)),
            "expected GLOBAL_NODE_IN_WEAPON_SET for jewel socket 32671, got {:?}",
            rep.violations
        );

        let ks_id = graph
            .nodes()
            .iter()
            .filter(|n| n.is_keystone && !n.is_blighted)
            .filter_map(|n| {
                shortest_main_path(graph, 44683, n.skill_id, false).map(|p| (n.skill_id, p))
            })
            .min_by_key(|(_, p)| p.len())
            .expect("find reachable keystone");
        let mut ks_spec = empty_spec("Shadow", "", 92, "endgame");
        for &nid in &ks_id.1 {
            if nid == ks_id.0 {
                ks_spec.tree.weapon_set_1.push(nid);
            } else {
                ks_spec.tree.nodes.push(nid);
            }
        }
        assign_all_generic_attributes(graph, &mut ks_spec);
        let rep_ks = validate_tree(graph, &ks_spec, &endgame, &EngineTreeGrants::default());
        assert!(!rep_ks.legal);
        assert!(
            rep_ks.violations.iter().any(|v| v.rule == 2
                && v.code == ViolationCode::GlobalNodeInWeaponSet
                && v.node_ids.contains(&ks_id.0)),
            "expected GLOBAL_NODE_IN_WEAPON_SET for keystone {}, got {:?}",
            ks_id.0,
            rep_ks.violations
        );

        let mut asc_ws_spec = empty_spec("Shadow", "Shadow2", 80, "endgame");
        asc_ws_spec.tree.weapon_set_2.push(30803);
        let rep_asc = validate_tree(graph, &asc_ws_spec, &endgame, &EngineTreeGrants::default());
        assert!(!rep_asc.legal);
        assert!(
            rep_asc.violations.iter().any(|v| v.rule == 2
                && v.code == ViolationCode::GlobalNodeInWeaponSet
                && v.node_ids.contains(&30803)),
            "expected GLOBAL_NODE_IN_WEAPON_SET for ascendancy node 30803, got {:?}",
            rep_asc.violations
        );
    }

    {
        let mut spec = base_shadow.clone();
        spec.character.level = 50;
        let grants = EngineTreeGrants::infer_from_tree(graph, &spec);
        let rep = validate_tree(graph, &spec, &endgame, &grants);
        assert!(!rep.legal);
        assert!(
            rep.has_code(ViolationCode::PassivePointsOverspent),
            "expected PASSIVE_POINTS_OVERSPENT, got {:?}",
            rep.violations
        );

        let mut ws_over = empty_spec("Shadow", "", 30, "act1");
        let mut cur = 44683u32;
        let mut used = BTreeSet::from([cur]);
        for _ in 0..5 {
            let next = graph
                .neighbors(cur)
                .iter()
                .copied()
                .find(|&n| {
                    !used.contains(&n)
                        && graph.node(n).is_some_and(|nd| {
                            !nd.is_global_only()
                                && !nd.is_unallocatable()
                                && !nd.is_blighted
                                && nd.unlock_constraint_nodes.is_empty()
                        })
                })
                .expect("extend WS1 chain");
            ws_over.tree.weapon_set_1.push(next);
            used.insert(next);
            cur = next;
        }
        assign_all_generic_attributes(graph, &mut ws_over);
        let rep_ws = validate_tree(graph, &ws_over, &act1, &EngineTreeGrants::default());
        assert!(!rep_ws.legal);
        assert!(
            rep_ws.has_code(ViolationCode::WeaponSetPointsOverspent),
            "expected WEAPON_SET_POINTS_OVERSPENT (5 > Q=4), got {:?}",
            rep_ws.violations
        );

        let mut strict_spec = base_shadow.clone();
        strict_spec.character.level = 80;
        let grants_strict =
            EngineTreeGrants::infer_from_tree_with_strict(graph, &strict_spec, true);
        let rep_strict = validate_tree(graph, &strict_spec, &endgame, &grants_strict);
        assert!(!rep_strict.legal);
        assert!(
            rep_strict.has_code(ViolationCode::StrictWsPoolOverspent),
            "expected STRICT_WS_POOL_OVERSPENT, got {:?}",
            rep_strict.violations
        );
        assert!(
            !rep_strict.has_code(ViolationCode::PassivePointsOverspent),
            "total 90 <= 103 should NOT trigger PassivePointsOverspent"
        );

        let grants_relaxed =
            EngineTreeGrants::infer_from_tree_with_strict(graph, &strict_spec, false);
        let rep_relaxed = validate_tree(graph, &strict_spec, &endgame, &grants_relaxed);
        assert!(
            rep_relaxed.legal,
            "with strict_ws_pool = false, m=86, w=4 at level 80 should be legal; got {:?}",
            rep_relaxed.violations
        );
    }

    {
        let mut spec = base_shadow.clone();
        let moved = spec.tree.weapon_set_2.pop().unwrap();
        spec.tree.weapon_set_3.push(moved);
        spec.tree.weapon_set_3.clear();
        let adj_ws3 = graph.neighbors(44683).iter().copied().find(|&n| {
            !spec.tree.nodes.contains(&n)
                && !spec.tree.weapon_set_1.contains(&n)
                && !spec.tree.weapon_set_2.contains(&n)
                && graph
                    .node(n)
                    .is_some_and(|nd| !nd.is_global_only() && !nd.is_unallocatable())
        });
        let ws3_candidate = adj_ws3.unwrap_or_else(|| spec.tree.weapon_set_1.remove(0));
        spec.tree.weapon_set_3.push(ws3_candidate);
        let grants = EngineTreeGrants::infer_from_tree(graph, &spec);
        assert!(!grants.additional_weapon_set);
        let rep = validate_tree(graph, &spec, &endgame, &grants);
        assert!(!rep.legal);
        assert!(
            rep.violations.iter().any(|v| v.rule == 4
                && v.code == ViolationCode::WeaponSet3NotUnlocked
                && v.node_ids.contains(&ws3_candidate)),
            "expected WEAPON_SET_3_NOT_UNLOCKED, got {:?}",
            rep.violations
        );
    }

    {
        let mut over_asc = base_duelist.clone();
        over_asc
            .tree
            .nodes
            .extend([30726, 1276, 57008, 27144, 34566]);
        assign_missing_variants(graph, &mut over_asc);
        let grants = EngineTreeGrants::infer_from_tree(graph, &over_asc);
        let rep = validate_tree(graph, &over_asc, &endgame, &grants);
        assert!(!rep.legal);
        assert!(
            rep.has_code(ViolationCode::AscendancyPointsOverspent),
            "expected ASCENDANCY_POINTS_OVERSPENT (9 > 8), got {:?}",
            rep.violations
        );

        let mut free_and_mco = base_duelist.clone();
        free_and_mco
            .tree
            .nodes
            .extend([30726, 27144, 34566, 1276, 8478, 13437, 18262, 37]);
        assign_missing_variants(graph, &mut free_and_mco);
        let grants = EngineTreeGrants::infer_from_tree(graph, &free_and_mco);
        let rep_ok = validate_tree(graph, &free_and_mco, &endgame, &grants);
        assert!(
            rep_ok.legal,
            "8 paid + 3 free Weapon Masteries + 1 MCO must be legal; violations: {:?}",
            rep_ok.violations
        );
        assert_eq!(rep_ok.budget.ascendancy_points_used, 8);
        assert_eq!(rep_ok.budget.free_nodes_allocated, 12);
        assert_eq!(rep_ok.budget.multiple_choice_options_allocated, 1);

        let mut too_many_wm = free_and_mco.clone();
        too_many_wm.tree.nodes.push(18378);
        let grants = EngineTreeGrants::infer_from_tree(graph, &too_many_wm);
        let rep_wm = validate_tree(graph, &too_many_wm, &endgame, &grants);
        assert!(!rep_wm.legal);
        assert!(
            rep_wm.has_code(ViolationCode::WeaponMasteryLimitExceeded),
            "expected WEAPON_MASTERY_LIMIT_EXCEEDED for 4 Weapon Masteries, got {:?}",
            rep_wm.violations
        );
    }

    {
        let (oracle_gated_id, path_to_gated) = graph
            .nodes()
            .iter()
            .filter(|n| !n.is_mastery && n.unlock_constraint_nodes == [5571])
            .filter_map(|n| {
                shortest_main_path(graph, 44683, n.skill_id, true).map(|p| (n.skill_id, p))
            })
            .min_by_key(|(_, p)| p.len())
            .expect("find reachable non-mastery Oracle-gated node");
        let mut spec = empty_spec("Shadow", "Shadow2", 95, "endgame");
        spec.tree.nodes = path_to_gated;
        assign_all_generic_attributes(graph, &mut spec);
        let grants = EngineTreeGrants::infer_from_tree_with_strict(graph, &spec, false);
        let rep = validate_tree(graph, &spec, &endgame, &grants);
        assert!(!rep.legal);
        assert!(
            rep.violations.iter().any(|v| v.rule == 6
                && v.code == ViolationCode::UnlockConstraintUnmet
                && v.node_ids.contains(&oracle_gated_id)),
            "expected UNLOCK_CONSTRAINT_UNMET for Oracle-gated node {oracle_gated_id}, got {:?}",
            rep.violations
        );

        let druid_start = graph.class("Druid").unwrap().start_node_id;
        let druid_path_to_gated = shortest_main_path(graph, druid_start, oracle_gated_id, true)
            .expect("path from Druid start to Oracle-gated node");
        let asc_path_to_5571 =
            shortest_asc_path(graph, "Druid1", 5571).expect("asc path to Oracle 5571");
        let mut oracle_ok = empty_spec("Druid", "Druid1", 95, "endgame");
        oracle_ok.tree.nodes.extend(asc_path_to_5571);
        oracle_ok.tree.nodes.extend(druid_path_to_gated);
        assign_all_generic_attributes(graph, &mut oracle_ok);
        let oracle_grants = EngineTreeGrants::infer_from_tree_with_strict(graph, &oracle_ok, false);
        let rep_oracle_ok = validate_tree(graph, &oracle_ok, &endgame, &oracle_grants);
        assert!(
            rep_oracle_ok.legal,
            "Oracle-gated node {oracle_gated_id} with Druid1 5571 allocated must be legal; got {:?}",
            rep_oracle_ok.violations
        );

        let mut sw_missing = empty_spec("Huntress", "Huntress2", 80, "endgame");
        sw_missing.tree.nodes.push(28254);
        let rep_sw_bad = validate_tree(graph, &sw_missing, &endgame, &EngineTreeGrants::default());
        assert!(!rep_sw_bad.legal);
        assert!(
            rep_sw_bad.violations.iter().any(|v| v.rule == 6
                && v.code == ViolationCode::UnlockConstraintUnmet
                && v.node_ids.contains(&28254)),
            "expected UNLOCK_CONSTRAINT_UNMET for Sacred Unity 28254, got {:?}",
            rep_sw_bad.violations
        );

        let path_to_6475 =
            shortest_main_path(graph, 50986, 6475, false).expect("path from Duelist to 6475");
        let mut partial_gate = empty_spec("Duelist", "", 95, "endgame");
        partial_gate.tree.nodes = path_to_6475;
        partial_gate.tree.nodes.retain(|&id| id != 8827);
        partial_gate.tree.nodes.push(22247);
        assign_all_generic_attributes(graph, &mut partial_gate);
        let rep_pg = validate_tree(
            graph,
            &partial_gate,
            &endgame,
            &EngineTreeGrants::infer_from_tree_with_strict(graph, &partial_gate, false),
        );
        assert!(!rep_pg.legal);
        assert!(
            rep_pg.violations.iter().any(|v| v.rule == 6
                && v.code == ViolationCode::UnlockConstraintUnmet
                && v.node_ids.contains(&22247)),
            "expected UNLOCK_CONSTRAINT_UNMET for 22247 missing 8827, got {:?}",
            rep_pg.violations
        );

        partial_gate.tree.nodes.push(8827);
        assign_all_generic_attributes(graph, &mut partial_gate);
        let rep_pg_ok = validate_tree(
            graph,
            &partial_gate,
            &endgame,
            &EngineTreeGrants::infer_from_tree_with_strict(graph, &partial_gate, false),
        );
        assert!(
            rep_pg_ok.legal,
            "22247 with both 6475 and 8827 allocated should be legal; got {:?}",
            rep_pg_ok.violations
        );

        let mut var_gate = empty_spec("Duelist", "Duelist1", 80, "endgame");
        var_gate.tree.nodes.extend([42459, 635, 52449]);
        var_gate.tree.variants.insert(635, 19993);
        let rep_vg = validate_tree(graph, &var_gate, &endgame, &EngineTreeGrants::default());
        assert!(!rep_vg.legal);
        assert!(
            rep_vg.violations.iter().any(|v| v.rule == 6
                && v.code == ViolationCode::VariantRequirementUnmet
                && v.node_ids.contains(&52449)),
            "expected VARIANT_REQUIREMENT_UNMET for 52449 under Mutewind, got {:?}",
            rep_vg.violations
        );
        var_gate.tree.variants.insert(635, 19007);
        let rep_vg_ok = validate_tree(graph, &var_gate, &endgame, &EngineTreeGrants::default());
        assert!(
            rep_vg_ok.legal,
            "52449 with 635=19007 (Redblade) should be legal; got {:?}",
            rep_vg_ok.violations
        );
    }

    {
        let mut spec = base_shadow.clone();
        spec.tree.attributes.str.retain(|&id| id != 4203);
        let grants = EngineTreeGrants::infer_from_tree(graph, &spec);
        let rep = validate_tree(graph, &spec, &endgame, &grants);
        assert!(!rep.legal);
        assert!(
            rep.violations.iter().any(|v| v.rule == 7
                && v.code == ViolationCode::UnassignedAttributeNode
                && v.node_ids.contains(&4203)),
            "expected UNASSIGNED_ATTRIBUTE_NODE for 4203, got {:?}",
            rep.violations
        );

        let mut conflict_attr = base_shadow.clone();
        conflict_attr.tree.attributes.dex.push(4203);
        let rep_ca = validate_tree(
            graph,
            &conflict_attr,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &conflict_attr),
        );
        assert!(!rep_ca.legal);
        assert!(
            rep_ca.violations.iter().any(|v| v.rule == 7
                && v.code == ViolationCode::ConflictingAttributeChoice
                && v.node_ids.contains(&4203)),
            "expected CONFLICTING_ATTRIBUTE_CHOICE for 4203, got {:?}",
            rep_ca.violations
        );

        let mut miss_var = base_shadow.clone();
        miss_var.tree.variants.remove(&42151);
        let rep_mv = validate_tree(
            graph,
            &miss_var,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &miss_var),
        );
        assert!(!rep_mv.legal);
        assert!(
            rep_mv.violations.iter().any(|v| v.rule == 7
                && v.code == ViolationCode::MissingVariantChoice
                && v.node_ids.contains(&42151)),
            "expected MISSING_VARIANT_CHOICE for 42151, got {:?}",
            rep_mv.violations
        );

        let mut bad_var = base_shadow.clone();
        bad_var.tree.variants.insert(42151, 999_999);
        let rep_bv = validate_tree(
            graph,
            &bad_var,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &bad_var),
        );
        assert!(!rep_bv.legal);
        assert!(
            rep_bv.violations.iter().any(|v| v.rule == 7
                && v.code == ViolationCode::InvalidVariantChoice
                && v.node_ids.contains(&42151)),
            "expected INVALID_VARIANT_CHOICE for 42151, got {:?}",
            rep_bv.violations
        );

        let mut two_mco = empty_spec("Duelist", "Duelist1", 80, "endgame");
        two_mco
            .tree
            .nodes
            .extend([45394, 30726, 27144, 34566, 37, 1718]);
        assign_missing_variants(graph, &mut two_mco);
        let rep_mco = validate_tree(graph, &two_mco, &endgame, &EngineTreeGrants::default());
        assert!(!rep_mco.legal);
        assert!(
            rep_mco.violations.iter().any(|v| v.rule == 7
                && v.code == ViolationCode::MultipleChoiceLimitExceeded
                && v.node_ids.contains(&34566)
                && v.node_ids.contains(&37)
                && v.node_ids.contains(&1718)),
            "expected MULTIPLE_CHOICE_LIMIT_EXCEEDED for 34566, got {:?}",
            rep_mco.violations
        );
    }

    {
        let mut blighted_notable = base_shadow.clone();
        blighted_notable.tree.nodes.push(3663);
        let rep_bn = validate_tree(
            graph,
            &blighted_notable,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &blighted_notable),
        );
        assert!(!rep_bn.legal);
        assert!(
            rep_bn.violations.iter().any(|v| v.rule == 8
                && v.code == ViolationCode::ItemGrantedNodeInTree
                && v.node_ids.contains(&3663)),
            "expected ITEM_GRANTED_NODE_IN_TREE for blighted notable 3663, got {:?}",
            rep_bn.violations
        );

        let mut blighted_socket = base_shadow.clone();
        blighted_socket.tree.nodes.push(11184);
        let rep_bs = validate_tree(
            graph,
            &blighted_socket,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &blighted_socket),
        );
        assert!(!rep_bs.legal);
        assert!(
            rep_bs.violations.iter().any(|v| v.rule == 8
                && v.code == ViolationCode::ItemGrantedNodeInTree
                && v.node_ids.contains(&11184)),
            "expected ITEM_GRANTED_NODE_IN_TREE for blighted socket 11184, got {:?}",
            rep_bs.violations
        );
    }

    {
        let marauder = empty_spec("Marauder", "", 50, "endgame");
        let rep_m = validate_tree(graph, &marauder, &endgame, &EngineTreeGrants::default());
        assert!(!rep_m.legal);
        assert!(rep_m.has_code(ViolationCode::UnknownClass));

        let mismatch = empty_spec("Shadow", "Duelist1", 50, "endgame");
        let rep_mm = validate_tree(graph, &mismatch, &endgame, &EngineTreeGrants::default());
        assert!(!rep_mm.legal);
        assert!(rep_mm.has_code(ViolationCode::AscendancyClassMismatch));

        let mastery_id = graph
            .nodes()
            .iter()
            .find(|n| n.is_mastery)
            .expect("mastery node exists")
            .skill_id;
        let mut mastery_spec = empty_spec("Shadow", "", 50, "endgame");
        mastery_spec.tree.nodes.push(mastery_id);
        let rep_mas = validate_tree(graph, &mastery_spec, &endgame, &EngineTreeGrants::default());
        assert!(!rep_mas.legal);
        assert!(rep_mas.has_code(ViolationCode::UnallocatableNode));

        let mut blank_spec = empty_spec("Duelist", "Duelist1", 80, "endgame");
        blank_spec.tree.nodes.extend([42459, 635, 65349]);
        blank_spec.tree.variants.insert(635, 19007);
        let rep_bl = validate_tree(graph, &blank_spec, &endgame, &EngineTreeGrants::default());
        assert!(!rep_bl.legal);
        assert!(
            rep_bl
                .violations
                .iter()
                .any(|v| v.code == ViolationCode::UnallocatableNode && v.node_ids.contains(&65349)),
            "expected UNALLOCATABLE_NODE for Warband blank placeholder 65349, got {:?}",
            rep_bl.violations
        );

        let tmp = tempdir().expect("tempdir");
        let bad_path = tmp.path().join("faulty.toml");
        let mut bad_spec = base_shadow.clone();
        bad_spec.tree.nodes.push(3936);
        bad_spec.tree.nodes.push(3663);
        bad_spec.tree.attributes.str.retain(|&id| id != 4203);
        fs::write(&bad_path, bad_spec.to_toml_string().unwrap()).expect("write faulty.toml");

        let json =
            common::run_cli_json_failing(&paths.root, &["check-tree", bad_path.to_str().unwrap()]);
        assert_eq!(json["legal"], false);
        let codes: BTreeSet<&str> = json["violations"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["code"].as_str())
            .collect();
        assert!(codes.contains("DISCONNECTED_NODE"));
        assert!(codes.contains("ITEM_GRANTED_NODE_IN_TREE"));
        assert!(codes.contains("UNASSIGNED_ATTRIBUTE_NODE"));
    }
}

struct FuzzScenario {
    class: &'static str,
    ascendancy: &'static str,
    level: u8,
    milestone: &'static str,
    target_set0: usize,
    target_ws_per_set: usize,
    balance_weapon_sets: bool,
    force_asc_nodes: &'static [u32],
    force_variants: &'static [(u32, u32)],
    target_asc_paid: usize,
}

/// Generates a random tree that obeys all 8 §6.4 legality rules using only `SplitMix64`.
fn generate_random_legal_tree(
    graph: &PassiveGraph,
    scenario: &FuzzScenario,
    rng: &mut SplitMix64,
) -> BuildSpec {
    let class_info = graph.class(scenario.class).expect("valid class");
    let asc_info = if scenario.ascendancy.is_empty() {
        None
    } else {
        Some(graph.ascendancy(scenario.ascendancy).expect("valid asc"))
    };

    let mut spec = empty_spec(
        scenario.class,
        scenario.ascendancy,
        scenario.level,
        scenario.milestone,
    );

    let mut allocated: BTreeSet<u32> = BTreeSet::new();
    let mut asc_paid_count = 0usize;
    let mut weapon_mastery_count = 0usize;

    if let Some(asc) = asc_info {
        let mut asc_alloc: BTreeSet<u32> = BTreeSet::new();
        asc_alloc.insert(asc.start_node_id);

        for &(nid, eff_id) in scenario.force_variants {
            spec.tree.variants.insert(nid, eff_id);
        }

        for &forced in scenario.force_asc_nodes {
            let path = shortest_asc_path(graph, &asc.id, forced)
                .unwrap_or_else(|| panic!("no asc path to {forced} in {}", asc.id));
            for nid in path {
                if asc_alloc.insert(nid) {
                    let node = graph.node(nid).unwrap();
                    spec.tree.nodes.push(nid);
                    allocated.insert(nid);
                    if node.is_free {
                        if node.ascendancy_id.as_deref() == Some("Duelist1")
                            && node.name.starts_with("Weapon Mastery:")
                        {
                            weapon_mastery_count += 1;
                        }
                    } else if !node.is_multiple_choice_option {
                        asc_paid_count += 1;
                    }
                    if node.is_multiple_choice_variant && !spec.tree.variants.contains_key(&nid) {
                        let choice =
                            &node.variant_effects[rng.gen_range(node.variant_effects.len())];
                        spec.tree.variants.insert(nid, choice.effect_id);
                    }
                }
            }
        }

        let max_attempts = 40;
        for _ in 0..max_attempts {
            let mut frontier: Vec<u32> = Vec::new();
            for &u in &asc_alloc {
                for &v in graph.neighbors(u) {
                    if asc_alloc.contains(&v) {
                        continue;
                    }
                    let Some(node) = graph.node(v) else {
                        continue;
                    };
                    if node.is_unallocatable()
                        || node.is_blighted
                        || node.is_ascendancy_start
                        || !graph.node_belongs_to_ascendancy(node, asc)
                    {
                        continue;
                    }
                    if !node
                        .unlock_constraint_nodes
                        .iter()
                        .all(|req| asc_alloc.contains(req))
                    {
                        continue;
                    }
                    if let Some(vr) = node.variant_requirement
                        && (!asc_alloc.contains(&vr.parent_node_id)
                            || spec.tree.variants.get(&vr.parent_node_id) != Some(&vr.effect_id))
                    {
                        continue;
                    }
                    if node.is_multiple_choice_option
                        && let Some(parent_id) = node.multiple_choice_parent
                    {
                        if !asc_alloc.contains(&parent_id) {
                            continue;
                        }
                        let already_picked = graph
                            .multiple_choice_options(parent_id)
                            .iter()
                            .any(|opt| asc_alloc.contains(opt));
                        if already_picked {
                            continue;
                        }
                    }
                    if node.is_free
                        && node.ascendancy_id.as_deref() == Some("Duelist1")
                        && node.name.starts_with("Weapon Mastery:")
                    {
                        let cap = if asc_alloc.contains(&50042) { 3 } else { 2 };
                        if weapon_mastery_count >= cap {
                            continue;
                        }
                    }
                    let costs_point = !node.is_free && !node.is_multiple_choice_option;
                    if costs_point && asc_paid_count >= scenario.target_asc_paid {
                        continue;
                    }
                    frontier.push(v);
                }
            }
            frontier.sort_unstable();
            frontier.dedup();
            if frontier.is_empty() {
                break;
            }
            let pick = frontier[rng.gen_range(frontier.len())];
            let node = graph.node(pick).unwrap();
            asc_alloc.insert(pick);
            allocated.insert(pick);
            spec.tree.nodes.push(pick);
            if node.is_free {
                if node.ascendancy_id.as_deref() == Some("Duelist1")
                    && node.name.starts_with("Weapon Mastery:")
                {
                    weapon_mastery_count += 1;
                }
            } else if !node.is_multiple_choice_option {
                asc_paid_count += 1;
            }
            if node.is_multiple_choice_variant && !spec.tree.variants.contains_key(&pick) {
                let choice = &node.variant_effects[rng.gen_range(node.variant_effects.len())];
                spec.tree.variants.insert(pick, choice.effect_id);
            }
            if asc_paid_count >= scenario.target_asc_paid && rng.gen_range(3) == 0 {
                break;
            }
        }
    }

    let milestone = MilestoneContext::for_milestone(scenario.milestone).unwrap();
    let asc_grants = EngineTreeGrants::infer_from_tree(graph, &spec);

    let level_points = u32::from(scenario.level).saturating_sub(1);
    let q = u32::from(milestone.quest_weapon_set_points);
    let e = asc_grants.extra_points;
    let c = asc_grants.passive_points_to_weapon_set_points;
    let total_cap = (level_points + q + e) as usize;
    let ws_cap = (q + c) as usize;
    let strict_main_cap = (level_points + e) as usize;

    let max_ws_budget = scenario.target_ws_per_set.min(ws_cap);
    let max_set0_budget = scenario
        .target_set0
        .min(strict_main_cap)
        .min(total_cap.saturating_sub(max_ws_budget));

    let mut main_roots: Vec<u32> = vec![class_info.start_node_id];
    main_roots.extend(asc_grants.alternate_class_start_nodes.iter().copied());
    let mut set0_region: BTreeSet<u32> = main_roots.iter().copied().collect();
    let mut set0_count = 0usize;

    while set0_count < max_set0_budget {
        let mut frontier: Vec<u32> = Vec::new();
        for &u in &set0_region {
            for &v in graph.neighbors(u) {
                if set0_region.contains(&v) || allocated.contains(&v) {
                    continue;
                }
                let Some(node) = graph.node(v) else {
                    continue;
                };
                if node.is_unallocatable()
                    || node.is_blighted
                    || node.is_start_node()
                    || node.ascendancy_id.is_some()
                {
                    continue;
                }
                if !node
                    .unlock_constraint_nodes
                    .iter()
                    .all(|req| allocated.contains(req))
                {
                    continue;
                }
                if node
                    .unlock_constraint_ascendancy
                    .as_deref()
                    .is_some_and(|req_asc| {
                        asc_info.is_none_or(|a| a.id != req_asc && a.base_ascendancy_id != req_asc)
                    })
                {
                    continue;
                }
                frontier.push(v);
            }
        }
        frontier.sort_unstable();
        frontier.dedup();
        if frontier.is_empty() {
            break;
        }
        let pick = frontier[rng.gen_range(frontier.len())];
        set0_region.insert(pick);
        allocated.insert(pick);
        spec.tree.nodes.push(pick);
        set0_count += 1;
    }

    let num_sets: u8 = if asc_grants.additional_weapon_set {
        3
    } else {
        2
    };
    let mut ws_lists: [Vec<u32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut ws_targets = [0usize; 3];
    for (set_idx, target) in ws_targets.iter_mut().enumerate().take(num_sets as usize) {
        *target = if scenario.balance_weapon_sets || set_idx == 0 {
            max_ws_budget
        } else {
            max_ws_budget / 2
        };
    }

    for set_idx in 0..(num_sets as usize) {
        let mut set_region: BTreeSet<u32> = set0_region.clone();
        while ws_lists[set_idx].len() < ws_targets[set_idx] {
            let mut frontier: Vec<u32> = Vec::new();
            for &u in &set_region {
                for &v in graph.neighbors(u) {
                    if set_region.contains(&v) || allocated.contains(&v) {
                        continue;
                    }
                    let Some(node) = graph.node(v) else {
                        continue;
                    };
                    if node.is_global_only() || node.is_unallocatable() || node.is_blighted {
                        continue;
                    }
                    if !node
                        .unlock_constraint_nodes
                        .iter()
                        .all(|req| allocated.contains(req))
                    {
                        continue;
                    }
                    if node
                        .unlock_constraint_ascendancy
                        .as_deref()
                        .is_some_and(|req_asc| {
                            asc_info
                                .is_none_or(|a| a.id != req_asc && a.base_ascendancy_id != req_asc)
                        })
                    {
                        continue;
                    }
                    frontier.push(v);
                }
            }
            frontier.sort_unstable();
            frontier.dedup();
            if frontier.is_empty() {
                break;
            }
            let pick = frontier[rng.gen_range(frontier.len())];
            set_region.insert(pick);
            allocated.insert(pick);
            ws_lists[set_idx].push(pick);
        }
    }

    if scenario.balance_weapon_sets && max_ws_budget > 0 {
        let min_len = (0..(num_sets as usize))
            .map(|i| ws_lists[i].len())
            .min()
            .unwrap_or(0);
        for ws in ws_lists.iter_mut().take(num_sets as usize) {
            ws.truncate(min_len);
        }
    }

    spec.tree.weapon_set_1 = ws_lists[0].clone();
    spec.tree.weapon_set_2 = ws_lists[1].clone();
    spec.tree.weapon_set_3 = ws_lists[2].clone();
    spec.tree.nodes.sort_unstable();
    spec.tree.weapon_set_1.sort_unstable();
    spec.tree.weapon_set_2.sort_unstable();
    spec.tree.weapon_set_3.sort_unstable();

    assign_all_generic_attributes(graph, &mut spec);
    spec
}

#[test]
fn m3_1_seeded_random_legal_trees_load_cleanly_in_pob2_worker() {
    let graph = common::shared_graph();
    let mut rng = SplitMix64::new(0x00C0_FFEE_2026_1212);

    let scenarios: &[FuzzScenario] = &[
        FuzzScenario {
            class: "Shadow",
            ascendancy: "Shadow1",
            level: 92,
            milestone: "endgame",
            target_set0: 65,
            target_ws_per_set: 10,
            balance_weapon_sets: true,
            force_asc_nodes: &[],
            force_variants: &[],
            target_asc_paid: 8,
        },
        FuzzScenario {
            class: "Shadow",
            ascendancy: "Shadow2",
            level: 78,
            milestone: "early-maps",
            target_set0: 55,
            target_ws_per_set: 8,
            balance_weapon_sets: true,
            force_asc_nodes: &[],
            force_variants: &[],
            target_asc_paid: 6,
        },
        FuzzScenario {
            class: "Duelist",
            ascendancy: "Duelist1",
            level: 92,
            milestone: "endgame",
            target_set0: 60,
            target_ws_per_set: 12,
            balance_weapon_sets: true,
            force_asc_nodes: &[50042, 635, 52449],
            force_variants: &[(635, 19007)],
            target_asc_paid: 8,
        },
        FuzzScenario {
            class: "Duelist",
            ascendancy: "Duelist1",
            level: 85,
            milestone: "endgame",
            target_set0: 55,
            target_ws_per_set: 8,
            balance_weapon_sets: true,
            force_asc_nodes: &[50042, 34566, 37, 8478, 13437],
            force_variants: &[],
            target_asc_paid: 8,
        },
        FuzzScenario {
            class: "Duelist",
            ascendancy: "Duelist2",
            level: 62,
            milestone: "act6",
            target_set0: 45,
            target_ws_per_set: 6,
            balance_weapon_sets: true,
            force_asc_nodes: &[],
            force_variants: &[],
            target_asc_paid: 4,
        },
        FuzzScenario {
            class: "Witch",
            ascendancy: "Witch3b",
            level: 90,
            milestone: "endgame",
            target_set0: 60,
            target_ws_per_set: 10,
            balance_weapon_sets: true,
            force_asc_nodes: &[],
            force_variants: &[],
            target_asc_paid: 8,
        },
        FuzzScenario {
            class: "Druid",
            ascendancy: "Druid1",
            level: 92,
            milestone: "endgame",
            target_set0: 65,
            target_ws_per_set: 8,
            balance_weapon_sets: true,
            force_asc_nodes: &[5571],
            force_variants: &[],
            target_asc_paid: 8,
        },
        FuzzScenario {
            class: "Ranger",
            ascendancy: "Ranger3",
            level: 92,
            milestone: "endgame",
            target_set0: 70,
            target_ws_per_set: 8,
            balance_weapon_sets: true,
            force_asc_nodes: &[16433, 12795],
            force_variants: &[],
            target_asc_paid: 8,
        },
        FuzzScenario {
            class: "Warrior",
            ascendancy: "Warrior3",
            level: 88,
            milestone: "endgame",
            target_set0: 60,
            target_ws_per_set: 8,
            balance_weapon_sets: true,
            force_asc_nodes: &[9988],
            force_variants: &[],
            target_asc_paid: 8,
        },
        FuzzScenario {
            class: "Mercenary",
            ascendancy: "Mercenary2",
            level: 92,
            milestone: "endgame",
            target_set0: 35,
            target_ws_per_set: 40,
            balance_weapon_sets: true,
            force_asc_nodes: &[8272],
            force_variants: &[],
            target_asc_paid: 8,
        },
        FuzzScenario {
            class: "Sorceress",
            ascendancy: "",
            level: 16,
            milestone: "act1",
            target_set0: 12,
            target_ws_per_set: 3,
            balance_weapon_sets: true,
            force_asc_nodes: &[],
            force_variants: &[],
            target_asc_paid: 0,
        },
        FuzzScenario {
            class: "Monk",
            ascendancy: "Monk3",
            level: 85,
            milestone: "endgame",
            target_set0: 55,
            target_ws_per_set: 10,
            balance_weapon_sets: false,
            force_asc_nodes: &[],
            force_variants: &[],
            target_asc_paid: 8,
        },
    ];

    let mut sup = common::lock_supervisor();

    let mut total_tested = 0usize;
    for (s_idx, scenario) in scenarios.iter().enumerate() {
        for trial in 0..2 {
            let spec = generate_random_legal_tree(graph, scenario, &mut rng);
            let milestone = MilestoneContext::for_milestone(scenario.milestone).unwrap();
            let grants = EngineTreeGrants::infer_from_tree(graph, &spec);

            let report = validate_tree(graph, &spec, &milestone, &grants);
            assert!(
                report.legal,
                "scenario #{s_idx} ({}/{}) trial {trial} failed validator: {:?}",
                scenario.class, scenario.ascendancy, report.violations
            );

            let xml = buildspec_to_xml(&spec, &milestone).unwrap_or_else(|e| {
                panic!(
                    "scenario #{s_idx} ({}/{}) trial {trial} failed buildspec_to_xml: {e}",
                    scenario.class, scenario.ascendancy
                )
            });

            let load_res = sup.load_xml(&xml).unwrap_or_else(|e| {
                panic!(
                    "scenario #{s_idx} ({}/{}) trial {trial} failed worker load_xml (mismatches/dropped nodes!): {e}",
                    scenario.class, scenario.ascendancy
                )
            });
            let applied = &load_res.applied_state;

            assert!(
                applied.dropped_passives.is_empty(),
                "scenario #{s_idx} trial {trial}: PoB2 dropped passives {:?}",
                applied.dropped_passives
            );
            assert!(
                applied.weapon_set_mismatches.is_empty(),
                "scenario #{s_idx} trial {trial}: weapon set mismatches {:?}",
                applied.weapon_set_mismatches
            );
            assert!(
                applied.unassigned_attribute_nodes.is_empty(),
                "scenario #{s_idx} trial {trial}: unassigned attribute nodes {:?}",
                applied.unassigned_attribute_nodes
            );
            assert!(
                applied.variant_override_mismatches.is_empty(),
                "scenario #{s_idx} trial {trial}: variant mismatches {:?}",
                applied.variant_override_mismatches
            );

            let overspend_warnings: Vec<&String> = applied
                .warnings
                .iter()
                .filter(|w| w.contains("too many"))
                .collect();
            assert!(
                overspend_warnings.is_empty(),
                "scenario #{s_idx} ({}/{}) trial {trial}: PoB2 emitted point overspend warnings: {:?}",
                scenario.class,
                scenario.ascendancy,
                overspend_warnings
            );
            if scenario.balance_weapon_sets {
                assert!(
                    applied.warnings.is_empty(),
                    "scenario #{s_idx} ({}/{}) trial {trial}: expected 0 warnings on balanced tree, got {:?}",
                    scenario.class,
                    scenario.ascendancy,
                    applied.warnings
                );
            }

            let eval = sup.eval(None, None).expect("eval loaded fuzz tree");
            let pob_extra = eval.get_f64("ExtraPoints").unwrap_or(0.0).round() as u32;
            let pob_conv = eval
                .get_f64("PassivePointsToWeaponSetPoints")
                .unwrap_or(0.0)
                .round() as u32;
            assert_eq!(
                grants.extra_points, pob_extra,
                "scenario #{s_idx} ({}/{}) trial {trial}: inferred ExtraPoints ({}) != PoB2 ({})",
                scenario.class, scenario.ascendancy, grants.extra_points, pob_extra
            );
            assert_eq!(
                grants.passive_points_to_weapon_set_points,
                pob_conv,
                "scenario #{s_idx} ({}/{}) trial {trial}: inferred PassivePointsToWeaponSetPoints ({}) != PoB2 ({})",
                scenario.class,
                scenario.ascendancy,
                grants.passive_points_to_weapon_set_points,
                pob_conv
            );

            total_tested += 1;
        }
    }

    assert_eq!(total_tested, scenarios.len() * 2);

    {
        let milestone = MilestoneContext::for_milestone("endgame").unwrap();
        let mut pf = empty_spec("Ranger", "Ranger3", 92, "endgame");
        let asc_path = shortest_asc_path(graph, "Ranger3", 16433).expect("asc path to 16433");
        pf.tree.nodes.extend(asc_path);
        pf.tree.nodes.push(12795);
        let sorc_start = graph.class("Sorceress").unwrap().start_node_id;
        let mut cur = sorc_start;
        let mut seen = BTreeSet::from([sorc_start]);
        for _ in 0..3 {
            let next = graph
                .neighbors(cur)
                .iter()
                .copied()
                .find(|&n| {
                    !seen.contains(&n)
                        && graph.node(n).is_some_and(|nd| {
                            nd.ascendancy_id.is_none()
                                && !nd.is_start_node()
                                && !nd.is_unallocatable()
                                && !nd.is_blighted
                                && nd.unlock_constraint_nodes.is_empty()
                        })
                })
                .expect("step from Sorceress start");
            pf.tree.nodes.push(next);
            seen.insert(next);
            cur = next;
        }
        assign_all_generic_attributes(graph, &mut pf);

        let grants = EngineTreeGrants::infer_from_tree(graph, &pf);
        assert!(
            grants.alternate_class_start_nodes.contains(&sorc_start),
            "Path of the Sorceress must unlock Sorceress start {sorc_start}"
        );
        assert!(grants.extra_points >= 4);

        let rep = validate_tree(graph, &pf, &milestone, &grants);
        assert!(
            rep.legal,
            "Pathfinder with AlternateClassStart nodes must be legal; violations: {:?}",
            rep.violations
        );

        let xml = buildspec_to_xml(&pf, &milestone).expect("render Pathfinder XML");
        let loaded = sup
            .load_xml(&xml)
            .expect("load Pathfinder AlternateClassStart XML in worker");
        assert!(loaded.applied_state.dropped_passives.is_empty());
        assert!(loaded.applied_state.warnings.is_empty());
        let eval = sup.eval(None, None).expect("eval Pathfinder");
        assert_eq!(
            grants.extra_points,
            eval.get_f64("ExtraPoints").unwrap_or(0.0).round() as u32
        );
    }
}

fn make_item(key: &str, slot: Option<&str>, raw: &str, variant: Option<u32>) -> ItemSpec {
    let mut item = common::make_item(key, slot, raw);
    item.variant = variant;
    item
}

const RARE_RUBY_RAW: &str = "\
Rarity: RARE
Test Jewel
Ruby
+10% increased Armour";

const SPLIT_PERSONALITY_WARRIOR_RAW: &str = "\
Rarity: UNIQUE
Split Personality
Ruby
Variant: Mercenary
Variant: Ranger
Variant: Shadow
Variant: Sorceress
Variant: Templar
Variant: Warrior
Selected Variant: 6
Limited to: 1
{variant:1}Can Allocate Passive Skills from the Mercenary's starting point
{variant:2}Can Allocate Passive Skills from the Ranger's starting point
{variant:3}Can Allocate Passive Skills from the Shadow's starting point
{variant:4}Can Allocate Passive Skills from the Sorceress's starting point
{variant:5}Can Allocate Passive Skills from the Templar's starting point
{variant:6}Can Allocate Passive Skills from the Warrior's starting point
Corrupted";

const FROM_NOTHING_BLOOD_MAGIC_RAW: &str = "\
Rarity: UNIQUE
From Nothing
Diamond
Limited to: 1
Radius: Small
Passives in radius of Blood Magic can be Allocated without being connected to your tree
Corrupted";

const CONTROLLED_METAMORPHOSIS_MEDIUM_RAW: &str = "\
Rarity: UNIQUE
Controlled Metamorphosis
Diamond
Version: Pre 0.4.0
Version: Current
Selected Variant: 4
Variant: Very Small Ring
Variant: Small Ring
Variant: Medium-Small Ring
Variant: Medium Ring
Variant: Medium-Large Ring
Variant: Large Ring
Variant: Very Large Ring
Variant: Massive Ring
Limited to: 1
Radius: Variable
{variant:1}Only affects Passives in Very Small Ring
{variant:2}Only affects Passives in Small Ring
{variant:3}Only affects Passives in Medium-Small Ring
{variant:4}Only affects Passives in Medium Ring
{variant:5}Only affects Passives in Medium-Large Ring
{variant:6}Only affects Passives in Large Ring
{variant:7}Only affects Passives in Very Large Ring
{variant:8}Only affects Passives in Massive Ring
Passives in Radius can be Allocated without being connected to your tree";

const VOICES_2_SINISTER_RAW: &str = "\
Rarity: UNIQUE
Voices
Sapphire
Variant: 2 Sinister Sockets
Variant: 3 Sinister Sockets
Variant: 4 Sinister Sockets
Selected Variant: 1
Limited to: 1
{variant:1}Allocates 2 Sinister Jewel sockets
{variant:2}Allocates 3 Sinister Jewel sockets
{variant:3}Allocates 4 Sinister Jewel sockets
Corrupted";

#[test]
fn f4_h14_strict_ws_pool_default_false_witchhunter_weapon_master_and_cli_flags() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let endgame = MilestoneContext::for_milestone("endgame").unwrap();

    assert!(!EngineTreeGrants::default().strict_ws_pool);

    let merc_start = graph.class("Mercenary").unwrap().start_node_id;
    let asc_path = shortest_asc_path(graph, "Mercenary2", 8272).expect("asc path to 8272");
    let (ks_id, ks_path) = graph
        .nodes()
        .iter()
        .filter(|n| n.is_keystone && !n.is_blighted)
        .filter_map(|n| {
            shortest_main_path(graph, merc_start, n.skill_id, false).map(|p| (n.skill_id, p))
        })
        .min_by_key(|(_, p)| p.len())
        .expect("reachable keystone from Mercenary");
    let (sock_id, sock_path) = graph
        .nodes()
        .iter()
        .filter(|n| n.has_jewel_radius())
        .filter_map(|n| {
            shortest_main_path(graph, merc_start, n.skill_id, false).map(|p| (n.skill_id, p))
        })
        .min_by_key(|(_, p)| p.len())
        .expect("reachable jewel socket from Mercenary");

    let mut wh = empty_spec("Mercenary", "Mercenary2", 92, "endgame");
    let mut set0_set: BTreeSet<u32> = BTreeSet::new();
    set0_set.extend(asc_path);
    set0_set.extend(ks_path);
    set0_set.extend(sock_path);
    wh.tree.nodes = set0_set.iter().copied().collect();

    let mut all_alloc = set0_set.clone();
    all_alloc.insert(merc_start);
    let mut ws1_region = all_alloc.clone();
    for _ in 0..10 {
        let next = ws1_region
            .iter()
            .flat_map(|&u| graph.neighbors(u).iter().copied())
            .find(|&v| {
                !all_alloc.contains(&v)
                    && graph.node(v).is_some_and(|n| {
                        !n.is_global_only()
                            && !n.is_unallocatable()
                            && !n.is_blighted
                            && n.unlock_constraint_nodes.is_empty()
                    })
            })
            .expect("extend Witchhunter WS1");
        wh.tree.weapon_set_1.push(next);
        ws1_region.insert(next);
        all_alloc.insert(next);
    }
    let mut ws2_region = set0_set.clone();
    ws2_region.insert(merc_start);
    for _ in 0..10 {
        let next = ws2_region
            .iter()
            .flat_map(|&u| graph.neighbors(u).iter().copied())
            .find(|&v| {
                !all_alloc.contains(&v)
                    && graph.node(v).is_some_and(|n| {
                        !n.is_global_only()
                            && !n.is_unallocatable()
                            && !n.is_blighted
                            && n.unlock_constraint_nodes.is_empty()
                    })
            })
            .expect("extend Witchhunter WS2");
        wh.tree.weapon_set_2.push(next);
        ws2_region.insert(next);
        all_alloc.insert(next);
    }
    assign_all_generic_attributes(graph, &mut wh);

    let grants_default = EngineTreeGrants::infer_from_tree(graph, &wh);
    assert!(!grants_default.strict_ws_pool);
    assert_eq!(grants_default.passive_points_to_weapon_set_points, 100);
    let rep_default = validate_tree(graph, &wh, &endgame, &grants_default);
    assert!(
        rep_default.legal,
        "Witchhunter Weapon Master with Set-0 keystone {ks_id} & socket {sock_id} must be legal; violations={:?}",
        rep_default.violations
    );
    assert_eq!(
        rep_default.budget.strict_main_set0_cap, 91,
        "converted C=100 must never be subtracted from strict_main_set0_cap"
    );

    let grants_strict = EngineTreeGrants::infer_from_tree_with_strict(graph, &wh, true);
    let rep_strict = validate_tree(graph, &wh, &endgame, &grants_strict);
    assert!(
        rep_strict.legal,
        "Witchhunter Weapon Master with m <= 91 must remain legal even with strict_ws_pool=true; violations={:?}",
        rep_strict.violations
    );

    let mut lv80_shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    lv80_shadow.character.level = 80;
    let tmp = tempdir().expect("tempdir");
    let lv80_path = tmp.path().join("shadow_lv80.toml");
    fs::write(&lv80_path, lv80_shadow.to_toml_string().unwrap()).expect("write lv80 spec");

    let lv80_str = lv80_path.to_str().unwrap();
    let json_def = common::run_cli_json(&paths.root, &["check-tree", lv80_str]);
    assert_eq!(json_def["legal"], true);
    assert_eq!(json_def["budget"]["strict_ws_pool"], false);

    let json_no_strict = common::run_cli_json(
        &paths.root,
        &["check-tree", lv80_str, "--no-strict-ws-pool"],
    );
    assert_eq!(json_no_strict["legal"], true);
    assert_eq!(json_no_strict["budget"]["strict_ws_pool"], false);

    let json_strict =
        common::run_cli_json_failing(&paths.root, &["check-tree", lv80_str, "--strict-ws-pool"]);
    assert_eq!(json_strict["legal"], false);
    assert_eq!(json_strict["budget"]["strict_ws_pool"], true);
    let codes: Vec<&str> = json_strict["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["code"].as_str())
        .collect();
    assert!(codes.contains(&"STRICT_WS_POOL_OVERSPENT"));

    let out_conflict = common::poe2lab_cmd()
        .args([
            "--root",
            paths.root.to_str().unwrap(),
            "check-tree",
            lv80_path.to_str().unwrap(),
            "--strict-ws-pool",
            "--no-strict-ws-pool",
        ])
        .output()
        .expect("run check-tree with conflicting flags");
    assert!(!out_conflict.status.success());
}

#[derive(Debug, Deserialize)]
struct PobRadiiDump {
    sockets: BTreeMap<String, BTreeMap<String, Vec<u32>>>,
    keystones: BTreeMap<String, BTreeMap<String, Vec<u32>>>,
}

#[test]
fn f4_h12_exact_nodes_in_radius_parity_against_live_pob2() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();

    let lua_probe = r#"
local orig_print = print
print = function() end
dofile("HeadlessWrapper.lua")
print = orig_print

local tree = build.spec.tree
local out = { sockets = {}, keystones = {} }
for id, s in pairs(tree.sockets) do
    if s.nodesInRadius then
        local m = {}
        for ri = 1, 12 do
            local arr = {}
            for nid, n in pairs(s.nodesInRadius[ri]) do
                if n.type ~= "OnlyImage" and n.type ~= "ClassStart" and n.type ~= "Socket" and not n.ascendancyName then
                    arr[#arr + 1] = nid
                end
            end
            table.sort(arr)
            m[tostring(ri)] = arr
        end
        out.sockets[tostring(id)] = m
    end
end
for _, k in pairs(tree.keystoneMap) do
    if k.nodesInRadius and type(k.id) == "number" then
        local m = {}
        for ri = 1, 12 do
            local arr = {}
            for nid, n in pairs(k.nodesInRadius[ri]) do
                if n.type ~= "OnlyImage" and n.type ~= "ClassStart" and n.type ~= "Socket" and not n.ascendancyName then
                    arr[#arr + 1] = nid
                end
            end
            table.sort(arr)
            m[tostring(ri)] = arr
        end
        out.keystones[tostring(k.id)] = m
    end
end
local dkjson = require("dkjson")
print(dkjson.encode(out))
"#;

    let out = common::run_luajit_probe(&paths, lua_probe, &[]);
    assert!(
        out.status.success(),
        "LuaJIT radius probe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let pob: PobRadiiDump =
        serde_json::from_slice(&out.stdout).expect("parse PoB2 radii dump JSON");
    assert_eq!(pob.sockets.len(), 60, "60 ordinary main-tree sockets");
    assert_eq!(pob.keystones.len(), 38, "38 keystones");

    for (sid_str, radii_map) in &pob.sockets {
        let sid: u32 = sid_str.parse().unwrap();
        for (ri_str, expected_raw) in radii_map {
            let ri: usize = ri_str.parse().unwrap();
            let expected: Vec<u32> = expected_raw
                .iter()
                .copied()
                .filter(|nid| graph.node(*nid).is_some_and(|n| !n.is_blighted))
                .collect();
            let got = graph.nodes_in_socket_radius(sid, ri);
            assert_eq!(
                got, expected,
                "socket {sid} radius {ri} must match PoB2 nodesInRadius 1:1"
            );
        }
    }

    for (kid_str, radii_map) in &pob.keystones {
        let kid: u32 = kid_str.parse().unwrap();
        for (ri_str, expected_raw) in radii_map {
            let ri: usize = ri_str.parse().unwrap();
            let expected: Vec<u32> = expected_raw
                .iter()
                .copied()
                .filter(|nid| graph.node(*nid).is_some_and(|n| !n.is_blighted))
                .collect();
            let got = graph.nodes_in_keystone_radius(kid, ri);
            assert_eq!(
                got, expected,
                "keystone {kid} radius {ri} must match PoB2 nodesInRadius 1:1"
            );
        }
    }
}

#[test]
fn f4_h12_split_personality_and_radius_allocation_live_pob2_crosscheck() {
    let graph = common::shared_graph();
    let endgame = MilestoneContext::for_milestone("endgame").unwrap();

    let mut sup = common::lock_supervisor();

    let shadow_start = graph.class("Shadow").unwrap().start_node_id;
    let warrior_start = graph.start_node_for_class_name("Warrior").unwrap();
    let path_to_32671 =
        shortest_main_path(graph, shadow_start, 32671, false).expect("Shadow path to socket 32671");

    {
        let mut sp = empty_spec("Shadow", "Shadow2", 92, "endgame");
        sp.tree.nodes = path_to_32671.clone();
        sp.tree.nodes.push(3936);
        sp.tree.jewels.insert(32671, "split-p".to_string());
        sp.items.push(make_item(
            "split-p",
            None,
            SPLIT_PERSONALITY_WARRIOR_RAW,
            None,
        ));
        assign_all_generic_attributes(graph, &mut sp);

        let grants = EngineTreeGrants::infer_from_tree(graph, &sp);
        assert!(
            grants.alternate_class_start_nodes.contains(&warrior_start),
            "Split Personality (Warrior) must add Warrior start {warrior_start} to alternate_class_start_nodes"
        );
        let rep = validate_tree(graph, &sp, &endgame, &grants);
        assert!(
            rep.legal,
            "Shadow + Split Personality (Warrior) + 3936 must be legal; violations={:?}",
            rep.violations
        );

        let xml = buildspec_to_xml(&sp, &endgame).expect("render Split Personality XML");
        let loaded = sup
            .load_xml(&xml)
            .expect("load Split Personality XML in live PoB2");
        assert!(loaded.applied_state.dropped_passives.is_empty());

        let mut sp_attr_var = sp.clone();
        sp_attr_var.items[0].raw = SPLIT_PERSONALITY_WARRIOR_RAW
            .lines()
            .filter(|l| !l.starts_with("Selected Variant:"))
            .collect::<Vec<_>>()
            .join("\n");
        sp_attr_var.items[0].variant = Some(6);
        let grants_attr = EngineTreeGrants::infer_from_tree(graph, &sp_attr_var);
        assert!(
            grants_attr
                .alternate_class_start_nodes
                .contains(&warrior_start)
        );
        assert!(validate_tree(graph, &sp_attr_var, &endgame, &grants_attr).legal);

        let mut sp_disconn = empty_spec("Shadow", "Shadow2", 92, "endgame");
        sp_disconn.tree.nodes.push(32671);
        sp_disconn.tree.nodes.push(3936);
        sp_disconn.tree.jewels.insert(32671, "split-p".to_string());
        sp_disconn.items.push(make_item(
            "split-p",
            None,
            SPLIT_PERSONALITY_WARRIOR_RAW,
            None,
        ));
        let grants_disconn = EngineTreeGrants::infer_from_tree(graph, &sp_disconn);
        assert!(
            !grants_disconn
                .alternate_class_start_nodes
                .contains(&warrior_start),
            "disconnected Split Personality socket must not grant Warrior start"
        );
        let rep_disconn = validate_tree(graph, &sp_disconn, &endgame, &grants_disconn);
        assert!(!rep_disconn.legal);
        assert!(rep_disconn.has_code(ViolationCode::DisconnectedNode));

        let sorc_start = graph.class("Sorceress").unwrap().start_node_id;
        let sorc_nbr = graph
            .neighbors(sorc_start)
            .iter()
            .copied()
            .find(|&n| {
                !sp.tree.nodes.contains(&n) && graph.node(n).is_some_and(|nd| !nd.is_start_node())
            })
            .expect("Sorceress start neighbor");
        let mut sp_wrong_start = sp.clone();
        sp_wrong_start.tree.nodes.push(sorc_nbr);
        assign_all_generic_attributes(graph, &mut sp_wrong_start);
        let rep_wrong = validate_tree(
            graph,
            &sp_wrong_start,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &sp_wrong_start),
        );
        assert!(!rep_wrong.legal);
        assert!(rep_wrong.has_code(ViolationCode::DisconnectedNode));
    }

    {
        let druid_start = graph.class("Druid").unwrap().start_node_id;
        let bm_path = shortest_main_path(graph, druid_start, 51749, false)
            .expect("Druid path to Blood Magic 51749");
        let er_path = shortest_asc_path(graph, "Druid1", 32905)
            .expect("Oracle asc path to Entwined Realities 32905");

        let mut oracle = empty_spec("Druid", "Druid1", 92, "endgame");
        oracle.tree.nodes.extend(er_path.iter().copied());
        oracle.tree.nodes.extend(bm_path.iter().copied());
        oracle.tree.nodes.push(52669);
        oracle.tree.weapon_set_1.push(23557);
        assign_all_generic_attributes(graph, &mut oracle);

        let grants = EngineTreeGrants::infer_from_tree(graph, &oracle);
        let rep = validate_tree(graph, &oracle, &endgame, &grants);
        assert!(
            rep.legal,
            "Oracle Entwined Realities + Blood Magic + Flamekeeper(WS0) + Tawhoa's Overgrowth(WS1) must be legal; violations={:?}",
            rep.violations
        );

        let xml =
            buildspec_to_xml(&oracle, &endgame).expect("render Oracle Entwined Realities XML");
        let loaded = sup
            .load_xml(&xml)
            .expect("load Oracle Entwined Realities XML in live PoB2");
        assert!(loaded.applied_state.dropped_passives.is_empty());

        let mut oracle_no_bm = empty_spec("Druid", "Druid1", 92, "endgame");
        oracle_no_bm.tree.nodes.extend(er_path);
        oracle_no_bm.tree.nodes.push(52669);
        let rep_no_bm = validate_tree(
            graph,
            &oracle_no_bm,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &oracle_no_bm),
        );
        assert!(!rep_no_bm.legal);
        assert!(rep_no_bm.has_code(ViolationCode::DisconnectedNode));

        let bm_medium: BTreeSet<u32> = graph
            .nodes_in_keystone_radius(51749, 2)
            .into_iter()
            .collect();
        let (inside_bridge, outside_from_bm) = bm_medium
            .iter()
            .copied()
            .filter(|&n| {
                !oracle.tree.nodes.contains(&n)
                    && !oracle.tree.weapon_set_1.contains(&n)
                    && graph.node(n).is_some_and(|nd| {
                        !nd.is_keystone
                            && !nd.is_jewel_socket
                            && !nd.is_unallocatable()
                            && !nd.is_blighted
                            && nd.unlock_constraint_nodes.is_empty()
                    })
            })
            .find_map(|inside| {
                graph
                    .neighbors(inside)
                    .iter()
                    .copied()
                    .find(|&nbr| {
                        !bm_medium.contains(&nbr)
                            && !oracle.tree.nodes.contains(&nbr)
                            && !oracle.tree.weapon_set_1.contains(&nbr)
                            && graph.node(nbr).is_some_and(|nd| {
                                nd.ascendancy_id.is_none()
                                    && !nd.is_start_node()
                                    && !nd.is_unallocatable()
                                    && !nd.is_blighted
                                    && nd.unlock_constraint_nodes.is_empty()
                            })
                    })
                    .map(|out_nbr| (inside, out_nbr))
            })
            .expect(
                "find boundary pair (inside Medium, neighbor outside Medium) around Blood Magic",
            );
        let mut oracle_chain = oracle.clone();
        oracle_chain
            .tree
            .nodes
            .extend([inside_bridge, outside_from_bm]);
        assign_all_generic_attributes(graph, &mut oracle_chain);
        let rep_chain = validate_tree(
            graph,
            &oracle_chain,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &oracle_chain),
        );
        assert!(!rep_chain.legal);
        assert!(
            rep_chain
                .violations
                .iter()
                .any(|v| v.code == ViolationCode::DisconnectedNode
                    && v.node_ids.contains(&outside_from_bm)),
            "node {outside_from_bm} outside Medium radius chained from radius node {inside_bridge} must fail DISCONNECTED_NODE; got {:?}",
            rep_chain.violations
        );
    }

    {
        let mut fn_spec = empty_spec("Shadow", "Shadow2", 92, "endgame");
        fn_spec.tree.nodes = path_to_32671.clone();
        fn_spec.tree.nodes.push(52669);
        fn_spec.tree.jewels.insert(32671, "fn-bm".to_string());
        fn_spec
            .items
            .push(make_item("fn-bm", None, FROM_NOTHING_BLOOD_MAGIC_RAW, None));
        assign_all_generic_attributes(graph, &mut fn_spec);

        let grants = EngineTreeGrants::infer_from_tree(graph, &fn_spec);
        let rep = validate_tree(graph, &fn_spec, &endgame, &grants);
        assert!(
            rep.legal,
            "Shadow + From Nothing (Blood Magic) + Flamekeeper must be legal; violations={:?}",
            rep.violations
        );

        let xml = buildspec_to_xml(&fn_spec, &endgame).expect("render From Nothing XML");
        let loaded = sup
            .load_xml(&xml)
            .expect("load From Nothing XML in live PoB2");
        assert!(loaded.applied_state.dropped_passives.is_empty());

        let mut fn_too_far = fn_spec.clone();
        fn_too_far.tree.nodes.push(23557);
        assign_all_generic_attributes(graph, &mut fn_too_far);
        let rep_far = validate_tree(
            graph,
            &fn_too_far,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &fn_too_far),
        );
        assert!(!rep_far.legal);
        assert!(
            rep_far
                .violations
                .iter()
                .any(|v| v.code == ViolationCode::DisconnectedNode && v.node_ids.contains(&23557)),
            "23557 is outside Small radius of Blood Magic and must fail DISCONNECTED_NODE; got {:?}",
            rep_far.violations
        );
    }

    {
        let mut cm_spec = empty_spec("Shadow", "Shadow2", 92, "endgame");
        cm_spec.tree.nodes = path_to_32671.clone();
        cm_spec.tree.nodes.push(48658);
        cm_spec.tree.jewels.insert(32671, "cm-med".to_string());
        cm_spec.items.push(make_item(
            "cm-med",
            None,
            CONTROLLED_METAMORPHOSIS_MEDIUM_RAW,
            None,
        ));
        assign_all_generic_attributes(graph, &mut cm_spec);

        let grants = EngineTreeGrants::infer_from_tree(graph, &cm_spec);
        let rep = validate_tree(graph, &cm_spec, &endgame, &grants);
        assert!(
            rep.legal,
            "Shadow + Controlled Metamorphosis (Medium Ring) + Shattering (48658) must be legal; violations={:?}",
            rep.violations
        );

        let xml =
            buildspec_to_xml(&cm_spec, &endgame).expect("render Controlled Metamorphosis XML");
        let loaded = sup
            .load_xml(&xml)
            .expect("load Controlled Metamorphosis XML in live PoB2");
        assert!(loaded.applied_state.dropped_passives.is_empty());

        let mut cm_out = cm_spec.clone();
        cm_out.tree.nodes.push(27095);
        assign_all_generic_attributes(graph, &mut cm_out);
        let rep_out = validate_tree(
            graph,
            &cm_out,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &cm_out),
        );
        assert!(!rep_out.legal);
        assert!(
            rep_out
                .violations
                .iter()
                .any(|v| v.code == ViolationCode::DisconnectedNode && v.node_ids.contains(&27095)),
            "27095 outside Controlled Metamorphosis Medium Ring must fail DISCONNECTED_NODE; got {:?}",
            rep_out.violations
        );
    }
}

#[test]
fn f4_h13_ws_aware_unlock_constraint_sinister_sockets_and_item_key_live_pob2() {
    let graph = common::shared_graph();
    let endgame = MilestoneContext::for_milestone("endgame").unwrap();

    let mut sup = common::lock_supervisor();

    let shadow_start = graph.class("Shadow").unwrap().start_node_id;

    {
        let path_59657 =
            shortest_main_path(graph, shadow_start, 59657, false).expect("path to 59657");
        let path_60239 = shortest_main_path(graph, shadow_start, 60239, false)
            .expect("path to 60239 (neighbor of 49356)");
        let mut base_set0: BTreeSet<u32> = BTreeSet::new();
        base_set0.extend(path_59657);
        base_set0.extend(path_60239);
        base_set0.remove(&49356);
        base_set0.remove(&42078);

        let mut hk_ws0_bad = empty_spec("Shadow", "Shadow2", 92, "endgame");
        hk_ws0_bad.tree.nodes = base_set0.iter().copied().collect();
        hk_ws0_bad.tree.nodes.push(42078);
        hk_ws0_bad.tree.weapon_set_1.push(49356);
        assign_all_generic_attributes(graph, &mut hk_ws0_bad);
        let rep_bad0 = validate_tree(
            graph,
            &hk_ws0_bad,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &hk_ws0_bad),
        );
        assert!(!rep_bad0.legal);
        assert!(
            rep_bad0.violations.iter().any(|v| v.rule == 6
                && v.code == ViolationCode::UnlockConstraintUnmet
                && v.node_ids.contains(&42078)),
            "42078 in WS0 with prereq 49356 only in WS1 must fail UNLOCK_CONSTRAINT_UNMET; got {:?}",
            rep_bad0.violations
        );

        let mut hk_ws2_bad = empty_spec("Shadow", "Shadow2", 92, "endgame");
        hk_ws2_bad.tree.nodes = base_set0.iter().copied().collect();
        hk_ws2_bad.tree.weapon_set_1.push(49356);
        hk_ws2_bad.tree.weapon_set_2.push(42078);
        assign_all_generic_attributes(graph, &mut hk_ws2_bad);
        let rep_bad2 = validate_tree(
            graph,
            &hk_ws2_bad,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &hk_ws2_bad),
        );
        assert!(!rep_bad2.legal);
        assert!(
            rep_bad2.violations.iter().any(|v| v.rule == 6
                && v.code == ViolationCode::UnlockConstraintUnmet
                && v.node_ids.contains(&42078)),
            "42078 in WS2 with prereq 49356 only in WS1 must fail UNLOCK_CONSTRAINT_UNMET; got {:?}",
            rep_bad2.violations
        );

        let mut hk_ws1_ok = empty_spec("Shadow", "Shadow2", 92, "endgame");
        hk_ws1_ok.tree.nodes = base_set0.iter().copied().collect();
        hk_ws1_ok.tree.weapon_set_1.extend([49356, 42078]);
        assign_all_generic_attributes(graph, &mut hk_ws1_ok);
        let rep_ok = validate_tree(
            graph,
            &hk_ws1_ok,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &hk_ws1_ok),
        );
        assert!(
            rep_ok.legal,
            "42078 in WS1 with 59657 in WS0 and 49356 in WS1 must be legal; violations={:?}",
            rep_ok.violations
        );
        let xml = buildspec_to_xml(&hk_ws1_ok, &endgame).expect("render Hollowkeeper WS1 XML");
        let loaded = sup
            .load_xml(&xml)
            .expect("load Hollowkeeper WS1 XML in live PoB2");
        assert!(loaded.applied_state.dropped_passives.is_empty());
    }

    let path_to_32671 =
        shortest_main_path(graph, shadow_start, 32671, false).expect("Shadow path to 32671");

    {
        let mut ungranted = empty_spec("Shadow", "Shadow2", 92, "endgame");
        ungranted.tree.nodes = path_to_32671.clone();
        for (idx, sock) in [3367u32, 11184, 39087].into_iter().enumerate() {
            let key = format!("j-{idx}");
            ungranted.tree.jewels.insert(sock, key.clone());
            ungranted
                .items
                .push(make_item(&key, None, RARE_RUBY_RAW, None));
        }
        assign_all_generic_attributes(graph, &mut ungranted);
        let rep = validate_tree(
            graph,
            &ungranted,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &ungranted),
        );
        assert!(!rep.legal);
        for sock in [3367u32, 11184, 39087] {
            assert!(
                rep.violations.iter().any(|v| v.rule == 8
                    && v.code == ViolationCode::InvalidJewelSocket
                    && v.node_ids.contains(&sock)),
                "ungranted Sinister socket {sock} must fail Rule 8 INVALID_JEWEL_SOCKET; got {:?}",
                rep.violations
            );
        }
    }

    {
        let mut voices_ok = empty_spec("Shadow", "Shadow2", 92, "endgame");
        voices_ok.tree.nodes = path_to_32671.clone();
        voices_ok.tree.jewels.insert(32671, "voices".to_string());
        voices_ok.tree.jewels.insert(62152, "sin-1".to_string());
        voices_ok.tree.jewels.insert(26178, "sin-2".to_string());
        voices_ok
            .items
            .push(make_item("voices", None, VOICES_2_SINISTER_RAW, None));
        voices_ok
            .items
            .push(make_item("sin-1", None, RARE_RUBY_RAW, None));
        voices_ok
            .items
            .push(make_item("sin-2", None, RARE_RUBY_RAW, None));
        assign_all_generic_attributes(graph, &mut voices_ok);

        let rep = validate_tree(
            graph,
            &voices_ok,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &voices_ok),
        );
        assert!(
            rep.legal,
            "Voices (2 Sinister Sockets) granting 62152 & 26178 must be legal; violations={:?}",
            rep.violations
        );
        let xml = buildspec_to_xml(&voices_ok, &endgame).expect("render Voices XML");
        let loaded = sup.load_xml(&xml).expect("load Voices XML in live PoB2");
        assert!(loaded.applied_state.dropped_passives.is_empty());

        let mut voices_3rd = voices_ok.clone();
        voices_3rd.tree.jewels.insert(23960, "sin-3".to_string());
        voices_3rd
            .items
            .push(make_item("sin-3", None, RARE_RUBY_RAW, None));
        let rep_3rd = validate_tree(
            graph,
            &voices_3rd,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &voices_3rd),
        );
        assert!(!rep_3rd.legal);
        assert!(
            rep_3rd.violations.iter().any(|v| v.rule == 8
                && v.code == ViolationCode::InvalidJewelSocket
                && v.node_ids.contains(&23960)),
            "3rd Sinister socket 23960 with 2-socket Voices must fail; got {:?}",
            rep_3rd.violations
        );

        let mut voices_unique_sin = voices_ok.clone();
        voices_unique_sin.items[1].raw = SPLIT_PERSONALITY_WARRIOR_RAW.to_string();
        let rep_uniq = validate_tree(
            graph,
            &voices_unique_sin,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &voices_unique_sin),
        );
        assert!(!rep_uniq.legal);
        assert!(
            rep_uniq.violations.iter().any(|v| v.rule == 8
                && v.code == ViolationCode::InvalidJewelSocket
                && v.node_ids.contains(&62152)),
            "UNIQUE jewel inside Sinister socket 62152 must fail; got {:?}",
            rep_uniq.violations
        );
    }

    {
        let mut zg = empty_spec("Shadow", "Shadow2", 92, "endgame");
        zg.tree.nodes.push(10364);
        zg.tree.jewels.insert(11184, "zg-jewel".to_string());
        zg.items.push(make_item(
            "amulet",
            Some("Amulet"),
            "Rarity: RARE\nTest Amulet\nAmber Amulet\nImplicits: 1\n{enchant}Allocates Zarokh's Gift",
            None,
        ));
        zg.items
            .push(make_item("zg-jewel", None, RARE_RUBY_RAW, None));
        assign_all_generic_attributes(graph, &mut zg);

        let rep = validate_tree(
            graph,
            &zg,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &zg),
        );
        assert!(
            rep.legal,
            "Equipped amulet anointing Zarokh's Gift must legally unlock 11184; violations={:?}",
            rep.violations
        );
        let xml = buildspec_to_xml(&zg, &endgame).expect("render Zarokh's Gift XML");
        let loaded = sup
            .load_xml(&xml)
            .expect("load Zarokh's Gift XML in live PoB2");
        assert!(loaded.applied_state.dropped_passives.is_empty());
    }

    {
        let mut missing_key = empty_spec("Shadow", "Shadow2", 92, "endgame");
        missing_key.tree.nodes = path_to_32671;
        missing_key
            .tree
            .jewels
            .insert(32671, "does-not-exist".to_string());
        assign_all_generic_attributes(graph, &mut missing_key);
        let rep = validate_tree(
            graph,
            &missing_key,
            &endgame,
            &EngineTreeGrants::infer_from_tree(graph, &missing_key),
        );
        assert!(!rep.legal);
        assert!(
            rep.violations
                .iter()
                .any(|v| v.code == ViolationCode::InvalidJewelSocket
                    && v.node_ids.contains(&32671)
                    && v.message.contains("does-not-exist")),
            "missing item_key in spec.items must fail INVALID_JEWEL_SOCKET; got {:?}",
            rep.violations
        );
    }
}

#[test]
fn f4_l2_m10_l3_overridden_violation_names_tightened_grants_and_custom_milestones_toml() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let endgame = MilestoneContext::for_milestone("endgame").unwrap();

    {
        let mut duelist = empty_spec("Duelist", "Duelist1", 92, "endgame");
        duelist.tree.attributes.str.push(56910);
        let rep = validate_tree(graph, &duelist, &endgame, &EngineTreeGrants::default());
        let v = rep
            .violations
            .iter()
            .find(|v| {
                v.code == ViolationCode::InvalidAttributeChoice && v.node_ids.contains(&56910)
            })
            .expect("expected InvalidAttributeChoice on 56910");
        assert!(
            v.message.contains("Untouchable"),
            "Duelist violation message should resolve override name 'Untouchable', got: {}",
            v.message
        );
        assert!(
            !v.message.contains("Battle-hardened"),
            "Duelist violation message must not show base name 'Battle-hardened', got: {}",
            v.message
        );

        let mut abyssal = empty_spec("Witch", "Witch3b", 92, "endgame");
        abyssal.tree.weapon_set_1.push(23352);
        let rep_ab = validate_tree(graph, &abyssal, &endgame, &EngineTreeGrants::default());
        let v_ab = rep_ab
            .violations
            .iter()
            .find(|v| v.code == ViolationCode::GlobalNodeInWeaponSet && v.node_ids.contains(&23352))
            .expect("expected GlobalNodeInWeaponSet on 23352");
        assert!(
            v_ab.message.contains("Rupture the Flesh"),
            "Witch3b violation message should resolve override name 'Rupture the Flesh', got: {}",
            v_ab.message
        );
        assert!(
            !v_ab.message.contains("Rupture the Soul"),
            "Witch3b violation message must not show base name 'Rupture the Soul', got: {}",
            v_ab.message
        );
    }

    {
        let mut bad_ws_asc = empty_spec("Duelist", "Duelist1", 92, "endgame");
        bad_ws_asc.tree.nodes.push(34463);
        bad_ws_asc.tree.weapon_set_1.push(50042);
        let grants_bad_asc = EngineTreeGrants::infer_from_tree(graph, &bad_ws_asc);
        assert!(!grants_bad_asc.additional_weapon_set);
        assert_eq!(grants_bad_asc.passive_points_to_weapon_set_points, 0);

        let shadow_start = graph.class("Shadow").unwrap().start_node_id;
        let path_to_32671 =
            shortest_main_path(graph, shadow_start, 32671, false).expect("Shadow path to 32671");
        let mut bad_ws_sp = empty_spec("Shadow", "Shadow2", 92, "endgame");
        bad_ws_sp.tree.weapon_set_1.push(path_to_32671[0]);
        bad_ws_sp.tree.nodes.extend(&path_to_32671[1..]);
        bad_ws_sp.tree.jewels.insert(32671, "sp".to_string());
        bad_ws_sp
            .items
            .push(make_item("sp", None, SPLIT_PERSONALITY_WARRIOR_RAW, None));
        let grants_bad_sp = EngineTreeGrants::infer_from_tree(graph, &bad_ws_sp);
        assert!(
            grants_bad_sp.alternate_class_start_nodes.is_empty(),
            "Split Personality behind a WS1 node must not grant alternate_class_start_nodes, got {:?}",
            grants_bad_sp.alternate_class_start_nodes
        );
    }

    {
        let shadow_toml = common::fixture_path("regress/shadow_infiltrator_endgame.toml");
        let report: CheckTreeCliReport =
            check_tree(&paths, graph, shadow_toml.to_str().unwrap(), None, false)
                .expect("lifted check_tree helper succeeds");
        assert!(report.report.legal);
        assert!(!report.report.budget.strict_ws_pool);

        let tmp = tempdir().expect("temp workspace root");
        fs::copy(paths.vendor_lock(), tmp.path().join("vendor.lock")).expect("copy vendor.lock");

        let orig_ms = fs::read_to_string(paths.root.join("profiles/milestones.toml"))
            .expect("read profiles/milestones.toml");
        let mut ms_val: toml::Value = toml::from_str(&orig_ms).expect("parse milestones.toml");
        let milestones_tbl = ms_val["milestones"].as_table_mut().unwrap();
        milestones_tbl["act1"]
            .as_table_mut()
            .unwrap()
            .insert("ascendancy_points".to_string(), toml::Value::Integer(8));
        milestones_tbl["endgame"].as_table_mut().unwrap().insert(
            "quest_weapon_set_points".to_string(),
            toml::Value::Integer(4),
        );
        fs::create_dir_all(tmp.path().join("profiles")).expect("mkdir profiles");
        fs::write(
            tmp.path().join("profiles/milestones.toml"),
            toml::to_string_pretty(&ms_val).expect("serialize custom milestones.toml"),
        )
        .expect("write custom milestones.toml");

        let custom_ws = WorkspacePaths {
            root: tmp.path().to_path_buf(),
        };
        let custom_endgame = check_tree(
            &custom_ws,
            graph,
            shadow_toml.to_str().unwrap(),
            Some("endgame"),
            false,
        )
        .expect("check_tree endgame against custom milestones.toml");
        assert!(
            custom_endgame.report.legal,
            "custom endgame (Q=4, total_cap=95, used=90) should be legal; violations={:?}",
            custom_endgame.report.violations
        );
        assert_eq!(
            custom_endgame.report.budget.quest_ws_points, 4,
            "check_tree must honor custom profiles/milestones.toml quest_weapon_set_points=4"
        );

        let custom_act1 = check_tree(
            &custom_ws,
            graph,
            shadow_toml.to_str().unwrap(),
            Some("act1"),
            false,
        )
        .expect("check_tree act1 against custom milestones.toml");
        assert_eq!(
            custom_act1.report.budget.ascendancy_points_cap, 8,
            "check_tree must honor custom profiles/milestones.toml act1 ascendancy_points=8"
        );
        assert!(
            !custom_act1
                .report
                .violations
                .iter()
                .any(|v| v.code == ViolationCode::AscendancyPointsOverspent),
            "with custom act1 ascendancy_points=8, 8 ascendancy pts must not fail; got {:?}",
            custom_act1.report.violations
        );
    }
}
