use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use poe2lab::buildspec::{
    AttributeOverrides, BuildSpec, CharacterSpec, MetaSpec, MilestoneContext, ObjectiveSpec,
    StarterGearSpec, TreeSpec, buildspec_to_xml,
};
use poe2lab::config::WorkspacePaths;
use poe2lab::pob::PobSupervisor;
use poe2lab::tree::{
    EngineTreeGrants, PassiveGraph, ViolationCode, validate_tree,
};
use serde::Deserialize;
use serde_json::Value as JsonValue;
use tempfile::tempdir;

static SHARED_GRAPH: OnceLock<PassiveGraph> = OnceLock::new();

fn workspace_paths() -> WorkspacePaths {
    WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("discover workspace root")
}

fn shared_graph() -> &'static PassiveGraph {
    SHARED_GRAPH.get_or_init(|| {
        PassiveGraph::load_from_workspace(&workspace_paths())
            .expect("load PassiveGraph from vendor/poe2-skilltree-export/data.json")
    })
}

fn poe2lab_bin() -> &'static str {
    env!("CARGO_BIN_EXE_poe2lab")
}

fn fixture_path(rel: &str) -> PathBuf {
    workspace_paths().root.join("tests").join("fixtures").join(rel)
}

fn empty_spec(class: &str, ascendancy: &str, level: u8, milestone: &str) -> BuildSpec {
    BuildSpec {
        meta: MetaSpec {
            slug: format!("test-{}-{}", class.to_ascii_lowercase(), ascendancy.to_ascii_lowercase()),
            milestone: milestone.to_string(),
            profile: "balanced".to_string(),
            core_mechanics: Vec::new(),
            author: None,
            description: None,
        },
        character: CharacterSpec {
            class: class.to_string(),
            ascendancy: ascendancy.to_string(),
            level,
            main_socket_group: 1,
            weapon_set: 1,
        },
        tree: TreeSpec::default(),
        skills: Vec::new(),
        items: Vec::new(),
        runes: BTreeMap::new(),
        starter_gear: StarterGearSpec::default(),
        objective: ObjectiveSpec::default(),
        answers: Vec::new(),
        config: BTreeMap::new(),
        custom_modifier_blocks: Vec::new(),
        spectres: Vec::new(),
        beast_companions: Vec::new(),
        uptime_claims: Vec::new(),
    }
}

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
    let mut visited: BTreeSet<u32> = BTreeSet::new();
    let mut prev: BTreeMap<u32, u32> = BTreeMap::new();
    let mut queue: VecDeque<u32> = VecDeque::new();
    visited.insert(class_start);
    queue.push_back(class_start);

    while let Some(curr) = queue.pop_front() {
        if curr == target {
            let mut path = Vec::new();
            let mut cur = target;
            while cur != class_start {
                path.push(cur);
                cur = prev[&cur];
            }
            path.reverse();
            return Some(path);
        }
        for &nbr in graph.neighbors(curr) {
            if visited.contains(&nbr) {
                continue;
            }
            let Some(n) = graph.node(nbr) else {
                continue;
            };
            if n.is_unallocatable()
                || n.is_blighted
                || n.is_start_node()
                || n.ascendancy_id.is_some()
            {
                continue;
            }
            if !allow_gated
                && (!n.unlock_constraint_nodes.is_empty() || n.variant_requirement.is_some())
            {
                continue;
            }
            visited.insert(nbr);
            prev.insert(nbr, curr);
            queue.push_back(nbr);
        }
    }
    None
}

