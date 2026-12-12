use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use poe2lab::buildspec::{
    AilmentAnswer, BuildSpec, CharacterSpec, GemSpec, ItemSpec, MetaSpec,
    ObjectiveSpec, SkillGroup, StarterGearSpec, TreeSpec, buildspec_to_xml,
};
use poe2lab::config::WorkspacePaths;
use poe2lab::db::{IndexDb, default_db_path};
use poe2lab::eval::InputFormat;
use poe2lab::guardrails::{
    GuardrailsFile, MilestonesFile, OutputKeyRegistry, StarterGearProfileFile,
    primary_skill_group_for_ws,
};
use poe2lab::optimizer::{
    AnointOptions, AscendancyMode, GreedyFillConfig, ObjectiveMetrics, OptimizeOptions,
    SensitivityOptions, SolveTreeOptions, SupportRankOptions, boss_scoring_spec, greedy_fill,
    optimize_spec_with_supervisor, rank_supports, run_optimize, run_sensitivity_report,
    run_solve_tree, solve_tree_with_supervisor, write_buildspec_file,
};
use poe2lab::pob::PobSupervisor;
use poe2lab::tree::{
    EngineTreeGrants, PassiveGraph, ViolationCode, WeaponSetSplitOptions,
    enumerate_set0_leaf_branches, validate_tree,
};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::Value as JsonValue;
use tempfile::tempdir;

fn workspace_paths() -> WorkspacePaths {
    WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("discover workspace root")
}

fn poe2lab_bin() -> &'static str {
    env!("CARGO_BIN_EXE_poe2lab")
}

fn load_fixture_spec(rel: &str) -> BuildSpec {
    let path = workspace_paths().root.join(rel);
    BuildSpec::from_file(&path).unwrap_or_else(|e| panic!("failed to load {rel}: {e}"))
}

fn spawn_supervisor() -> PobSupervisor {
    PobSupervisor::new(
        workspace_paths(),
        Duration::from_secs(30),
        Duration::from_secs(60),
    )
    .expect("spawn PoB2 worker supervisor")
}