/// Shortest path inside an ascendancy subgraph from `asc_start` to `target`.
fn shortest_asc_path(graph: &PassiveGraph, asc_id: &str, target: u32) -> Option<Vec<u32>> {
    let asc = graph.ascendancy(asc_id)?;
    let mut visited: BTreeSet<u32> = BTreeSet::new();
    let mut prev: BTreeMap<u32, u32> = BTreeMap::new();
    let mut queue: VecDeque<u32> = VecDeque::new();
    visited.insert(asc.start_node_id);
    queue.push_back(asc.start_node_id);

    while let Some(curr) = queue.pop_front() {
        if curr == target {
            let mut path = Vec::new();
            let mut cur = target;
            while cur != asc.start_node_id {
                path.push(cur);
                cur = prev[&cur];
            }
            path.reverse();
            return Some(path);
        }
        for &nbr in graph.neighbors(curr) {
            if visited.contains(&nbr) {
                continue;
            }
            let Some(n) = graph.node(nbr) else {
                continue;
            };
            if n.is_unallocatable()
                || n.is_blighted
                || n.is_ascendancy_start
                || !graph.node_belongs_to_ascendancy(n, asc)
            {
                continue;
            }
            visited.insert(nbr);
            prev.insert(nbr, curr);
            queue.push_back(nbr);
        }
    }
    None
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

// ---------------------------------------------------------------------------
// 1. Exact Graph Invariant against Live PoB2 `spec.nodes` & `spec.nodes[*].linked`
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct PobGraphDump {
    nodes: Vec<u32>,
    edges: Vec<[u32; 2]>,
    only_image_count: usize,
}

#[test]
fn m3_1_graph_invariant_exact_match_with_pob2_spec_linked() {
    let paths = workspace_paths();
    let graph = shared_graph();
    let stats = graph.stats();

    // Exact §2.3 & §6.4 counts on PassiveGraph.
    assert_eq!(graph.node_count(), 5_422, "exact 5,422 real passive nodes");
    assert_eq!(graph.edge_count(), 5_695, "exact 5,695 cleaned symmetric edges");
    assert_eq!(stats.playable_classes, 10, "10 playable classes (Marauder/Templar excluded)");
    assert_eq!(stats.named_ascendancies, 27, "27 named ascendancies (including Witch3b)");
    assert_eq!(stats.notables, 1_326);
    assert_eq!(stats.keystones, 38);
    assert_eq!(stats.jewel_sockets, 67);
    assert_eq!(stats.masteries, 435);
    assert_eq!(stats.generic_attributes, 305);
    assert_eq!(stats.blighted, 23);
    assert_eq!(stats.free_nodes, 10);
    assert_eq!(stats.variant_nodes, 15);
    assert_eq!(stats.multiple_choice_parents, 1);
    assert_eq!(stats.multiple_choice_options, 3);
    assert_eq!(
        stats.unlock_constraint_nodes + stats.variant_requirement_nodes,
        225,
        "213 node unlockConstraints + 12 variant-effect requirements == 225"
    );
    assert_eq!(stats.blank_placeholders, 4);

    // Marauder and Templar excluded from playable classes; unnamed ascendancies excluded.
    assert!(graph.class("Marauder").is_none());
    assert!(graph.class("Templar").is_none());
    assert!(graph.ascendancy("Shadow3").is_none());
    assert!(graph.ascendancy("Duelist3").is_none());
    assert!(graph.ascendancy("Ranger2").is_none());
    assert!(graph.ascendancy("Druid3").is_none());
    assert!(graph.ascendancy("Witch3b").is_some());

    // Self-loop 35653 and all mastery edges are absent; all 23 blighted nodes have 0 edges.
    assert!(
        !graph.neighbors(35653).contains(&35653),
        "self-loop on node 35653 must be dropped"
    );
    for (id, node) in graph.nodes() {
        if node.is_mastery {
            assert!(
                graph.neighbors(*id).is_empty(),
                "mastery node {id} must have 0 edges"
            );
        }
        if node.is_blighted {
            assert!(
                graph.neighbors(*id).is_empty(),
                "blighted node {id} must have 0 edges"
            );
        }
    }

    // Boot unmodified PoB2 HeadlessWrapper via pinned LuaJIT and extract exact spec.nodes & linked.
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

    let lua_cpath = format!("{}/?.so;;", paths.luautf8_lib_dir().display());
    let out = Command::new(paths.luajit_bin())
        .arg("-e")
        .arg(lua_probe)
        .current_dir(paths.pob2_src_dir())
        .env("LUA_PATH", "../runtime/lua/?.lua;../runtime/lua/?/init.lua;;")
        .env("LUA_CPATH", lua_cpath)
        .env_remove("REGENERATE_MOD_CACHE")
        .env_remove("CI")
        .output()
        .expect("run LuaJIT probe against PoB2");
    assert!(
        out.status.success(),
        "LuaJIT PoB2 graph probe failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    let pob: PobGraphDump =
        serde_json::from_slice(&out.stdout).expect("parse PoB2 graph dump JSON");

    let pob_nodes: BTreeSet<u32> = pob.nodes.into_iter().collect();
    let rust_nodes: BTreeSet<u32> = graph.nodes().keys().copied().collect();
    assert_eq!(pob_nodes.len(), 5_422);
    assert_eq!(pob.only_image_count, 435);
    assert_eq!(
        rust_nodes, pob_nodes,
        "PassiveGraph node IDs must match PoB2 spec.nodes 1:1"
    );

    let pob_edges: BTreeSet<(u32, u32)> = pob.edges.into_iter().map(|[a, b]| (a, b)).collect();
    let rust_edges: BTreeSet<(u32, u32)> = graph.edges().iter().copied().collect();
    assert_eq!(pob_edges.len(), 5_695);
    assert_eq!(
        rust_edges, pob_edges,
        "PassiveGraph undirected edges must match PoB2 spec.nodes[*].linked 1:1"
    );
}

#[test]
fn m3_1_override_pairs_replace_content_without_changing_edges() {
    let graph = shared_graph();

    // Shadow has 35 overrides, Duelist 30, Witch 23 + Witch3b 13.
    assert_eq!(graph.class("Shadow").unwrap().override_pairs.len(), 35);
    assert_eq!(graph.class("Duelist").unwrap().override_pairs.len(), 30);
    assert_eq!(graph.class("Witch").unwrap().override_pairs.len(), 23);
    assert_eq!(graph.ascendancy("Witch3b").unwrap().override_pairs.len(), 13);

    // Apply class then ascendancy overridePairs on Witch + Witch3b (Abyssal Lich).
    let abyssal = graph
        .apply_overrides("Witch", Some("Witch3b"))
        .expect("apply Witch + Witch3b overrides");
    assert_eq!(abyssal.node_count(), graph.node_count());
    assert_eq!(
        abyssal.edges(),
        graph.edges(),
        "overridePairs must never change graph edges"
    );
    // Class override on Witch start path (4739 Spell Damage -> Spell and Minion Damage).
    assert_eq!(graph.node(4739).unwrap().name, "Spell Damage");
    assert_eq!(abyssal.node(4739).unwrap().name, "Spell and Minion Damage");
    assert_eq!(abyssal.neighbors(4739), graph.neighbors(4739));
    // Ascendancy override on Witch3b (23352 Rupture the Soul -> Rupture the Flesh).
    assert_eq!(graph.node(23352).unwrap().name, "Rupture the Soul");
    assert_eq!(abyssal.node(23352).unwrap().name, "Rupture the Flesh");
    assert_eq!(abyssal.neighbors(23352), graph.neighbors(23352));

    // Duelist class override (59915 Projectile Damage -> Attack Damage).
    let duelist_resolved = graph
        .resolve_node(59915, Some("Duelist"), Some("Duelist1"))
        .expect("resolve 59915 for Duelist");
    assert_eq!(graph.node(59915).unwrap().name, "Projectile Damage");
    assert_eq!(duelist_resolved.name, "Attack Damage");

    // Sparse override delta preserves `is_notable` when override omits it (Mercenary 44836).
    let merc_notable = graph
        .resolve_node(44836, Some("Mercenary"), None)
        .expect("resolve 44836 for Mercenary");
    assert!(
        merc_notable.is_notable,
        "sparse skillOverride omitting isNotable must retain base notable flag"
    );
}

// ---------------------------------------------------------------------------
// 2. Shadow & 3-Weapon-Set Duelist Fixture Tests + CLI `poe2lab check-tree`
// ---------------------------------------------------------------------------

#[test]
fn m3_1_shadow_and_triset_duelist_fixtures_pass_validator_and_cli() {
    let paths = workspace_paths();
    let graph = shared_graph();

    // 1. Shadow (Infiltrator, WS0/WS1/WS2, variant override, jewel socket)
    let shadow_toml = fixture_path("regress/shadow_infiltrator_endgame.toml");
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

    // 2. Duelist (Master at Arms, 3 weapon sets via Manifold Master 50042 + Passive Points 34463)
    let duelist_toml = fixture_path("regress/duelist_maa_triset.toml");
    let duelist_spec = BuildSpec::from_file(&duelist_toml).expect("load duelist fixture");
    let duelist_ms = MilestoneContext::for_milestone(&duelist_spec.meta.milestone).unwrap();
    let duelist_grants = EngineTreeGrants::infer_from_tree(graph, &duelist_spec);
    assert_eq!(duelist_grants.extra_points, 1, "34463 grants +1 passive point");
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

    // 3. CLI `poe2lab check-tree <spec> [--milestone M] --json` on both fixtures.
    for (path, expected_ws3) in [(&shadow_toml, 0u64), (&duelist_toml, 5u64)] {
        let out = Command::new(poe2lab_bin())
            .args([
                "--root",
                paths.root.to_str().unwrap(),
                "--json",
                "check-tree",
                path.to_str().unwrap(),
            ])
            .output()
            .expect("run poe2lab check-tree");
        assert!(
            out.status.success(),
            "check-tree should exit 0 on legal fixture {}; stderr={}",
            path.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        let parsed: JsonValue =
            serde_json::from_slice(&out.stdout).expect("parse check-tree JSON");
        assert_eq!(parsed["legal"], true);
        assert_eq!(parsed["violations"].as_array().unwrap().len(), 0);
        assert_eq!(parsed["budget"]["weapon_set_3_used"], expected_ws3);
    }

    // 4. CLI with `--milestone act1` on the endgame Shadow fixture must fail with ASCENDANCY_POINTS_OVERSPENT.
    let out_act1 = Command::new(poe2lab_bin())
        .args([
            "--root",
            paths.root.to_str().unwrap(),
            "--json",
            "check-tree",
            shadow_toml.to_str().unwrap(),
            "--milestone",
            "act1",
        ])
        .output()
        .expect("run check-tree --milestone act1");
    assert!(
        !out_act1.status.success(),
        "endgame Shadow tree should fail Act 1 milestone checks"
    );
    let act1_json: JsonValue =
        serde_json::from_slice(&out_act1.stdout).expect("parse act1 JSON");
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

// ---------------------------------------------------------------------------
// 3. Planted Fault Rejection Tests (All 8 Rules + Structural Pre-Checks)
// ---------------------------------------------------------------------------

#[test]
fn m3_1_planted_faults_rejected_with_specific_codes() {
    let paths = workspace_paths();
    let graph = shared_graph();
    let endgame = MilestoneContext::for_milestone("endgame").unwrap();
    let act1 = MilestoneContext::for_milestone("act1").unwrap();

    let base_shadow = BuildSpec::from_file(&fixture_path("regress/shadow_infiltrator_endgame.toml"))
        .expect("load base shadow");
    let base_duelist = BuildSpec::from_file(&fixture_path("regress/duelist_maa_triset.toml"))
        .expect("load base duelist");

    // --- Rule 1a: Disconnected main-tree node ---
    {
        let mut spec = base_shadow.clone();
        // Pick a distant main-tree node (Warrior start neighbor 3936) not connected to Shadow tree.
        spec.tree.nodes.push(3936);
        let grants = EngineTreeGrants::infer_from_tree(graph, &spec);
        let rep = validate_tree(graph, &spec, &endgame, &grants);
        assert!(!rep.legal);
        assert!(
            rep.violations
                .iter()
                .any(|v| v.rule == 1
                    && v.code == ViolationCode::DisconnectedNode
                    && v.node_ids.contains(&3936)),
            "expected DISCONNECTED_NODE for 3936, got {:?}",
            rep.violations
        );
    }

    // --- Rule 1b: Disconnected ascendancy node ---
    {
        let mut spec = empty_spec("Duelist", "Duelist1", 80, "endgame");
        // Manifold Master 50042 requires 34463 to connect to Duelist1 start 62386.
        spec.tree.nodes.push(50042);
        let grants = EngineTreeGrants::infer_from_tree(graph, &spec);
        assert!(
            !grants.additional_weapon_set,
            "disconnected 50042 must not grant AdditionalWeaponSet"
        );
        let rep = validate_tree(graph, &spec, &endgame, &grants);
        assert!(!rep.legal);
        assert!(
            rep.violations
                .iter()
                .any(|v| v.rule == 1
                    && v.code == ViolationCode::DisconnectedNode
                    && v.node_ids.contains(&50042)),
            "expected DISCONNECTED_NODE for ascendancy node 50042, got {:?}",
            rep.violations
        );
    }

    // --- Rule 1c: Wrong weapon-set path (Set 2 node behind Set 1 node) ---
    {
        let mut spec = empty_spec("Shadow", "Shadow2", 80, "endgame");
        // 44683 (Shadow start) -> 10364 (WS1) -> neighbor of 10364 in WS2 (not adjacent to start).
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
            rep.violations
                .iter()
                .any(|v| v.rule == 1
                    && v.code == ViolationCode::WeaponSetPathViolation
                    && v.node_ids.contains(&ws2_node)),
            "expected WEAPON_SET_PATH_VIOLATION for Set 2 node {ws2_node} behind Set 1 node, got {:?}",
            rep.violations
        );
    }

    // --- Rule 1d: Wrong weapon-set path (Set 0 node behind Set 1 node) ---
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
            rep.violations
                .iter()
                .any(|v| v.rule == 1
                    && v.code == ViolationCode::WeaponSetPathViolation
                    && v.node_ids.contains(&set0_behind)),
            "expected WEAPON_SET_PATH_VIOLATION for Set 0 node {set0_behind} behind Set 1, got {:?}",
            rep.violations
        );
    }

    // --- Rule 2: Global nodes (Keystone, Jewel Socket, Ascendancy) placed in Weapon Set ---
    {
        // 2a. Jewel socket 32671 moved from Set 0 to WS1 in Shadow fixture.
        let mut spec = base_shadow.clone();
        spec.tree.nodes.retain(|&id| id != 32671);
        spec.tree.weapon_set_1.push(32671);
        let grants = EngineTreeGrants::infer_from_tree(graph, &spec);
        let rep = validate_tree(graph, &spec, &endgame, &grants);
        assert!(!rep.legal);
        assert!(
            rep.violations
                .iter()
                .any(|v| v.rule == 2
                    && v.code == ViolationCode::GlobalNodeInWeaponSet
                    && v.node_ids.contains(&32671)),
            "expected GLOBAL_NODE_IN_WEAPON_SET for jewel socket 32671, got {:?}",
            rep.violations
        );

        // 2b. Keystone in WS1.
        let ks_id = graph
            .nodes()
            .values()
            .filter(|n| n.is_keystone && !n.is_blighted)
            .filter_map(|n| shortest_main_path(graph, 44683, n.skill_id, false).map(|p| (n.skill_id, p)))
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

        // 2c. Ascendancy node in WS2.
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

    // --- Rule 3: Point budget overspend (total, per-weapon-set, and strict_ws_pool toggle) ---
    {
        // 3a. Total passive point overspend: level 50 Shadow (cap = 49 + 24 = 73) with 90 points used.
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

        // 3b. Per-weapon-set cap overspend: Act 1 (Q = 4, C = 0 -> ws_cap = 4) with 5 WS1 nodes.
        let mut ws_over = empty_spec("Shadow", "", 30, "act1");
        // Build a legal 5-node WS1 chain from Shadow start 44683.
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

        // 3c. `strict_ws_pool` toggle: Shadow at level 80 (level-1 = 79, Q = 24 -> total_cap = 103,
        //     strict_main_cap = 79) with m = 86, w1 = 4, w2 = 4 -> total = 90 <= 103,
        //     but m = 86 > 79 fails ONLY when strict_ws_pool = true!
        let mut strict_spec = base_shadow.clone();
        strict_spec.character.level = 80;
        let grants_strict = EngineTreeGrants::infer_from_tree_with_strict(graph, &strict_spec, true);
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

    // --- Rule 4: Weapon Set 3 without AdditionalWeaponSet grant ---
    {
        let mut spec = base_shadow.clone();
        // Move a valid WS2 leaf into WS3 on a Shadow (no Manifold Master).
        let moved = spec.tree.weapon_set_2.pop().unwrap();
        spec.tree.weapon_set_3.push(moved);
        // Make sure moved node is directly connected to Set 0 so Rule 1 doesn't mask Rule 4.
        spec.tree.weapon_set_3.clear();
        let adj_ws3 = graph
            .neighbors(44683)
            .iter()
            .copied()
            .find(|&n| {
                !spec.tree.nodes.contains(&n)
                    && !spec.tree.weapon_set_1.contains(&n)
                    && !spec.tree.weapon_set_2.contains(&n)
                    && graph
                        .node(n)
                        .is_some_and(|nd| !nd.is_global_only() && !nd.is_unallocatable())
            });
        // Even if both Shadow start neighbors (10364, 52980) are in Set 0, move one WS1 node directly connected to Set 0.
        let ws3_candidate = adj_ws3.unwrap_or_else(|| spec.tree.weapon_set_1.remove(0));
        spec.tree.weapon_set_3.push(ws3_candidate);
        let grants = EngineTreeGrants::infer_from_tree(graph, &spec);
        assert!(!grants.additional_weapon_set);
        let rep = validate_tree(graph, &spec, &endgame, &grants);
        assert!(!rep.legal);
        assert!(
            rep.violations
                .iter()
                .any(|v| v.rule == 4
                    && v.code == ViolationCode::WeaponSet3NotUnlocked
                    && v.node_ids.contains(&ws3_candidate)),
            "expected WEAPON_SET_3_NOT_UNLOCKED, got {:?}",
            rep.violations
        );
    }

    // --- Rule 5: Ascendancy point budget, isFree / MCO zero-cost, and Weapon Mastery cap ---
    {
        // 5a. Overspend ascendancy points (>8) on Duelist1.
        let mut over_asc = base_duelist.clone();
        // base_duelist has 4 asc nodes (34463, 42459, 45394, 50042). Add 5 more paid nodes = 9 > 8:
        // 30726 (variant), 1276, 57008 (variant), 27144, 34566 -> 9 paid ascendancy points.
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

        // 5b. 8 paid ascendancy nodes + 3 free Weapon Masteries + 1 free MultipleChoiceOption -> LEGAL!
        let mut free_and_mco = base_duelist.clone();
        // 4 existing + 30726 + 27144 + 34566 + 1276 = 8 paid asc points.
        // Plus 3 free Weapon Masteries (8478, 13437, 18262) + 1 free MCO (37 Maraketh Artefacts).
        free_and_mco.tree.nodes.extend([
            30726, 27144, 34566, 1276, 8478, 13437, 18262, 37,
        ]);
        assign_missing_variants(graph, &mut free_and_mco);
        let grants = EngineTreeGrants::infer_from_tree(graph, &free_and_mco);
        let rep_ok = validate_tree(graph, &free_and_mco, &endgame, &grants);
        assert!(
            rep_ok.legal,
            "8 paid + 3 free Weapon Masteries + 1 MCO must be legal; violations: {:?}",
            rep_ok.violations
        );
        assert_eq!(rep_ok.budget.ascendancy_points_used, 8);
        assert_eq!(rep_ok.budget.free_nodes_allocated, 3);
        assert_eq!(rep_ok.budget.multiple_choice_options_allocated, 1);

        // 5c. 4 free Weapon Masteries exceeds Master at Arms stat-text limit of 3 (1 per Weapon Set).
        let mut too_many_wm = free_and_mco.clone();
        too_many_wm.tree.nodes.push(18378); // 4th Weapon Mastery
        let grants = EngineTreeGrants::infer_from_tree(graph, &too_many_wm);
        let rep_wm = validate_tree(graph, &too_many_wm, &endgame, &grants);
        assert!(!rep_wm.legal);
        assert!(
            rep_wm.has_code(ViolationCode::WeaponMasteryLimitExceeded),
            "expected WEAPON_MASTERY_LIMIT_EXCEEDED for 4 Weapon Masteries, got {:?}",
            rep_wm.violations
        );
    }

    // --- Rule 6: unlockConstraint gates & variantRequirement gates ---
    {
        // 6a. Oracle-gated non-mastery node (requires Druid1 node 5571) allocated on a Shadow.
        let (oracle_gated_id, path_to_gated) = graph
            .nodes()
            .values()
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
            rep.violations
                .iter()
                .any(|v| v.rule == 6
                    && v.code == ViolationCode::UnlockConstraintUnmet
                    && v.node_ids.contains(&oracle_gated_id)),
            "expected UNLOCK_CONSTRAINT_UNMET for Oracle-gated node {oracle_gated_id}, got {:?}",
            rep.violations
        );

        // 6a-ii. Same Oracle-gated node on a Druid/Oracle WITH 5571 allocated is LEGAL!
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

        // 6a-iii. Huntress2 (Spirit Walker) Sacred Unity (28254): isFree=true AND unlockConstraint=[41401, 62743, 46070].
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

        // 6b. Non-Oracle multi-node gate: 22247 (Vial of Tainted Blood) requires BOTH 8827 and 6475.
        let path_to_6475 =
            shortest_main_path(graph, 50986, 6475, false).expect("path from Duelist to 6475");
        let mut partial_gate = empty_spec("Duelist", "", 95, "endgame");
        partial_gate.tree.nodes = path_to_6475;
        partial_gate.tree.nodes.retain(|&id| id != 8827);
        partial_gate.tree.nodes.push(22247); // connected via 6475, missing 8827!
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

        // Adding 8827 satisfies the gate!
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

        // 6c. Variant requirement gate: Duelist1 52449 (Forged in Pain) requires 635 with effect 19007 (Redblade).
        let mut var_gate = empty_spec("Duelist", "Duelist1", 80, "endgame");
        var_gate.tree.nodes.extend([42459, 635, 52449]);
        var_gate.tree.variants.insert(635, 19993); // Wrong Warband (Mutewind instead of Redblade)!
        let rep_vg = validate_tree(graph, &var_gate, &endgame, &EngineTreeGrants::default());
        assert!(!rep_vg.legal);
        assert!(
            rep_vg.violations.iter().any(|v| v.rule == 6
                && v.code == ViolationCode::VariantRequirementUnmet
                && v.node_ids.contains(&52449)),
            "expected VARIANT_REQUIREMENT_UNMET for 52449 under Mutewind, got {:?}",
            rep_vg.violations
        );
        // Switching 635 to 19007 (Redblade) makes it legal!
        var_gate.tree.variants.insert(635, 19007);
        let rep_vg_ok = validate_tree(graph, &var_gate, &endgame, &EngineTreeGrants::default());
        assert!(
            rep_vg_ok.legal,
            "52449 with 635=19007 (Redblade) should be legal; got {:?}",
            rep_vg_ok.violations
        );
    }

    // --- Rule 7: Choices (generic attribute, variant, multiple-choice parent) ---
    {
        // 7a. Unassigned generic attribute node (drop 4203 from Shadow fixture).
        let mut spec = base_shadow.clone();
        spec.tree.attributes.str.retain(|&id| id != 4203);
        let grants = EngineTreeGrants::infer_from_tree(graph, &spec);
        let rep = validate_tree(graph, &spec, &endgame, &grants);
        assert!(!rep.legal);
        assert!(
            rep.violations
                .iter()
                .any(|v| v.rule == 7
                    && v.code == ViolationCode::UnassignedAttributeNode
                    && v.node_ids.contains(&4203)),
            "expected UNASSIGNED_ATTRIBUTE_NODE for 4203, got {:?}",
            rep.violations
        );

        // 7b. Conflicting attribute choice (4203 in both str and dex).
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

        // 7c. Missing variant choice (remove 42151 from tree.variants).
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

        // 7d. Invalid variant effect ID on 42151.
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

        // 7e. Multiple-choice parent 34566 with TWO options (37 and 1718) allocated.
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

    // --- Rule 8: Item-granted (`isBlighted`) nodes never appear in tree.nodes ---
    {
        let mut blighted_notable = base_shadow.clone();
        blighted_notable.tree.nodes.push(3663); // Kaom's Blessing (isBlighted notable)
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
        blighted_socket.tree.nodes.push(11184); // Zarokh's Gift (isBlighted socket)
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

    // --- Structural pre-checks: unplayable class, mastery, Warband blank placeholder, CLI error exit ---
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
            .values()
            .find(|n| n.is_mastery)
            .expect("mastery node exists")
            .skill_id;
        let mut mastery_spec = empty_spec("Shadow", "", 50, "endgame");
        mastery_spec.tree.nodes.push(mastery_id);
        let rep_mas = validate_tree(graph, &mastery_spec, &endgame, &EngineTreeGrants::default());
        assert!(!rep_mas.legal);
        assert!(rep_mas.has_code(ViolationCode::UnallocatableNode));

        // Blank Warband placeholder 65349 (which PoB2 always deallocates).
        let mut blank_spec = empty_spec("Duelist", "Duelist1", 80, "endgame");
        blank_spec.tree.nodes.extend([42459, 635, 65349]);
        blank_spec.tree.variants.insert(635, 19007);
        let rep_bl = validate_tree(graph, &blank_spec, &endgame, &EngineTreeGrants::default());
        assert!(!rep_bl.legal);
        assert!(
            rep_bl.violations.iter().any(|v| v.code == ViolationCode::UnallocatableNode
                && v.node_ids.contains(&65349)),
            "expected UNALLOCATABLE_NODE for Warband blank placeholder 65349, got {:?}",
            rep_bl.violations
        );

        // Verify CLI reports structured JSON violations and exits non-zero on a planted-fault TOML.
        let tmp = tempdir().expect("tempdir");
        let bad_path = tmp.path().join("faulty.toml");
        let mut bad_spec = base_shadow.clone();
        bad_spec.tree.nodes.push(3936); // disconnected
        bad_spec.tree.nodes.push(3663); // blighted
        bad_spec.tree.attributes.str.retain(|&id| id != 4203); // unassigned attribute
        fs::write(&bad_path, bad_spec.to_toml_string().unwrap()).expect("write faulty.toml");

        let cli_out = Command::new(poe2lab_bin())
            .args([
                "--root",
                paths.root.to_str().unwrap(),
                "--json",
                "check-tree",
                bad_path.to_str().unwrap(),
            ])
            .output()
            .expect("run check-tree on faulty.toml");
        assert!(!cli_out.status.success());
        let json: JsonValue =
            serde_json::from_slice(&cli_out.stdout).expect("parse faulty check-tree JSON");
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

// ---------------------------------------------------------------------------
// 4. Seeded Random Legal Tree Fuzz Test against Live `pob2_worker`
// ---------------------------------------------------------------------------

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

    // 1. Grow ascendancy tree first so any ExtraPoints, C, AdditionalWeaponSet, Oracle 5571,
    //    or Path Seeker AlternateClassStart are known before main-tree generation.
    if let Some(asc) = asc_info {
        let mut asc_alloc: BTreeSet<u32> = BTreeSet::new();
        asc_alloc.insert(asc.start_node_id);

        // Apply any forced variant selections first (e.g. Path Seeker or Lessons in War).
        for &(nid, eff_id) in scenario.force_variants {
            spec.tree.variants.insert(nid, eff_id);
        }

        // Allocate shortest paths to any forced ascendancy nodes (e.g. 50042, 5571, 16433).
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
                        let choice = &node.variant_effects[rng.gen_range(node.variant_effects.len())];
                        spec.tree.variants.insert(nid, choice.effect_id);
                    }
                }
            }
        }

        // Grow random connected ascendancy nodes up to `scenario.target_asc_paid`.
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
                    // Respect unlockConstraint & variantRequirement gates.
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
                    // Respect multiple-choice parent ≤1 option limit.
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
                    // Respect Master at Arms Weapon Mastery cap (≤3).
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

    // Infer grants earned from ascendancy before growing the main tree.
    let milestone = MilestoneContext::for_milestone(scenario.milestone).unwrap();
    let asc_grants = EngineTreeGrants::infer_from_tree(graph, &spec);

    let level_points = u32::from(scenario.level).saturating_sub(1);
    let q = u32::from(milestone.quest_weapon_set_points);
    let e = asc_grants.extra_points;
    let c = asc_grants.passive_points_to_weapon_set_points;
    let total_cap = (level_points + q + e) as usize;
    let ws_cap = (q + c) as usize;
    let strict_main_cap = (level_points + e).saturating_sub(c) as usize;

    let max_ws_budget = scenario.target_ws_per_set.min(ws_cap);
    let max_set0_budget = scenario
        .target_set0
        .min(strict_main_cap)
        .min(total_cap.saturating_sub(max_ws_budget));

    // 2. Grow connected main-tree Set 0 nodes from class start (+ any AlternateClassStart).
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
                if node.unlock_constraint_ascendancy.as_deref().is_some_and(|req_asc| {
                    asc_info.is_none_or(|a| a.id != req_asc && a.base_ascendancy_id != req_asc)
                }) {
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

    // 3. Grow disjoint Weapon Set branches (WS1, WS2, and WS3 when AdditionalWeaponSet is active).
    let num_sets: u8 = if asc_grants.additional_weapon_set {
        3
    } else {
        2
    };
    let mut ws_lists: [Vec<u32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut ws_targets = [0usize; 3];
    for (set_idx, target) in ws_targets
        .iter_mut()
        .enumerate()
        .take(num_sets as usize)
    {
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
                    // Rule 2: no global nodes (keystones, jewel sockets, ascendancy, starts) in WS1..3.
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
                    if node.unlock_constraint_ascendancy.as_deref().is_some_and(|req_asc| {
                        asc_info.is_none_or(|a| a.id != req_asc && a.base_ascendancy_id != req_asc)
                    }) {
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

    // If balanced weapon sets requested, trim all active weapon sets to equal length so PoB2
    // does not even emit the informational "You have N Weapon set K passives available" line.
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

    // 4. Assign every allocated generic attribute node (Rule 7).
    assign_all_generic_attributes(graph, &mut spec);
    spec
}

#[test]
fn m3_1_seeded_random_legal_trees_load_cleanly_in_pob2_worker() {
    let paths = workspace_paths();
    let graph = shared_graph();
    let mut rng = SplitMix64::new(0x00C0_FFEE_2026_1212);

    let scenarios: &[FuzzScenario] = &[
        // Shadow / Assassin (endgame, balanced WS1/WS2)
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
        // Shadow / Infiltrator (early-maps, balanced WS1/WS2)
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
        // Duelist / Master at Arms with 3 weapon sets (Manifold Master 50042 + Lessons in War Redblade)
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
        // Duelist / Master at Arms with Traditions of Combat (multiple choice) + 3 sets + free Weapon Masteries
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
        // Duelist / Knight (act6)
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
        // Witch / Abyssal Lich (Witch3b overridePairs ascendancy)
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
        // Druid / Oracle with 5571 (The Unseen Path) unlocking Oracle-gated nodes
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
        // Ranger / Pathfinder with Path Seeker (16433) -> Path of the Sorceress (+4 ExtraPoints & AlternateClassStart)
        FuzzScenario {
            class: "Ranger",
            ascendancy: "Ranger3",
            level: 92,
            milestone: "endgame",
            target_set0: 70,
            target_ws_per_set: 8,
            balance_weapon_sets: true,
            force_asc_nodes: &[16433],
            force_variants: &[(16433, 12795)],
            target_asc_paid: 8,
        },
        // Warrior / Smith of Kitava (free node 9988)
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
        // Mercenary / Witchhunter (Weapon Master 8272: C = 100, strict_main_cap = 0 -> pure WS1/WS2)
        FuzzScenario {
            class: "Mercenary",
            ascendancy: "Mercenary2",
            level: 92,
            milestone: "endgame",
            target_set0: 0,
            target_ws_per_set: 45,
            balance_weapon_sets: true,
            force_asc_nodes: &[8272],
            force_variants: &[],
            target_asc_paid: 8,
        },
        // Act 1 low-level unascended Sorceress (Q = 4, asc_cap = 0)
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
        // Unbalanced WS1/WS2 Monk (Acolyte of Chayula) — tests zero overspend warnings & zero drops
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

    let mut sup = PobSupervisor::new(
        paths.clone(),
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("boot persistent PoB2 worker for fuzz suite");

    let mut total_tested = 0usize;
    for (s_idx, scenario) in scenarios.iter().enumerate() {
        // Run 2 independent seeds per scenario (24 diverse randomized trees total).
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

            // Check zero point overspend warnings (and strictly zero warnings on balanced trees).
            let overspend_warnings: Vec<&String> = applied
                .warnings
                .iter()
                .filter(|w| w.contains("too many"))
                .collect();
            assert!(
                overspend_warnings.is_empty(),
                "scenario #{s_idx} ({}/{}) trial {trial}: PoB2 emitted point overspend warnings: {:?}",
                scenario.class, scenario.ascendancy, overspend_warnings
            );
            if scenario.balance_weapon_sets {
                assert!(
                    applied.warnings.is_empty(),
                    "scenario #{s_idx} ({}/{}) trial {trial}: expected 0 warnings on balanced tree, got {:?}",
                    scenario.class, scenario.ascendancy, applied.warnings
                );
            }

            // Cross-check statically inferred ExtraPoints and PassivePointsToWeaponSetPoints
            // against live PoB2 mainOutput on every generated tree!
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
                grants.passive_points_to_weapon_set_points, pob_conv,
                "scenario #{s_idx} ({}/{}) trial {trial}: inferred PassivePointsToWeaponSetPoints ({}) != PoB2 ({})",
                scenario.class, scenario.ascendancy, grants.passive_points_to_weapon_set_points, pob_conv
            );

            total_tested += 1;
        }
    }

    assert_eq!(total_tested, scenarios.len() * 2);

    // Extra verification: Pathfinder with Path Seeker (16433 = 12795 Path of the Sorceress)
    // allocating a branch connected ONLY to Sorceress start (54447) — proves AlternateClassStart
    // passes both `validate_tree` and live `pob2_worker` with 0 dropped nodes and E = 4 (+ any small point nodes).
    {
        let milestone = MilestoneContext::for_milestone("endgame").unwrap();
        let mut pf = empty_spec("Ranger", "Ranger3", 92, "endgame");
        let asc_path = shortest_asc_path(graph, "Ranger3", 16433).expect("asc path to 16433");
        pf.tree.nodes.extend(asc_path);
        pf.tree.variants.insert(16433, 12795); // Path of the Sorceress (+4 pts, Sorceress start 54447)
        // Add 3 nodes starting directly from Sorceress start 54447 (NOT connected to Ranger start 50459!).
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

    sup.shutdown().expect("clean worker shutdown");
}