/// Clean, honest, 100%-parsed Level 62 Act 6 Warrior spec with an EMPTY initial passive tree
/// (`tree.nodes = []`) and ONLY `tree.required = [7721, 32416]` (Relentless + Sturdy Metal),
/// exercising the §7 Milestone 5 criterion: "From a spec with required nodes, `optimize` returns
/// the same legal tree for the same seed; that tree passes the audit in starter and target gear;
/// it beats the backbone-only tree on the objective at equal points."
fn clean_act6_warrior_required_only_spec() -> BuildSpec {
    BuildSpec {
        meta: MetaSpec {
            slug: "m5-act6-warrior".to_string(),
            milestone: "act6".to_string(),
            profile: "balanced".to_string(),
            core_mechanics: vec!["passive:7721".to_string(), "passive:32416".to_string()],
            author: Some("poe2lab-m5-test".to_string()),
            description: Some(
                "Clean Act 6 Warrior spec with required nodes only for Milestone 5 optimization tests"
                    .to_string(),
            ),
        },
        character: CharacterSpec {
            class: "Warrior".to_string(),
            ascendancy: String::new(),
            level: 62,
            main_socket_group: 1,
            weapon_set: 1,
        },
        tree: TreeSpec {
            required: vec![7721, 32416],
            ..Default::default()
        },
        skills: vec![
            SkillGroup {
                role: "clear_primary".to_string(),
                enabled: true,
                sets: vec![1],
                full_dps: true,
                label: Some("Mace Strike".to_string()),
                slot: None,
                source: None,
                group_count: None,
                main_active_skill: 1,
                gems: vec![
                    GemSpec {
                        id: "Metadata/Items/Gem/SkillGemPlayerDefault1HMace".to_string(),
                        level: 14,
                        quality: 0,
                        enabled: true,
                        ..Default::default()
                    },
                    GemSpec {
                        id: "Metadata/Items/Gems/SupportGemHeavySwing".to_string(),
                        level: 1,
                        quality: 0,
                        enabled: true,
                        ..Default::default()
                    },
                ],
            },
            SkillGroup {
                role: "movement".to_string(),
                enabled: true,
                sets: vec![1],
                full_dps: false,
                label: Some("Leap Slam".to_string()),
                slot: None,
                source: None,
                group_count: None,
                main_active_skill: 1,
                gems: vec![GemSpec {
                    id: "Metadata/Items/Gems/SkillGemLeapSlam".to_string(),
                    level: 10,
                    quality: 0,
                    enabled: true,
                    ..Default::default()
                }],
            },
        ],
        items: vec![
            ItemSpec {
                key: "mace-1".to_string(),
                slot: Some("Weapon 1".to_string()),
                raw: r#"Rarity: RARE
Iron Breaker
Torment Club
Quality: 10
Implicits: 0
90% increased Physical Damage
Adds 14 to 24 Physical Damage
12% increased Attack Speed
"#
                .to_string(),
                active: false,
                note: None,
                variant: None,
                variant_alts: Vec::new(),
                build_enabler: false,
            },
            ItemSpec {
                key: "shield-1".to_string(),
                slot: Some("Weapon 2".to_string()),
                raw: r#"Rarity: RARE
Bulwark Wall
Goldworked Tower Shield
Quality: 10
Implicits: 0
+140 to maximum Life
+150 to Armour
65% increased Armour
+28% to Fire Resistance
+28% to Cold Resistance
"#
                .to_string(),
                active: false,
                note: None,
                variant: None,
                variant_alts: Vec::new(),
                build_enabler: false,
            },
            ItemSpec {
                key: "helm".to_string(),
                slot: Some("Helmet".to_string()),
                raw: r#"Rarity: RARE
Guard Helm
Guardian Greathelm
Quality: 10
Implicits: 0
+110 to maximum Life
60% increased Armour
+30% to Fire Resistance
+30% to Lightning Resistance
"#
                .to_string(),
                active: false,
                note: None,
                variant: None,
                variant_alts: Vec::new(),
                build_enabler: false,
            },
            ItemSpec {
                key: "body".to_string(),
                slot: Some("Body Armour".to_string()),
                raw: r#"Rarity: RARE
Bastion Plate
Stone Cuirass
Quality: 10
Implicits: 0
+180 to maximum Life
+180 to Armour
70% increased Armour
+32% to Cold Resistance
+32% to Lightning Resistance
"#
                .to_string(),
                active: false,
                note: None,
                variant: None,
                variant_alts: Vec::new(),
                build_enabler: false,
            },
            ItemSpec {
                key: "gloves".to_string(),
                slot: Some("Gloves".to_string()),
                raw: r#"Rarity: RARE
Titan Grips
Destroyer Mitts
Quality: 10
Implicits: 0
+95 to maximum Life
55% increased Armour
+28% to Fire Resistance
+28% to Cold Resistance
"#
                .to_string(),
                active: false,
                note: None,
                variant: None,
                variant_alts: Vec::new(),
                build_enabler: false,
            },
            ItemSpec {
                key: "boots".to_string(),
                slot: Some("Boots".to_string()),
                raw: r#"Rarity: RARE
March Greaves
Totemic Greaves
Quality: 10
Implicits: 0
20% increased Movement Speed
+95 to maximum Life
+28% to Lightning Resistance
+28% to Fire Resistance
"#
                .to_string(),
                active: false,
                note: None,
                variant: None,
                variant_alts: Vec::new(),
                build_enabler: false,
            },
            ItemSpec {
                key: "amulet".to_string(),
                slot: Some("Amulet".to_string()),
                raw: r#"Rarity: RARE
Heart Pendant
Crimson Amulet
Implicits: 1
3 Life Regeneration per second
+90 to maximum Life
+18 to Strength
+26% to Cold Resistance
+26% to Lightning Resistance
"#
                .to_string(),
                active: false,
                note: None,
                variant: None,
                variant_alts: Vec::new(),
                build_enabler: false,
            },
            ItemSpec {
                key: "ring-1".to_string(),
                slot: Some("Ring 1".to_string()),
                raw: r#"Rarity: RARE
Stone Band
Prismatic Ring
Implicits: 1
+10% to all Elemental Resistances
+85 to maximum Life
+26% to Fire Resistance
+26% to Cold Resistance
"#
                .to_string(),
                active: false,
                note: None,
                variant: None,
                variant_alts: Vec::new(),
                build_enabler: false,
            },
            ItemSpec {
                key: "ring-2".to_string(),
                slot: Some("Ring 2".to_string()),
                raw: r#"Rarity: RARE
Venom Loop
Amethyst Ring
Implicits: 1
+12% to Chaos Resistance
+85 to maximum Life
+26% to Lightning Resistance
+16% to Chaos Resistance
"#
                .to_string(),
                active: false,
                note: None,
                variant: None,
                variant_alts: Vec::new(),
                build_enabler: false,
            },
            ItemSpec {
                key: "belt".to_string(),
                slot: Some("Belt".to_string()),
                raw: r#"Rarity: RARE
Iron Sash
Heavy Belt
Implicits: 2
Has 2 Charm Slots
25% increased Stun Threshold
+100 to maximum Life
+28% to Fire Resistance
+28% to Cold Resistance
"#
                .to_string(),
                active: false,
                note: None,
                variant: None,
                variant_alts: Vec::new(),
                build_enabler: false,
            },
            ItemSpec {
                key: "flask-life".to_string(),
                slot: Some("Flask 1".to_string()),
                raw: "Rarity: NORMAL\nUltimate Life Flask\nQuality: 10\n".to_string(),
                active: false,
                note: None,
                variant: None,
                variant_alts: Vec::new(),
                build_enabler: false,
            },
            ItemSpec {
                key: "charm-freeze".to_string(),
                slot: Some("Charm 1".to_string()),
                raw: "Rarity: NORMAL\nThawing Charm\nImplicits: 1\nUsed when you become Frozen\n"
                    .to_string(),
                active: false,
                note: None,
                variant: None,
                variant_alts: Vec::new(),
                build_enabler: false,
            },
            ItemSpec {
                key: "charm-bleed".to_string(),
                slot: Some("Charm 2".to_string()),
                raw: "Rarity: NORMAL\nStaunching Charm\nImplicits: 1\nUsed when you start Bleeding\n"
                    .to_string(),
                active: false,
                note: None,
                variant: None,
                variant_alts: Vec::new(),
                build_enabler: false,
            },
        ],
        runes: BTreeMap::new(),
        starter_gear: StarterGearSpec {
            priorities: vec![
                "maximum Life".to_string(),
                "elemental resistances".to_string(),
                "armour".to_string(),
                "chaos resistance".to_string(),
                "attributes".to_string(),
            ],
        },
        objective: ObjectiveSpec {
            clear_dps_floor: 400.0,
        },
        answers: vec![
            AilmentAnswer {
                ailment: "freeze".to_string(),
                kind: "charm".to_string(),
                item: Some("charm-freeze".to_string()),
                id: None,
                notes: None,
            },
            AilmentAnswer {
                ailment: "bleed".to_string(),
                kind: "charm".to_string(),
                item: Some("charm-bleed".to_string()),
                id: None,
                notes: None,
            },
        ],
        config: BTreeMap::new(),
        custom_modifier_blocks: Vec::new(),
        spectres: Vec::new(),
        beast_companions: Vec::new(),
        uptime_claims: Vec::new(),
    }
}

/// Expands a Steiner backbone to exactly `target_main_points` Set-0 main-tree passives via
/// unguided BFS from class start (for equal-point objective comparison against `optimize`).
fn expand_backbone_bfs_to_points(
    graph: &PassiveGraph,
    backbone_spec: &BuildSpec,
    target_main_points: u32,
) -> BuildSpec {
    let mut spec = backbone_spec.clone();
    let class_info = graph.class(&spec.character.class).expect("valid class");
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
                    spec.tree.attributes.str.push(v);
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
    spec
}

#[test]
fn test_optimize_end_to_end_seeded_reproducible_full_audit_and_beats_backbone() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let db = IndexDb::open_readonly(&default_db_path(&paths)).expect("open poe2.db");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output_keys.json");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones.toml");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails.toml");
    let starter_profiles =
        StarterGearProfileFile::load_from_workspace(&paths).expect("load starter_gear.toml");

    let base_spec = clean_act6_warrior_required_only_spec();
    let mut sup = spawn_supervisor();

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
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
        "m5-act6-warrior.toml".to_string(),
        InputFormat::BuildSpecToml,
        &base_spec,
        &opts,
    )
    .expect("optimize run 1");

    let run2 = optimize_spec_with_supervisor(
        &paths,
        &mut sup,
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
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
    let obj = run1.objective.as_ref().expect("objective comparison present");
    assert!(obj.passed_starter_audit, "Pass 3 starter gear audit must pass");
    assert!(obj.passed_target_audit, "target gear audit must pass");
    assert!(obj.passed_full_audit, "full audit must pass");
    assert!(obj.beats_backbone, "optimized tree must beat raw Steiner backbone");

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
    let backbone_spec = backbone.apply_to_spec(&base_spec, &graph);
    let eq_points = run1.tree_legality.budget.main_set0_used;
    let equal_pt_spec = expand_backbone_bfs_to_points(&graph, &backbone_spec, eq_points);
    let equal_pt_grants = EngineTreeGrants::infer_from_tree_with_strict(&graph, &equal_pt_spec, true);
    let equal_pt_leg = validate_tree(&graph, &equal_pt_spec, &act6_ctx, &equal_pt_grants);
    assert!(equal_pt_leg.legal);
    assert_eq!(equal_pt_leg.budget.main_set0_used, eq_points);

    let eq_boss = boss_scoring_spec(&equal_pt_spec);
    let eq_xml = buildspec_to_xml(&eq_boss, &act6_ctx).expect("render equal-point XML");
    sup.load_xml(&eq_xml).expect("load equal-point baseline");
    let primary_ws = eq_boss.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(&eq_boss, primary_ws);
    let eq_eval = sup.eval(Some(primary_ws), Some(primary_group)).expect("eval equal-point");
    let eq_boss_dps = keys.require_f64(&eq_eval, "FullDPS").expect("FullDPS");

    assert!(
        obj.final_metrics.boss_full_dps > eq_boss_dps * 1.10,
        "optimized build ({:.1} Boss FullDPS at {} pts) must handily beat equal-point BFS backbone ({:.1} Boss FullDPS at {} pts)",
        obj.final_metrics.boss_full_dps,
        eq_points,
        eq_boss_dps,
        eq_points
    );

    // 6. Verify BuildSpec TOML & JSON serialization round-trip via `write_buildspec_file`.
    let tmp = tempdir().expect("tempdir");
    let out_toml = tmp.path().join("optimized.toml");
    let out_json = tmp.path().join("optimized.json");
    write_buildspec_file(&run1.spec, &out_toml).expect("write TOML");
    write_buildspec_file(&run1.spec, &out_json).expect("write JSON");
    let reloaded_toml = BuildSpec::from_file(&out_toml).expect("reload written TOML");
    let reloaded_json = BuildSpec::from_file(&out_json).expect("reload written JSON");
    assert_eq!(reloaded_toml.tree, run1.spec.tree);
    assert_eq!(reloaded_json.tree, run1.spec.tree);

    let _ = sup.shutdown();
}

#[test]
fn test_optimize_refuses_engine_unverified_by_default() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let db = IndexDb::open_readonly(&default_db_path(&paths)).expect("open poe2.db");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output_keys.json");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones.toml");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails.toml");
    let starter_profiles =
        StarterGearProfileFile::load_from_workspace(&paths).expect("load starter_gear.toml");

    // Shadow fixture lists passive:42151 (Maligaro's Perfection, unparsed) in core_mechanics.
    let shadow = load_fixture_spec("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    let mut sup = spawn_supervisor();

    let report = optimize_spec_with_supervisor(
        &paths,
        &mut sup,
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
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

    let _ = sup.shutdown();
}

#[test]
fn test_ascendancy_enumeration_selects_legal_verified_allocation() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let db = IndexDb::open_readonly(&default_db_path(&paths)).expect("open poe2.db");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output_keys.json");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones.toml");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails.toml");
    let starter_profiles =
        StarterGearProfileFile::load_from_workspace(&paths).expect("load starter_gear.toml");

    let mut warrior = clean_act6_warrior_required_only_spec();
    // Titan (`Warrior1`) at Act 6 has 4 ascendancy points and well-parsed notables.
    warrior.character.ascendancy = "Warrior1".to_string();

    let mut sup = spawn_supervisor();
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
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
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

    let _ = sup.shutdown();
}

#[test]
fn test_cli_solve_tree_optimize_supports_and_sensitivity_json_contracts() {
    let tmp = tempdir().expect("tempdir");
    let spec_path = tmp.path().join("warrior_req_only.toml");
    let solved_out = tmp.path().join("warrior_solved.toml");
    let warrior = clean_act6_warrior_required_only_spec();
    write_buildspec_file(&warrior, &spec_path).expect("write temp warrior spec");

    let root = workspace_paths().root;

    // 1. `poe2lab solve-tree <spec> --seed 7 --max-main-points 40 --max-candidates 24 --out <path> --json`
    let solve_out = Command::new(poe2lab_bin())
        .current_dir(&root)
        .args([
            "--json",
            "solve-tree",
            spec_path.to_str().unwrap(),
            "--seed",
            "7",
            "--max-bundle-cost",
            "6",
            "--max-main-points",
            "40",
            "--max-candidates",
            "24",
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

    // 2. `poe2lab optimize <spec> --seed 7 --milestone act6 --max-main-points 42 --max-candidates 24 --skip-anoint --json`
    let opt_out = Command::new(poe2lab_bin())
        .current_dir(&root)
        .args([
            "--json",
            "optimize",
            spec_path.to_str().unwrap(),
            "--seed",
            "7",
            "--milestone",
            "act6",
            "--max-bundle-cost",
            "6",
            "--max-main-points",
            "42",
            "--max-candidates",
            "24",
            "--skip-anoint",
        ])
        .output()
        .expect("run poe2lab optimize");
    assert!(
        opt_out.status.success(),
        "optimize failed: stdout={} stderr={}",
        String::from_utf8_lossy(&opt_out.stdout),
        String::from_utf8_lossy(&opt_out.stderr)
    );
    let opt_json: JsonValue =
        serde_json::from_slice(&opt_out.stdout).expect("parse optimize JSON");
    assert_eq!(opt_json["passed"], true);
    assert_eq!(opt_json["audit_passed"], true);
    assert_eq!(opt_json["objective"]["passed_starter_audit"], true);
    assert_eq!(opt_json["objective"]["passed_target_audit"], true);
    assert_eq!(opt_json["objective"]["beats_backbone"], true);
    assert_eq!(opt_json["tree_legality"]["legal"], true);
    assert!(opt_json["timings_ms"]["total_ms"].as_u64().is_some());

    // 3. `poe2lab supports <shadow> --group 1 --support ... --json`
    let shadow_path = root.join("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    let sup_out = Command::new(poe2lab_bin())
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
    let sup_json: JsonValue =
        serde_json::from_slice(&sup_out.stdout).expect("parse supports JSON");
    assert_eq!(sup_json["group_index"], 1);
    assert_eq!(sup_json["rankings"].as_array().map(Vec::len), Some(2));
    assert!(
        sup_json["rankings"][0]["combined_dps"]["delta"]
            .as_f64()
            .unwrap_or(0.0)
            > 0.0
    );
    assert!(sup_json["upstream"]["pob2_rev"].as_str().is_some());

    // 4. `poe2lab sensitivity <shadow> --sort combined --json`
    let sens_out = Command::new(poe2lab_bin())
        .current_dir(&root)
        .args([
            "--json",
            "sensitivity",
            shadow_path.to_str().unwrap(),
            "--sort",
            "combined",
        ])
        .output()
        .expect("run poe2lab sensitivity");
    assert!(
        sens_out.status.success(),
        "sensitivity failed: stderr={}",
        String::from_utf8_lossy(&sens_out.stderr)
    );
    let sens_json: JsonValue =
        serde_json::from_slice(&sens_out.stdout).expect("parse sensitivity JSON");
    assert_eq!(sens_json["all_probes_parsed_cleanly"], true);
    assert_eq!(sens_json["probes"].as_array().map(Vec::len), Some(20));
    assert!(
        !sens_json["top_offence_weights"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        !sens_json["top_defence_weights"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(sens_json["upstream"]["pob2_rev"].as_str().is_some());
}

#[test]
fn test_solve_tree_backbone_only_and_dual_ws_optimize_pipeline() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let db = IndexDb::open_readonly(&default_db_path(&paths)).expect("open poe2.db");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output_keys.json");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones.toml");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails.toml");
    let starter_profiles =
        StarterGearProfileFile::load_from_workspace(&paths).expect("load starter_gear.toml");

    let mut sup = spawn_supervisor();

    // 1. `solve_tree` with `backbone_only = true` returns the exact KMB Steiner backbone with 0 greedy steps.
    let warrior = clean_act6_warrior_required_only_spec();
    let bb_rep = solve_tree_with_supervisor(
        &paths,
        &mut sup,
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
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

    // 2. Full dual-weapon-set pipeline with `allow_unverified: true` + `apply_top_anoint: true`
    //    exercises Stage 5 WS1/WS2 split and Stage 6 Amulet anoint application end-to-end.
    let mut shadow = load_fixture_spec("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    if let Some(wand2) = shadow.items.iter_mut().find(|it| it.key == "wand-ws2") {
        wand2.raw.push_str("+24 to Intelligence\n");
    }
    let dual_rep = optimize_spec_with_supervisor(
        &paths,
        &mut sup,
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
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
                // Small subset for fast CI test runtime while exercising Tier C Amulet verification.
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

    let _ = sup.shutdown();
}

// ---------------------------------------------------------------------------
// Reproducible Single-Worker Wall-Clock Benchmark & SA Entry-Criterion Probe
// Run with: `cargo test --release --test milestone5_tests bench_single_worker -- --ignored --nocapture`
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct SaProbeOutcome {
    stage3_boss_dps: f64,
    stage3_barrier: f64,
    sa_best_boss_dps: f64,
    sa_best_barrier: f64,
    dps_gain_pct: f64,
    equal_points: u32,
    sa_iterations: usize,
    sa_accepted_moves: usize,
    sa_improvements: usize,
    sa_wall_ms: u64,
}

/// Experimental equal-point Simulated Annealing (leaf-branch prune + greedy re-fill swap) probe
/// used strictly to evaluate the §6.10 step 7 SA entry criterion on real fixtures.
#[allow(clippy::too_many_arguments)]
fn run_equal_point_sa_probe(
    graph: &PassiveGraph,
    stage3_spec: &BuildSpec,
    stage3_metrics: &ObjectiveMetrics,
    milestone: &poe2lab::guardrails::MilestoneProfile,
    profile: &poe2lab::guardrails::GuardrailProfile,
    starter_profiles: &StarterGearProfileFile,
    keys: &OutputKeyRegistry,
    sup: &mut PobSupervisor,
    benchmark_jewel_name: &str,
    iterations: usize,
    seed: u64,
) -> SaProbeOutcome {
    let started = Instant::now();
    let milestone_ctx = milestone.to_milestone_context();

    let init_grants = EngineTreeGrants::infer_from_tree_with_strict(graph, stage3_spec, true);
    let init_val = validate_tree(graph, stage3_spec, &milestone_ctx, &init_grants);
    let target_points = init_val.budget.main_set0_used;

    let stage3_dps = stage3_metrics.boss_full_dps;
    let stage3_barrier = stage3_metrics.barrier_violation;
    let mut current_spec = stage3_spec.clone();
    let mut current_dps = stage3_dps;
    let mut current_barrier = stage3_barrier;
    let mut best_dps = stage3_dps;
    let mut best_barrier = stage3_barrier;

    let mut rng = StdRng::seed_from_u64(seed);
    let mut accepted = 0usize;
    let mut improvements = 0usize;

    for iter in 0..iterations {
        let grants = EngineTreeGrants::infer_from_tree_with_strict(graph, &current_spec, true);
        let branches = enumerate_set0_leaf_branches(graph, &current_spec, &grants, 1, 6, true);
        if branches.is_empty() {
            break;
        }
        // Randomly select a non-required Set-0 leaf branch to prune.
        let b_idx = rng.random_range(0..branches.len());
        let branch = &branches[b_idx];
        let pruned_set: BTreeSet<u32> = branch.node_ids.iter().copied().collect();

        let mut trial = current_spec.clone();
        trial.tree.nodes.retain(|nid| !pruned_set.contains(nid));
        trial.tree.attributes.str.retain(|nid| !pruned_set.contains(nid));
        trial.tree.attributes.dex.retain(|nid| !pruned_set.contains(nid));
        trial.tree.attributes.int.retain(|nid| !pruned_set.contains(nid));
        trial.tree.jewels.retain(|sid, _| !pruned_set.contains(sid));

        // Re-fill back to the EXACT same `target_points`, blocking the pruned root so SA explores
        // genuinely alternative clusters.
        let mut blocked = BTreeSet::new();
        blocked.insert(branch.root_node_id);

        let refill_cfg = GreedyFillConfig {
            seed: seed.wrapping_add((iter as u64 + 1) * 997),
            exploration_noise: 0.05,
            max_bundle_cost: 6,
            max_candidates_per_step: Some(32),
            max_main_points: Some(target_points),
            benchmark_jewel: Some(benchmark_jewel_name.to_string()),
            blocked_nodes: blocked,
            ..Default::default()
        };

        let Ok(refilled) = greedy_fill(
            graph,
            &trial,
            milestone,
            profile,
            starter_profiles,
            keys,
            sup,
            &refill_cfg,
        ) else {
            continue;
        };
        if refilled.final_points_used > target_points {
            continue;
        }

        let cand_dps = refilled.final_metrics.boss_full_dps;
        let cand_barrier = refilled.final_metrics.barrier_violation;

        // Enforce §6.10 feasibility barrier: never accept worsening barrier violation.
        if cand_barrier > current_barrier + 1e-6 {
            continue;
        }

        let barrier_improved = cand_barrier + 1e-6 < current_barrier;
        let delta_rel = (cand_dps - current_dps) / current_dps.max(1.0);
        let progress = (iter as f64) / (iterations.max(1) as f64);
        let temp = 0.03 * (1.0 - progress) + 0.002;

        let accept =
            barrier_improved || delta_rel >= 0.0 || rng.random::<f64>() < (delta_rel / temp).exp();
        if accept {
            current_spec = refilled.spec;
            current_dps = cand_dps;
            current_barrier = cand_barrier;
            accepted += 1;
            let beats_best = cand_barrier + 1e-6 < best_barrier
                || ((cand_barrier - best_barrier).abs() <= 1e-6 && cand_dps > best_dps + 1e-3);
            if beats_best {
                best_dps = cand_dps;
                best_barrier = cand_barrier;
                improvements += 1;
            }
        }
    }

    let dps_gain_pct = if stage3_dps > 1e-9 {
        ((best_dps - stage3_dps) / stage3_dps) * 100.0
    } else {
        0.0
    };

    SaProbeOutcome {
        stage3_boss_dps: stage3_dps,
        stage3_barrier,
        sa_best_boss_dps: best_dps,
        sa_best_barrier: best_barrier,
        dps_gain_pct,
        equal_points: target_points,
        sa_iterations: iterations,
        sa_accepted_moves: accepted,
        sa_improvements: improvements,
        sa_wall_ms: started.elapsed().as_millis() as u64,
    }
}

fn read_proc_rss_mb(pid: u32) -> Option<f64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: f64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb / 1024.0);
        }
    }
    None
}

#[test]
#[ignore = "single-worker wall-clock benchmark & SA entry-criterion probe; run with --ignored --nocapture"]
fn bench_single_worker_full_pipeline_and_sa_entry_criteria() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let db = IndexDb::open_readonly(&default_db_path(&paths)).expect("open poe2.db");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output_keys.json");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones.toml");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails.toml");
    let starter_profiles =
        StarterGearProfileFile::load_from_workspace(&paths).expect("load starter_gear.toml");

    let mut sup = spawn_supervisor();
    let pid = sup.worker_pid().unwrap_or(0);
    println!(
        "\n=== M5.3 Single-Worker Benchmark (pid={pid}, boot={}ms, rss={:.1}MB) ===",
        sup.boot_info().map(|b| b.boot_ms).unwrap_or(0),
        read_proc_rss_mb(pid).unwrap_or(0.0)
    );

    // -----------------------------------------------------------------------
    // 1. Verified Level 62 Act 6 Warrior — FULL 61-point budget, ALL 7 stages
    // -----------------------------------------------------------------------
    let warrior = clean_act6_warrior_required_only_spec();
    let w_rep = optimize_spec_with_supervisor(
        &paths,
        &mut sup,
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
        "m5-act6-warrior.toml".to_string(),
        InputFormat::BuildSpecToml,
        &warrior,
        &OptimizeOptions {
            seed: 42,
            ..Default::default()
        },
    )
    .expect("Warrior full-budget optimize");
    let w_gf = w_rep.greedy_fill.as_ref().unwrap();
    let w_obj = w_rep.objective.as_ref().unwrap();
    println!(
        "\n[Bench 1] Act 6 Warrior (61 pts full budget, default unbounded frontier):\n  passed={} (starter={}, target={}) pts={}/{} steps={} TierA={} TierC={}\n  BossFullDPS: {:.1} -> {:.1} ({:+.1}%) | TotalEHP: {:.0} -> {:.0}\n  timings_ms: {:?}\n  worker_rss_mb: {:.1}",
        w_rep.passed,
        w_obj.passed_starter_audit,
        w_obj.passed_target_audit,
        w_rep.tree_legality.budget.total_points_used,
        w_rep.tree_legality.budget.total_points_cap,
        w_gf.steps.len(),
        w_gf.tier_a_evaluations,
        w_gf.tier_c_verifications,
        w_obj.backbone_metrics.boss_full_dps,
        w_obj.final_metrics.boss_full_dps,
        w_obj.boss_dps_gain_pct.unwrap_or(0.0),
        w_obj.backbone_metrics.total_ehp,
        w_obj.final_metrics.total_ehp,
        w_rep.timings_ms,
        read_proc_rss_mb(pid).unwrap_or(0.0)
    );

    // -----------------------------------------------------------------------
    // 2. Full Level 92 Endgame Dual-WS Shadow Fixture — 91 Set-0 + 24 WS budget
    //    (a) Capped frontier (max_bundle_cost=8, max_candidates=60)
    //    (b) Default unbounded frontier (max_bundle_cost=10, max_candidates=None)
    // -----------------------------------------------------------------------
    let mut shadow = load_fixture_spec("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    // Ensure WS2 wand meets Int requirement so Stage 5 WS split can actively run!
    if let Some(wand2) = shadow.items.iter_mut().find(|it| it.key == "wand-ws2") {
        wand2.raw.push_str("+24 to Intelligence\n");
    }

    let s_capped = optimize_spec_with_supervisor(
        &paths,
        &mut sup,
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
        "shadow_infiltrator_endgame.toml".to_string(),
        InputFormat::BuildSpecToml,
        &shadow,
        &OptimizeOptions {
            seed: 42,
            max_bundle_cost: 8,
            max_candidates_per_step: Some(60),
            allow_unverified: true,
            weapon_set_split_options: WeaponSetSplitOptions {
                max_rounds: 3,
                max_branch_size: 4,
                max_expansion_candidates_per_set: 20,
                max_paired_branches: 5,
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .expect("Shadow endgame capped optimize");
    let sc_gf = s_capped.greedy_fill.as_ref().unwrap();
    let sc_obj = s_capped.objective.as_ref().unwrap();
    let sc_ws = s_capped.weapon_set_split.as_ref().unwrap();
    println!(
        "\n[Bench 2a] Endgame Lv92 Shadow Dual-WS (capped: bundle<=8, cands<=60, full 91+24 budget):\n  pts: total={}/{} (set0={}, ws1={}, ws2={}) steps={} TierA={} TierC={} ws_moves={} ({:+.2}%)\n  BossFullDPS: {:.1} -> {:.1} ({:+.1}%) | TotalEHP: {:.0} -> {:.0}\n  timings_ms: {:?}\n  worker_rss_mb: {:.1}",
        s_capped.tree_legality.budget.total_points_used,
        s_capped.tree_legality.budget.total_points_cap,
        s_capped.tree_legality.budget.main_set0_used,
        s_capped.tree_legality.budget.weapon_set_1_used,
        s_capped.tree_legality.budget.weapon_set_2_used,
        sc_gf.steps.len(),
        sc_gf.tier_a_evaluations,
        sc_gf.tier_c_verifications,
        sc_ws.moves.len(),
        sc_ws.total_dps_gain_pct,
        sc_obj.backbone_metrics.boss_full_dps,
        sc_obj.final_metrics.boss_full_dps,
        sc_obj.boss_dps_gain_pct.unwrap_or(0.0),
        sc_obj.backbone_metrics.total_ehp,
        sc_obj.final_metrics.total_ehp,
        s_capped.timings_ms,
        read_proc_rss_mb(pid).unwrap_or(0.0)
    );

    let s_unbounded = optimize_spec_with_supervisor(
        &paths,
        &mut sup,
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
        "shadow_infiltrator_endgame.toml".to_string(),
        InputFormat::BuildSpecToml,
        &shadow,
        &OptimizeOptions {
            seed: 42,
            max_bundle_cost: 10,
            max_candidates_per_step: None,
            allow_unverified: true,
            weapon_set_split_options: WeaponSetSplitOptions {
                max_rounds: 3,
                max_branch_size: 4,
                max_expansion_candidates_per_set: 20,
                max_paired_branches: 5,
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .expect("Shadow endgame unbounded optimize");
    let su_gf = s_unbounded.greedy_fill.as_ref().unwrap();
    let su_obj = s_unbounded.objective.as_ref().unwrap();
    let su_ws = s_unbounded.weapon_set_split.as_ref().unwrap();
    println!(
        "\n[Bench 2b] Endgame Lv92 Shadow Dual-WS (default unbounded: bundle<=10, all cands, full 91+24 budget):\n  pts: total={}/{} (set0={}, ws1={}, ws2={}) steps={} TierA={} TierC={} ws_moves={} ({:+.2}%)\n  BossFullDPS: {:.1} -> {:.1} ({:+.1}%) | TotalEHP: {:.0} -> {:.0}\n  timings_ms: {:?}\n  worker_rss_mb: {:.1}",
        s_unbounded.tree_legality.budget.total_points_used,
        s_unbounded.tree_legality.budget.total_points_cap,
        s_unbounded.tree_legality.budget.main_set0_used,
        s_unbounded.tree_legality.budget.weapon_set_1_used,
        s_unbounded.tree_legality.budget.weapon_set_2_used,
        su_gf.steps.len(),
        su_gf.tier_a_evaluations,
        su_gf.tier_c_verifications,
        su_ws.moves.len(),
        su_ws.total_dps_gain_pct,
        su_obj.backbone_metrics.boss_full_dps,
        su_obj.final_metrics.boss_full_dps,
        su_obj.boss_dps_gain_pct.unwrap_or(0.0),
        su_obj.backbone_metrics.total_ehp,
        su_obj.final_metrics.total_ehp,
        s_unbounded.timings_ms,
        read_proc_rss_mb(pid).unwrap_or(0.0)
    );

    // -----------------------------------------------------------------------
    // 3. Standalone `supports` (all compatible Fireball supports) & `sensitivity` (20 probes)
    // -----------------------------------------------------------------------
    let t_sup = Instant::now();
    let sup_rep = rank_supports(
        &mut sup,
        &db,
        &keys,
        &milestones,
        &shadow,
        &SupportRankOptions {
            group_index: 1,
            top_n: 10,
            ..Default::default()
        },
    )
    .expect("rank all compatible Fireball supports");
    let sup_ms = t_sup.elapsed().as_millis();
    println!(
        "\n[Bench 3a] Full `supports` scan (Shadow Fireball group 1): compatible={} evaluated={} errors={} wall={}ms",
        sup_rep.compatible_count,
        sup_rep.evaluated_count,
        sup_rep.skipped_errors.len(),
        sup_ms
    );

    let t_sens = Instant::now();
    let sens_rep = run_sensitivity_report(
        &mut sup,
        &keys,
        &milestones,
        &shadow,
        &SensitivityOptions::default(),
    )
    .expect("sensitivity 20 probes");
    let sens_ms = t_sens.elapsed().as_millis();
    println!(
        "[Bench 3b] Full `sensitivity` (20 probes): all_parsed={} wall={}ms",
        sens_rep.all_probes_parsed_cleanly, sens_ms
    );

    // -----------------------------------------------------------------------
    // 4. §6.10 Step 7 SA Entry-Criterion Probe (equal-point prune+swap SA over Stage 3)
    // -----------------------------------------------------------------------
    let act6_prof = milestones.get("act6").unwrap();
    let endgame_prof = milestones.get("endgame").unwrap();
    let balanced = guardrails.get("balanced").unwrap();

    let sa_warrior = run_equal_point_sa_probe(
        &graph,
        &w_gf.spec,
        &w_gf.final_metrics,
        act6_prof,
        balanced,
        &starter_profiles,
        &keys,
        &mut sup,
        &w_gf.benchmark_jewel_used,
        20,
        101,
    );
    println!(
        "\n[Bench 4a] Equal-Point SA Probe on Act 6 Warrior ({} iters @ {} pts, wall={}ms):\n  Stage3 BossFullDPS={:.1} (barrier={:.4}) -> SA Best={:.1} (barrier={:.4}) | gain={:+.2}% | accepted={} improvements={}",
        sa_warrior.sa_iterations,
        sa_warrior.equal_points,
        sa_warrior.sa_wall_ms,
        sa_warrior.stage3_boss_dps,
        sa_warrior.stage3_barrier,
        sa_warrior.sa_best_boss_dps,
        sa_warrior.sa_best_barrier,
        sa_warrior.dps_gain_pct,
        sa_warrior.sa_accepted_moves,
        sa_warrior.sa_improvements
    );

    let sa_shadow = run_equal_point_sa_probe(
        &graph,
        &sc_gf.spec,
        &sc_gf.final_metrics,
        endgame_prof,
        balanced,
        &starter_profiles,
        &keys,
        &mut sup,
        &sc_gf.benchmark_jewel_used,
        20,
        202,
    );
    println!(
        "[Bench 4b] Equal-Point SA Probe on Lv92 Shadow Endgame ({} iters @ {} pts, wall={}ms):\n  Stage3 BossFullDPS={:.1} (barrier={:.4}) -> SA Best={:.1} (barrier={:.4}) | gain={:+.2}% | accepted={} improvements={}",
        sa_shadow.sa_iterations,
        sa_shadow.equal_points,
        sa_shadow.sa_wall_ms,
        sa_shadow.stage3_boss_dps,
        sa_shadow.stage3_barrier,
        sa_shadow.sa_best_boss_dps,
        sa_shadow.sa_best_barrier,
        sa_shadow.dps_gain_pct,
        sa_shadow.sa_accepted_moves,
        sa_shadow.sa_improvements
    );

    let _ = sup.shutdown();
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
                && graph
                    .node(id)
                    .is_some_and(|n| n.ascendancy_id.is_none() && !n.is_start_node() && !n.is_blighted)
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
            graph.neighbors(nid).iter().any(|nbr| frontier.contains(nbr)),
            "M15: prefix ending at allocation_order[{idx}]={nid} is disconnected from frontier"
        );
        frontier.insert(nid);
    }
}

#[test]
fn test_f10_c13_duelist1_ascendancy_enumeration_and_rule5b() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let db = IndexDb::open_readonly(&default_db_path(&paths)).expect("open poe2.db");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output_keys.json");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones.toml");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails.toml");
    let starter_profiles =
        StarterGearProfileFile::load_from_workspace(&paths).expect("load starter_gear.toml");

    // Strip ascendancy nodes from Duelist1 fixture (`Master at Arms`) so Stage 1 Enumerate
    // explores full Duelist1 skeletons + variant/MC-option/Weapon Mastery combinations at default
    // `max_candidates = 64` without crashing or violating Rule 5b WeaponMasteryLimit!
    let mut duelist = load_fixture_spec("tests/fixtures/regress/duelist_maa_triset.toml");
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
    duelist.tree.attributes.int.retain(|id| duelist.tree.nodes.contains(id));
    duelist.tree.attributes.str.retain(|id| duelist.tree.nodes.contains(id));
    duelist.tree.attributes.dex.retain(|id| duelist.tree.nodes.contains(id));

    let mut sup = spawn_supervisor();

    // Case 1: Full Duelist1 enumeration (`include_unverified_ascendancy = true`, `max_candidates = 64`).
    let rep_full = solve_tree_with_supervisor(
        &paths,
        &mut sup,
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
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
    assert!(!rep_full
        .tree_legality
        .has_code(ViolationCode::WeaponMasteryLimitExceeded));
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

    // Case 2: Default verified-only (`include_unverified_ascendancy = false`) with `50042` kept
    // in `tree.required` (matching fixture) handles unverified sibling nodes cleanly.
    let mut duelist_req50042 = duelist;
    duelist_req50042.tree.required = vec![11753, 50042];
    let rep_verified = solve_tree_with_supervisor(
        &paths,
        &mut sup,
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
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

    let _ = sup.shutdown();
}

#[test]
fn test_f10_h14_lv92_full_115pt_1ws_2ws_and_witchhunter_weapon_master_and_m15_alloc_order() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let db = IndexDb::open_readonly(&default_db_path(&paths)).expect("open poe2.db");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output_keys.json");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones.toml");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails.toml");
    let starter_profiles =
        StarterGearProfileFile::load_from_workspace(&paths).expect("load starter_gear.toml");

    let mut sup = spawn_supervisor();
    let tmp = tempdir().expect("tempdir");

    // -----------------------------------------------------------------------
    // A. H14 + M15: Lv92 1-WS Warrior spends FULL 115 points (default `strict_ws_pool = false`)
    //    and persists connected `spec.tree.allocation_order` (including in `--out` TOML!).
    // -----------------------------------------------------------------------
    let mut lv92_1ws = clean_act6_warrior_required_only_spec();
    lv92_1ws.meta.milestone = "endgame".to_string();
    lv92_1ws.character.level = 92; // 91 + Q=24 = 115 total points!
    let out_1ws = tmp.path().join("lv92_1ws_solved.toml");
    let rep_1ws = solve_tree_with_supervisor(
        &paths,
        &mut sup,
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
        "lv92_1ws.toml".to_string(),
        InputFormat::BuildSpecToml,
        &lv92_1ws,
        &SolveTreeOptions {
            seed: 1,
            max_bundle_cost: 6,
            max_candidates_per_step: Some(16),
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
    assert_connected_allocation_order(&graph, &rep_1ws.spec, false);
    let reloaded_1ws = BuildSpec::from_file(&out_1ws).expect("reload M15 output spec");
    assert_eq!(
        reloaded_1ws.tree.allocation_order, rep_1ws.spec.tree.allocation_order,
        "M15: allocation_order must be persisted verbatim to --out file"
    );

    // -----------------------------------------------------------------------
    // B. H14 + M15: Lv92 2-WS Shadow spends FULL 115 points (`main + max_ws == 115`)
    //    and persists connected `allocation_order` covering Set-0 main tree post Stage 5.
    // -----------------------------------------------------------------------
    let mut lv92_2ws = load_fixture_spec("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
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
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
        "lv92_2ws.toml".to_string(),
        InputFormat::BuildSpecToml,
        &lv92_2ws,
        &SolveTreeOptions {
            seed: 2,
            max_bundle_cost: 6,
            max_candidates_per_step: Some(12),
            run_weapon_set_split: true,
            allow_unverified: true,
            weapon_set_split_options: WeaponSetSplitOptions {
                max_rounds: 6,
                max_branch_size: 4,
                max_expansion_candidates_per_set: 16,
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
        rep_2ws.tree_legality.budget.total_points_used, 115,
        "H14: Lv92 2-WS must spend full 115 passive points (`main_set0={} + max_ws={}`)",
        rep_2ws.tree_legality.budget.main_set0_used,
        rep_2ws.tree_legality.budget.max_weapon_set_used
    );
    assert_connected_allocation_order(&graph, &rep_2ws.spec, false);

    // -----------------------------------------------------------------------
    // C. H14: Witchhunter (`Mercenary2`) `Weapon Master` (`8272`, C=100, ws_cap=124) solve!
    // -----------------------------------------------------------------------
    let mut wh = lv92_1ws;
    wh.character.class = "Mercenary".to_string();
    wh.character.ascendancy = "Mercenary2".to_string();
    wh.meta.core_mechanics = vec!["passive:8272".to_string()];
    wh.tree.required = vec![8272];
    wh.items.push(ItemSpec {
        key: "mace-ws2".to_string(),
        slot: Some("Weapon 1 Swap".to_string()),
        raw: "Rarity: RARE\nDoom Breaker\nTorment Club\nQuality: 10\nImplicits: 0\n95% increased Physical Damage\nAdds 16 to 28 Physical Damage\n14% increased Attack Speed\n"
            .to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
    });
    if let Some(amulet) = wh.items.iter_mut().find(|it| it.key == "amulet") {
        amulet
            .raw
            .push_str("\n+35 to all Attributes\n+25% to all Elemental Resistances\n");
    }

    let rep_wh = solve_tree_with_supervisor(
        &paths,
        &mut sup,
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
        "witchhunter_wm.toml".to_string(),
        InputFormat::BuildSpecToml,
        &wh,
        &SolveTreeOptions {
            seed: 3,
            max_bundle_cost: 6,
            max_candidates_per_step: Some(12),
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

    let _ = sup.shutdown();
}

#[test]
fn test_f10_h20_pre_stage1_engine_unverified_refusal() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let db = IndexDb::open_readonly(&default_db_path(&paths)).expect("open poe2.db");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output_keys.json");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones.toml");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails.toml");
    let starter_profiles =
        StarterGearProfileFile::load_from_workspace(&paths).expect("load starter_gear.toml");

    // Shadow fixture has unverified `passive:42151` in `core_mechanics`. Even with
    // `AscendancyMode::Enumerate`, Pass 1 preflight MUST refuse BEFORE Stage 1 runs!
    let mut shadow = load_fixture_spec("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    shadow.tree.nodes.clear();
    shadow.tree.weapon_set_1.clear();
    shadow.tree.weapon_set_2.clear();
    shadow.tree.required = vec![34300, 42151];

    let mut sup = spawn_supervisor();

    let solve_rep = solve_tree_with_supervisor(
        &paths,
        &mut sup,
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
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

    let opt_rep = optimize_spec_with_supervisor(
        &paths,
        &mut sup,
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
        "shadow_unverified.toml".to_string(),
        InputFormat::BuildSpecToml,
        &shadow,
        &OptimizeOptions {
            ascendancy_mode: AscendancyMode::Enumerate,
            allow_unverified: false,
            ..Default::default()
        },
    )
    .expect("optimize preflight refusal");
    assert!(!opt_rep.passed);
    assert!(opt_rep.engine_unverified);
    assert!(opt_rep.aborted_reason.is_some());
    assert!(
        opt_rep.ascendancy.is_none(),
        "H20: optimize must refuse engine_unverified builds BEFORE Stage 1 ascendancy enumeration"
    );
    assert!(opt_rep.backbone.is_none());
    assert!(opt_rep.greedy_fill.is_none());
    assert!(opt_rep.tree_legality.legal);

    let _ = sup.shutdown();
}

#[test]
fn test_f10_m17_exploration_noise_validation_cli_and_lib() {
    let tmp = tempdir().expect("tempdir");
    let spec_path = tmp.path().join("warrior_req_only.toml");
    let warrior = clean_act6_warrior_required_only_spec();
    write_buildspec_file(&warrior, &spec_path).expect("write temp warrior spec");

    let paths = workspace_paths();
    let root = &paths.root;

    // 1. CLI rejects negative, >0.25, and NaN exploration_noise for both solve-tree and optimize.
    for subcmd in ["solve-tree", "optimize"] {
        for bad in ["-0.05", "0.26", "NaN", "inf"] {
            let out = Command::new(poe2lab_bin())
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
    }

    // 2. Library entry points validate exploration_noise BEFORE booting worker.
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
