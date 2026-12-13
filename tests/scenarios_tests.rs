use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use poe2lab::buildspec::{
    AilmentAnswer, AttributeOverrides, BuildSpec, CharacterSpec, ClaimSource, ConfigValue,
    CustomModifierBlock, GemSpec, InputFormat, ItemSpec, MetaSpec, MilestoneContext, ObjectiveSpec,
    SkillGroup, StarterGearSpec, TreeSpec, UptimeClaim, buildspec_to_xml, decode_share_code,
    encode_share_code, xml_to_buildspec,
};
use poe2lab::config::WorkspacePaths;
use poe2lab::copilot::{
    DEATH_LOG_SCHEMA_VERSION, DeathDamageKind, DeathDamageType, DeathLogOptions, FloorRelevance,
    ItemEvalOptions, LootEvalVerdict, classify_item_eval_verdict, evaluate_item_with_supervisor,
    is_poe2_item_clipboard, parse_area_mods, read_death_entries, read_item_from_file,
    record_death_with_supervisor, summarize_death_history,
};
use poe2lab::db::{CoverageOverallStatus, IndexDb, default_db_path, summarize_coverage};
use poe2lab::guardrails::types::{FindingSeverity, detect_staged_channel_dps_from_eval};
use poe2lab::guardrails::{
    AuditOptions, GuardrailsFile, MilestonesFile, OutputKeyRegistry, StarterGearProfileFile,
    active_weapon_sets_for_spec, audit_spec_with_supervisor, primary_skill_group_for_ws,
    run_pass4_survivability, run_pass5_resources_with_db, run_pass6_playability,
};
use poe2lab::optimizer::greedy::evaluate_outputs_objective;
use poe2lab::optimizer::{
    AnointMetric, AnointOptions, GreedyFillConfig, SupportRankMetric, SupportRankOptions,
    apply_anoint_line_to_item_raw, compatible_supports_for_group, greedy_fill, propose_anoints,
    rank_supports,
};
use poe2lab::pob::{DeltaNodeAdd, DeltaOverride, EvalOutput, OutputScalar, PobSupervisor};
use poe2lab::regress::{parse_embedded_player_stats, verify_player_stat_parity};
use poe2lab::tree::{
    EngineTreeGrants, PassiveGraph, SteinerOptions, WeaponSetSplitOptions,
    optimize_weapon_set_split, solve_steiner_backbone, validate_tree,
};
use tempfile::tempdir;

static SHARED_GRAPH: OnceLock<PassiveGraph> = OnceLock::new();
static SHARED_KEYS: OnceLock<OutputKeyRegistry> = OnceLock::new();
static SHARED_SUPERVISOR: OnceLock<Mutex<PobSupervisor>> = OnceLock::new();

fn workspace_paths() -> WorkspacePaths {
    WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("discover workspace root")
}

fn fixture_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(rel)
}

fn shared_graph() -> &'static PassiveGraph {
    SHARED_GRAPH.get_or_init(|| {
        PassiveGraph::load_from_workspace(&workspace_paths()).expect("load PassiveGraph")
    })
}

fn shared_keys() -> &'static OutputKeyRegistry {
    SHARED_KEYS.get_or_init(|| {
        OutputKeyRegistry::load_from_workspace(&workspace_paths()).expect("load output_keys.json")
    })
}

fn shared_supervisor() -> &'static Mutex<PobSupervisor> {
    SHARED_SUPERVISOR.get_or_init(|| {
        let sup = PobSupervisor::new(
            workspace_paths(),
            Duration::from_secs(30),
            Duration::from_secs(30),
        )
        .expect("boot persistent PobSupervisor for scenario matrix");
        Mutex::new(sup)
    })
}

fn open_db() -> IndexDb {
    IndexDb::open_readonly(&default_db_path(&workspace_paths())).expect("open data/poe2.db")
}

fn assert_close(label: &str, actual: f64, expected: f64) {
    if actual.is_infinite() && expected.is_infinite() {
        assert_eq!(
            actual.is_sign_positive(),
            expected.is_sign_positive(),
            "{label}: sign mismatch ({actual} vs {expected})"
        );
        return;
    }
    let tol = (expected.abs() * 1e-5).max(1e-5);
    assert!(
        (actual - expected).abs() <= tol,
        "{label}: actual={actual} expected={expected} (diff={}, tol={tol})",
        (actual - expected).abs()
    );
}

fn connect_shortest_path(graph: &PassiveGraph, start: u32, target: u32) -> Vec<u32> {
    let mut parent: BTreeMap<u32, u32> = BTreeMap::new();
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut queue = VecDeque::new();
    seen.insert(start);
    queue.push_back(start);

    while let Some(cur) = queue.pop_front() {
        if cur == target {
            let mut path = vec![target];
            let mut node = target;
            while let Some(&prev) = parent.get(&node) {
                path.push(prev);
                node = prev;
                if node == start {
                    break;
                }
            }
            path.reverse();
            path.retain(|&id| !graph.node(id).is_some_and(|n| n.is_start_node()));
            return path;
        }
        for &nxt in graph.neighbors(cur) {
            if !seen.insert(nxt) {
                continue;
            }
            let Some(meta) = graph.node(nxt) else {
                continue;
            };
            if nxt != target && (meta.is_start_node() || meta.ascendancy_id.is_some()) {
                continue;
            }
            parent.insert(nxt, cur);
            queue.push_back(nxt);
        }
    }
    panic!("no passive path found from {start} to {target}");
}

fn sync_tree_attributes(graph: &PassiveGraph, spec: &mut BuildSpec) {
    let alloc: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .chain(&spec.tree.weapon_set_1)
        .chain(&spec.tree.weapon_set_2)
        .chain(&spec.tree.weapon_set_3)
        .copied()
        .collect();
    spec.tree.attributes.str.retain(|id| alloc.contains(id));
    spec.tree.attributes.dex.retain(|id| alloc.contains(id));
    spec.tree.attributes.int.retain(|id| alloc.contains(id));
    spec.tree.variants.retain(|id, _| alloc.contains(id));

    let chosen: BTreeSet<u32> = spec
        .tree
        .attributes
        .str
        .iter()
        .chain(&spec.tree.attributes.dex)
        .chain(&spec.tree.attributes.int)
        .copied()
        .collect();
    for id in alloc {
        if !chosen.contains(&id) && graph.node(id).is_some_and(|n| n.is_generic_attribute) {
            if spec.character.class.eq_ignore_ascii_case("Warrior") {
                spec.tree.attributes.str.push(id);
            } else {
                spec.tree.attributes.int.push(id);
            }
        }
    }
    spec.tree.attributes.str.sort_unstable();
    spec.tree.attributes.dex.sort_unstable();
    spec.tree.attributes.int.sort_unstable();
}

fn make_gem(id: &str, level: u32) -> GemSpec {
    GemSpec {
        id: id.to_string(),
        level,
        ..GemSpec::default()
    }
}

fn make_item(key: &str, slot: Option<&str>, raw: &str) -> ItemSpec {
    ItemSpec {
        key: key.to_string(),
        slot: slot.map(str::to_string),
        raw: raw.to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
    }
}

fn make_group(
    role: &str,
    full_dps: bool,
    label: &str,
    sets: Vec<u8>,
    gems: Vec<GemSpec>,
) -> SkillGroup {
    SkillGroup {
        role: role.to_string(),
        full_dps,
        label: Some(label.to_string()),
        sets,
        gems,
        ..SkillGroup::default()
    }
}

fn find_non_attribute_frontier_node(graph: &PassiveGraph, spec: &BuildSpec) -> u32 {
    let alloc: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .chain(&spec.tree.weapon_set_1)
        .chain(&spec.tree.weapon_set_2)
        .chain(&spec.tree.weapon_set_3)
        .copied()
        .collect();
    for &nid in &spec.tree.nodes {
        for &nb in graph.neighbors(nid) {
            if alloc.contains(&nb) {
                continue;
            }
            let Some(node) = graph.node(nb) else {
                continue;
            };
            if node.is_start_node()
                || node.ascendancy_id.is_some()
                || node.is_generic_attribute
                || node.is_keystone
                || node.is_jewel_socket
                || node.is_blighted
                || node.is_multiple_choice
                || node.stats.is_empty()
            {
                continue;
            }
            return nb;
        }
    }
    panic!(
        "no non-attribute Set 0 frontier node found for {}",
        spec.meta.slug
    );
}

fn build_witch_ci_spec(graph: &PassiveGraph, include_node_1433: bool) -> BuildSpec {
    let mut spec = BuildSpec::from_file(&fixture_path("regress/shadow_infiltrator_endgame.toml"))
        .expect("load shadow base fixture");
    spec.meta.slug = "scenario-witch-ci".to_string();
    spec.meta.milestone = "endgame".to_string();
    spec.meta.profile = "balanced".to_string();
    spec.meta.core_mechanics = vec![
        "passive:56349".to_string(),
        "gem:Metadata/Items/Gem/SkillGemFireball".to_string(),
    ];
    spec.character.class = "Witch".to_string();
    spec.character.ascendancy.clear();
    spec.character.level = 92;
    spec.character.weapon_set = 1;
    spec.character.main_socket_group = 1;
    spec.tree.nodes.clear();
    spec.tree.weapon_set_1.clear();
    spec.tree.weapon_set_2.clear();
    spec.tree.weapon_set_3.clear();
    spec.tree.jewels.clear();
    spec.tree.variants.clear();
    spec.tree.attributes = AttributeOverrides::default();
    spec.tree.required = if include_node_1433 {
        vec![56349, 1433]
    } else {
        vec![56349]
    };
    spec.objective.clear_dps_floor = 0.0;
    spec.skills = vec![make_group(
        "boss",
        true,
        "CI Fireball",
        vec![1],
        vec![
            GemSpec {
                id: "Metadata/Items/Gem/SkillGemFireball".to_string(),
                level: 20,
                quality: 20,
                enabled: true,
                ..Default::default()
            },
            make_gem("Metadata/Items/Gems/SupportGemControlledDestruction", 1),
            make_gem("Metadata/Items/Gems/SupportGemElementalFocus", 1),
        ],
    )];
    spec.items.retain(|it| {
        !matches!(
            it.slot.as_deref(),
            Some("Weapon 1 Swap" | "Weapon 2 Swap" | "Flask 1")
        ) && it.slot.is_some()
    });
    if let Some(body) = spec
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Body Armour"))
    {
        body.raw = "\
Rarity: RARE
Astral Robe
Sacramental Robe
Quality: 20
Implicits: 0
+250 to maximum Energy Shield
120% increased Energy Shield
+45 to Spirit
+40% to Fire Resistance
+40% to Cold Resistance
+40% to Lightning Resistance
+120 to Intelligence
"
        .to_string();
    }
    let ctx = MilestoneContext::for_milestone("endgame").expect("endgame ctx");
    let bb = solve_steiner_backbone(graph, &spec, &ctx, &SteinerOptions::default())
        .expect("solve Witch CI Steiner backbone");
    let mut built = bb.apply_to_spec(&spec, graph);
    sync_tree_attributes(graph, &mut built);
    built
}

fn build_shadow_eternal_youth_spec(graph: &PassiveGraph) -> BuildSpec {
    let mut spec = BuildSpec::from_file(&fixture_path("regress/shadow_infiltrator_endgame.toml"))
        .expect("load shadow base fixture");
    spec.meta.slug = "scenario-eternal-youth".to_string();
    spec.meta.core_mechanics = vec![
        "passive:33404".to_string(),
        "gem:Metadata/Items/Gem/SkillGemFireball".to_string(),
    ];
    spec.character.ascendancy.clear();
    spec.character.weapon_set = 1;
    let start = graph
        .start_node_for_class_name(&spec.character.class)
        .expect("Shadow start");
    spec.tree.nodes = connect_shortest_path(graph, start, 33404);
    spec.tree.weapon_set_1.clear();
    spec.tree.weapon_set_2.clear();
    spec.tree.weapon_set_3.clear();
    spec.tree.jewels.clear();
    spec.tree.variants.clear();
    spec.tree.required = vec![33404];
    spec.items.retain(|it| {
        !matches!(it.slot.as_deref(), Some("Weapon 1 Swap" | "Weapon 2 Swap")) && it.slot.is_some()
    });
    spec.skills = vec![make_group(
        "clear_primary",
        true,
        "Eternal Youth Fireball",
        vec![1],
        vec![
            make_gem("Metadata/Items/Gem/SkillGemFireball", 14),
            make_gem("Metadata/Items/Gems/SupportGemControlledDestruction", 1),
        ],
    )];
    sync_tree_attributes(graph, &mut spec);
    spec
}

fn build_staged_channel_flameblast_spec(graph: &PassiveGraph) -> BuildSpec {
    let mut spec = build_witch_ci_spec(graph, false);
    spec.meta.slug = "scenario-staged-flameblast".to_string();
    spec.meta.core_mechanics = vec!["gem:Metadata/Items/Gems/SkillGemFlameblast".to_string()];
    spec.tree.nodes = vec![44871, 56216, 9485];
    spec.tree.required = vec![9485];
    sync_tree_attributes(graph, &mut spec);

    let mut flameblast = make_gem("Metadata/Items/Gems/SkillGemFlameblast", 20);
    flameblast.skill_stage_count = Some(10);
    spec.skills = vec![make_group(
        "boss",
        true,
        "Flameblast 10-Stage",
        vec![1],
        vec![flameblast],
    )];
    spec
}

fn build_blood_magic_life_cost_spec(graph: &PassiveGraph) -> BuildSpec {
    let mut spec = clean_act6_warrior_baseline();
    spec.meta.slug = "scenario-blood-magic".to_string();
    spec.meta.milestone = "endgame".to_string();
    spec.meta.core_mechanics = vec![
        "passive:51749".to_string(),
        "gem:Metadata/Items/Gems/SkillGemSpark".to_string(),
    ];
    spec.character.level = 92;
    let start = graph
        .start_node_for_class_name("Warrior")
        .expect("Warrior start");
    let bm_path = connect_shortest_path(graph, start, 51749);
    for nid in bm_path {
        if !spec.tree.nodes.contains(&nid) {
            spec.tree.nodes.push(nid);
        }
    }
    spec.tree.required = vec![51749];
    sync_tree_attributes(graph, &mut spec);
    spec.items
        .retain(|it| !it.raw.contains("Life Regeneration"));
    if let Some(wep1) = spec
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Weapon 1"))
    {
        wep1.raw = "\
Rarity: RARE
Blood Caster
Withered Wand
+180 to Intelligence
25% increased Cast Speed
"
        .to_string();
    }
    if let Some(ring1) = spec
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Ring 1"))
    {
        ring1
            .raw
            .push_str("\n+50 to Strength\n+120 to Intelligence\n");
    }
    spec.skills = vec![make_group(
        "clear_primary",
        true,
        "Blood Magic Spark",
        vec![1],
        vec![
            make_gem("Metadata/Items/Gems/SkillGemSpark", 20),
            make_gem("Metadata/Items/Gems/SupportGemAcceleration", 1),
        ],
    )];
    spec
}

fn build_item_granted_skill_spec(graph: &PassiveGraph) -> BuildSpec {
    let mut spec = BuildSpec {
        meta: MetaSpec {
            slug: "scenario-item-granted-skill".to_string(),
            milestone: "endgame".to_string(),
            profile: "balanced".to_string(),
            core_mechanics: Vec::new(),
            author: Some("poe2lab-scenarios".to_string()),
            description: Some("Item-granted skill_id-only Chaos Bolt with supports".to_string()),
        },
        character: CharacterSpec {
            class: "Shadow".to_string(),
            ascendancy: String::new(),
            level: 85,
            main_socket_group: 1,
            weapon_set: 1,
        },
        tree: TreeSpec {
            nodes: vec![10364, 55342, 42857, 52980, 44343],
            attributes: AttributeOverrides {
                str: vec![55342],
                dex: vec![44343],
                int: Vec::new(),
            },
            required: vec![42857],
            ..Default::default()
        },
        skills: vec![SkillGroup {
            role: "clear_primary".to_string(),
            enabled: true,
            sets: vec![1],
            full_dps: true,
            label: None,
            slot: Some("Weapon 1".to_string()),
            source: Some("Item:1:Chaos Wand, Withered Wand".to_string()),
            group_count: None,
            main_active_skill: 1,
            gems: vec![
                GemSpec {
                    id: String::new(),
                    skill_id: Some("WeaponGrantedChaosboltPlayer".to_string()),
                    level: 10,
                    quality: 0,
                    enabled: true,
                    ..Default::default()
                },
                make_gem("Metadata/Items/Gems/SupportGemArcaneTempo", 1),
                make_gem("Metadata/Items/Gems/SupportGemControlledDestruction", 1),
            ],
        }],
        items: vec![
            make_item(
                "chaos-wand",
                Some("Weapon 1"),
                "\
Rarity: RARE
Chaos Wand
Withered Wand
Implicits: 1
Grants Skill: Level 10 Chaos Bolt
+60 to Intelligence
45% increased Spell Damage
",
            ),
            make_item(
                "helm",
                Some("Helmet"),
                "\
Rarity: RARE
Shadow Hood
Grinning Mask
Implicits: 0
+80 to maximum Life
+30% to Fire Resistance
+30% to Cold Resistance
",
            ),
        ],
        runes: BTreeMap::new(),
        starter_gear: StarterGearSpec::default(),
        objective: ObjectiveSpec::default(),
        answers: Vec::new(),
        config: BTreeMap::new(),
        custom_modifier_blocks: Vec::new(),
        spectres: Vec::new(),
        beast_companions: Vec::new(),
        uptime_claims: Vec::new(),
    };
    sync_tree_attributes(graph, &mut spec);
    spec
}

fn build_multi_effect_gem_spec(graph: &PassiveGraph) -> BuildSpec {
    let mut spec = BuildSpec::from_file(&fixture_path("regress/shadow_infiltrator_endgame.toml"))
        .expect("load shadow base fixture");
    spec.meta.slug = "scenario-multi-effect-gems".to_string();
    spec.meta.core_mechanics = vec![
        "gem:Metadata/Items/Gems/SkillGemBladeOfNight".to_string(),
        "gem:Metadata/Items/Gems/SkillGemCastOnCritical".to_string(),
    ];
    spec.character.ascendancy.clear();
    spec.tree.nodes = vec![52980, 44343, 55276, 13411, 5702, 24647, 43691];
    spec.tree.weapon_set_1.clear();
    spec.tree.weapon_set_2.clear();
    spec.tree.weapon_set_3.clear();
    spec.tree.jewels.clear();
    spec.tree.variants.clear();
    spec.tree.required = vec![43691];
    spec.items.retain(|it| {
        !matches!(
            it.slot.as_deref(),
            Some("Weapon 1" | "Weapon 2" | "Weapon 1 Swap" | "Weapon 2 Swap")
        ) && it.slot.is_some()
    });
    spec.items.push(make_item(
        "crossbow-1",
        Some("Weapon 1"),
        "\
Rarity: RARE
Ember Arbalest
Sturdy Crossbow
Quality: 20
Implicits: 0
120% increased Physical Damage
Adds 20 to 40 Physical Damage
15% increased Attack Speed
+40 to Dexterity
+40 to Strength
+40 to Intelligence
",
    ));
    spec.items.push(make_item(
        "dagger-ws2",
        Some("Weapon 1 Swap"),
        "\
Rarity: RARE
Night Fang
Moon Dagger
Quality: 20
Implicits: 0
100% increased Physical Damage
Adds 18 to 36 Physical Damage
14% increased Attack Speed
+40 to Dexterity
+40 to Intelligence
",
    ));
    spec.skills = vec![
        make_group(
            "clear_primary",
            true,
            "Explosive Shot",
            vec![1],
            vec![
                make_gem("Metadata/Items/Gem/SkillGemExplosiveShot", 20),
                make_gem("Metadata/Items/Gems/SupportGemAcceleration", 1),
            ],
        ),
        make_group(
            "triggered",
            false,
            "Cast on Critical Fireball",
            vec![1],
            vec![
                make_gem("Metadata/Items/Gems/SkillGemCastOnCritical", 20),
                make_gem("Metadata/Items/Gem/SkillGemFireball", 20),
            ],
        ),
        make_group(
            "boss",
            false,
            "Blade of Night",
            vec![2],
            vec![make_gem("Metadata/Items/Gems/SkillGemBladeOfNight", 20)],
        ),
    ];
    sync_tree_attributes(graph, &mut spec);
    spec
}

fn build_time_lost_jewel_spec() -> BuildSpec {
    let mut spec = BuildSpec::from_file(&fixture_path("regress/duelist_maa_triset.toml"))
        .expect("load duelist fixture");
    spec.meta.slug = "scenario-time-lost-jewel".to_string();
    if let Some(jewel) = spec.items.iter_mut().find(|it| it.key == "jewel-ruby-1") {
        jewel.raw = "\
Rarity: RARE
Epoch Ruby
Time-Lost Ruby
Radius: Medium
Implicits: 0
Small Passive Skills in Radius also grant +8 to maximum Life
Notable Passive Skills in Radius also grant +16 to maximum Life
"
        .to_string();
    }
    spec
}

fn clean_act6_warrior_baseline() -> BuildSpec {
    let nodes = vec![
        3936, 38646, 13397, 46325, 1913, 23570, 1207, 33556, 39581, 4665, 36709, 41031, 38323,
        55473, 6839, 61534, 63393, 54232, 5710, 6015, 22928, 43164, 7721, 16168, 44659, 6529,
        53443, 58528, 35426, 51248, 27373, 18629, 18742, 27726, 25374, 55478, 36629, 32416,
    ];
    let str_attrs = vec![
        13397, 23570, 1207, 41031, 38323, 54232, 6015, 22928, 16168, 44659, 35426, 27373, 25374,
        36629,
    ];

    BuildSpec {
        meta: MetaSpec {
            slug: "clean-act6-warrior".to_string(),
            milestone: "act6".to_string(),
            profile: "balanced".to_string(),
            core_mechanics: vec!["passive:7721".to_string(), "passive:32416".to_string()],
            author: Some("poe2lab-scenarios".to_string()),
            description: Some("Clean legal Act 6 Warrior baseline".to_string()),
        },
        character: CharacterSpec {
            class: "Warrior".to_string(),
            ascendancy: String::new(),
            level: 62,
            main_socket_group: 1,
            weapon_set: 1,
        },
        tree: TreeSpec {
            nodes,
            attributes: AttributeOverrides {
                str: str_attrs,
                dex: Vec::new(),
                int: Vec::new(),
            },
            required: vec![7721, 32416],
            ..Default::default()
        },
        skills: vec![
            make_group(
                "clear_primary",
                true,
                "Mace Strike",
                vec![1],
                vec![
                    make_gem("Metadata/Items/Gem/SkillGemPlayerDefault1HMace", 14),
                    make_gem("Metadata/Items/Gems/SupportGemHeavySwing", 1),
                ],
            ),
            make_group(
                "movement",
                false,
                "Leap Slam",
                vec![1],
                vec![make_gem("Metadata/Items/Gems/SkillGemLeapSlam", 10)],
            ),
        ],
        items: vec![
            make_item(
                "mace-1",
                Some("Weapon 1"),
                "Rarity: RARE\nIron Breaker\nTorment Club\nQuality: 10\nImplicits: 0\n90% increased Physical Damage\nAdds 14 to 24 Physical Damage\n12% increased Attack Speed\n",
            ),
            make_item(
                "shield-1",
                Some("Weapon 2"),
                "Rarity: RARE\nBulwark Wall\nGoldworked Tower Shield\nQuality: 10\nImplicits: 0\n+140 to maximum Life\n+150 to Armour\n65% increased Armour\n+28% to Fire Resistance\n+28% to Cold Resistance\n",
            ),
            make_item(
                "helm",
                Some("Helmet"),
                "Rarity: RARE\nGuard Helm\nGuardian Greathelm\nQuality: 10\nImplicits: 0\n+110 to maximum Life\n60% increased Armour\n+30% to Fire Resistance\n+30% to Lightning Resistance\n",
            ),
            make_item(
                "body",
                Some("Body Armour"),
                "Rarity: RARE\nBastion Plate\nStone Cuirass\nQuality: 10\nImplicits: 0\n+180 to maximum Life\n+180 to Armour\n70% increased Armour\n+32% to Cold Resistance\n+32% to Lightning Resistance\n",
            ),
            make_item(
                "gloves",
                Some("Gloves"),
                "Rarity: RARE\nTitan Grips\nDestroyer Mitts\nQuality: 10\nImplicits: 0\n+95 to maximum Life\n55% increased Armour\n+28% to Fire Resistance\n+28% to Cold Resistance\n",
            ),
            make_item(
                "boots",
                Some("Boots"),
                "Rarity: RARE\nMarch Greaves\nTotemic Greaves\nQuality: 10\nImplicits: 0\n20% increased Movement Speed\n+95 to maximum Life\n+28% to Lightning Resistance\n+28% to Fire Resistance\n",
            ),
            make_item(
                "amulet",
                Some("Amulet"),
                "Rarity: RARE\nHeart Pendant\nCrimson Amulet\nImplicits: 1\n3 Life Regeneration per second\n+90 to maximum Life\n+18 to Strength\n+26% to Cold Resistance\n+26% to Lightning Resistance\n",
            ),
            make_item(
                "ring-1",
                Some("Ring 1"),
                "Rarity: RARE\nStone Band\nPrismatic Ring\nImplicits: 1\n+10% to all Elemental Resistances\n+85 to maximum Life\n+26% to Fire Resistance\n+26% to Cold Resistance\n",
            ),
            make_item(
                "ring-2",
                Some("Ring 2"),
                "Rarity: RARE\nVenom Loop\nAmethyst Ring\nImplicits: 1\n+12% to Chaos Resistance\n+85 to maximum Life\n+26% to Lightning Resistance\n+16% to Chaos Resistance\n",
            ),
            make_item(
                "belt",
                Some("Belt"),
                "Rarity: RARE\nIron Sash\nHeavy Belt\nImplicits: 2\nHas 2 Charm Slots\n25% increased Stun Threshold\n+100 to maximum Life\n+28% to Fire Resistance\n+28% to Cold Resistance\n",
            ),
            make_item(
                "flask-life",
                Some("Flask 1"),
                "Rarity: NORMAL\nUltimate Life Flask\nQuality: 10\n",
            ),
            make_item(
                "charm-freeze",
                Some("Charm 1"),
                "Rarity: NORMAL\nThawing Charm\nImplicits: 1\nUsed when you become Frozen\n",
            ),
            make_item(
                "charm-bleed",
                Some("Charm 2"),
                "Rarity: NORMAL\nStaunching Charm\nImplicits: 1\nUsed when you start Bleeding\n",
            ),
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
            clear_dps_floor: 0.0,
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

fn audit_with_shared_supervisor(
    spec: &BuildSpec,
    opts: &AuditOptions,
) -> poe2lab::guardrails::AuditReport {
    let paths = workspace_paths();
    let db = open_db();
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones.toml");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails.toml");
    let starter_profiles =
        StarterGearProfileFile::load_from_workspace(&paths).expect("load starter_gear.toml");
    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    audit_spec_with_supervisor(
        &paths,
        &mut sup,
        shared_graph(),
        &db,
        shared_keys(),
        &milestones,
        &guardrails,
        &starter_profiles,
        spec.meta.slug.clone(),
        InputFormat::BuildSpecToml,
        spec,
        opts,
    )
    .expect("audit_spec_with_supervisor")
}

fn verify_tier_a_add_node_matches_tier_c(
    sup: &mut PobSupervisor,
    base_spec: &BuildSpec,
    milestone: &str,
    add_node: u32,
    weapon_set_mode: u8,
    eval_ws: u8,
    keys_to_check: &[&str],
) -> (EvalOutput, EvalOutput) {
    let ctx = MilestoneContext::for_milestone(milestone).expect("milestone ctx");
    let base_xml = buildspec_to_xml(base_spec, &ctx).expect("render base XML");
    let loaded_base = sup.load_xml(&base_xml).expect("load base XML");
    assert!(
        !loaded_base.applied_state.has_mismatches(),
        "{}: base load had mismatches: {:?}",
        base_spec.meta.slug,
        loaded_base.applied_state
    );
    let group = primary_skill_group_for_ws(base_spec, eval_ws);
    let base_eval = sup
        .eval(Some(eval_ws), Some(group))
        .expect("eval base before delta");

    let delta_res = sup
        .delta(&[DeltaOverride {
            add_nodes: Some(vec![DeltaNodeAdd::new(add_node, weapon_set_mode)]),
            weapon_set: Some(eval_ws),
            main_socket_group: Some(group),
            use_full_dps: Some(true),
            skip_ehp: Some(false),
            ..Default::default()
        }])
        .expect("run Tier A delta");
    let post_delta_base = sup
        .eval(Some(eval_ws), Some(group))
        .expect("eval base after delta");
    for key in keys_to_check {
        if let Some(before) = base_eval.get_f64(key) {
            let after = post_delta_base.get_f64(key).unwrap_or_else(|| {
                panic!("{}: post-delta base missing {key}", base_spec.meta.slug)
            });
            assert_close(
                &format!("{}::no_leak::{key}", base_spec.meta.slug),
                after,
                before,
            );
        }
    }

    let mut tier_c_spec = base_spec.clone();
    match weapon_set_mode {
        0 => tier_c_spec.tree.nodes.push(add_node),
        1 => tier_c_spec.tree.weapon_set_1.push(add_node),
        2 => tier_c_spec.tree.weapon_set_2.push(add_node),
        3 => tier_c_spec.tree.weapon_set_3.push(add_node),
        other => panic!("unexpected weapon_set_mode {other}"),
    }
    let tier_c_xml = buildspec_to_xml(&tier_c_spec, &ctx).expect("render Tier C XML");
    let loaded_c = sup.load_xml(&tier_c_xml).expect("load Tier C XML");
    assert!(
        !loaded_c.applied_state.has_mismatches(),
        "{}: Tier C load had mismatches: {:?}",
        base_spec.meta.slug,
        loaded_c.applied_state
    );
    let tier_c_eval = sup.eval(Some(eval_ws), Some(group)).expect("eval Tier C");

    for key in keys_to_check {
        let tier_c_val = tier_c_eval.get_f64(key);
        let tier_a_val = delta_res[0].get_f64(key);
        match (tier_a_val, tier_c_val) {
            (Some(a), Some(c)) => {
                assert_close(
                    &format!("{}::tier_a_eq_c::{key}", base_spec.meta.slug),
                    a,
                    c,
                );
            }
            (None, None) => {}
            (a, c) => panic!(
                "{}: key {key} presence mismatch Tier A={a:?} vs Tier C={c:?}",
                base_spec.meta.slug
            ),
        }
    }
    (base_eval, tier_c_eval)
}

#[test]
fn scenario_matrix_tier_a_equals_tier_c_across_all_eight_archetypes() {
    let graph = shared_graph();
    let db = open_db();
    let keys = shared_keys();
    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let ci_spec = build_witch_ci_spec(graph, true);
    let ci_frontier = find_non_attribute_frontier_node(graph, &ci_spec);
    let (_, ci_eval) = verify_tier_a_add_node_matches_tier_c(
        &mut sup,
        &ci_spec,
        "endgame",
        ci_frontier,
        0,
        1,
        &[
            "Life",
            "EnergyShield",
            "ChaosMaximumHitTaken",
            "FireMaximumHitTaken",
            "TotalEHP",
            "TotalDPS",
            "FullDPS",
        ],
    );
    assert_close("ci_life_is_1", ci_eval.get_f64("Life").unwrap(), 1.0);
    assert!(
        ci_eval
            .get_f64("ChaosMaximumHitTaken")
            .unwrap()
            .is_infinite(),
        "CI ChaosMaximumHitTaken must be +inf"
    );

    let ey_spec = build_shadow_eternal_youth_spec(graph);
    let ey_frontier = find_non_attribute_frontier_node(graph, &ey_spec);
    let (_, ey_eval) = verify_tier_a_add_node_matches_tier_c(
        &mut sup,
        &ey_spec,
        "endgame",
        ey_frontier,
        0,
        1,
        &[
            "Life",
            "LifeRecharge",
            "EnergyShield",
            "EnergyShieldRecharge",
            "PhysicalMaximumHitTaken",
            "TotalDPS",
        ],
    );
    assert!(
        ey_eval.get_f64("LifeRecharge").unwrap_or(0.0) > 0.0,
        "Eternal Youth must populate LifeRecharge > 0"
    );

    let fb_spec = build_staged_channel_flameblast_spec(graph);
    let (_, fb_eval) = verify_tier_a_add_node_matches_tier_c(
        &mut sup,
        &fb_spec,
        "endgame",
        4739,
        0,
        1,
        &[
            "ChannelTime",
            "Speed",
            "AverageDamage",
            "TotalDPS",
            "FullDPS",
            "EnergyShield",
        ],
    );
    let fb_diag = detect_staged_channel_dps_from_eval(&fb_eval)
        .expect("10-stage Flameblast must trigger staged channel DPS diagnostic");
    assert!(
        fb_diag.inflation_factor > 5.0,
        "expected ~10x Flameblast inflation factor, got {}",
        fb_diag.inflation_factor
    );

    let bm_spec = build_blood_magic_life_cost_spec(graph);
    let bm_frontier = find_non_attribute_frontier_node(graph, &bm_spec);
    let (_, bm_eval) = verify_tier_a_add_node_matches_tier_c(
        &mut sup,
        &bm_spec,
        "endgame",
        bm_frontier,
        0,
        1,
        &["Life", "Mana", "LifePerSecondCost", "TotalDPS", "FullDPS"],
    );
    assert!(
        bm_eval.get_f64("LifePerSecondCost").unwrap_or(0.0) > 0.0,
        "Blood Magic Spark must incur LifePerSecondCost > 0"
    );

    let (_, ci_life_cost_eval) = verify_tier_a_add_node_matches_tier_c(
        &mut sup,
        &ci_spec,
        "endgame",
        48530,
        0,
        1,
        &["Life", "LifePerSecondCost", "ManaPerSecondCost", "TotalDPS"],
    );
    assert_close(
        "ci_plus_life_cost_life_is_1",
        ci_life_cost_eval.get_f64("Life").unwrap(),
        1.0,
    );
    assert!(
        ci_life_cost_eval
            .get_f64("LifePerSecondCost")
            .unwrap_or(0.0)
            > 0.0,
        "CI + node 48530 must produce LifePerSecondCost > 0"
    );
    let guardrails =
        GuardrailsFile::load_from_workspace(&workspace_paths()).expect("load guardrails");
    let balanced = guardrails.get("balanced").expect("balanced");
    let endgame_floors = balanced
        .survivability_for_milestone("endgame")
        .expect("endgame floors");
    let ci_obj = evaluate_outputs_objective(
        &ci_spec,
        balanced,
        endgame_floors,
        keys,
        &ci_life_cost_eval.outputs,
        &ci_life_cost_eval.non_finite_outputs,
        None,
        None,
        false,
    )
    .expect("evaluate CI + life-cost objective");
    assert!(
        ci_obj.resource_deficit >= 10.0 && !ci_obj.feasible,
        "CI + LifePerSecondCost > 0 must enforce fatal resource barrier: {ci_obj:?}"
    );

    let duelist = BuildSpec::from_file(&fixture_path("regress/duelist_maa_triset.toml"))
        .expect("load duelist triset fixture");
    let duelist_ctx = MilestoneContext::for_milestone("early-maps").expect("early-maps ctx");
    let duelist_xml = buildspec_to_xml(&duelist, &duelist_ctx).expect("render duelist XML");
    sup.load_xml(&duelist_xml).expect("load duelist triset");
    let mut base_armour_by_ws = BTreeMap::new();
    for ws in [1u8, 2u8, 3u8] {
        let g = primary_skill_group_for_ws(&duelist, ws);
        let ev = sup.eval(Some(ws), Some(g)).expect("eval duelist base ws");
        base_armour_by_ws.insert(ws, ev.get_f64("Armour").expect("Armour"));
    }

    let duelist_ref = &duelist;
    let ws_overrides: Vec<DeltaOverride> = [1u8, 2u8, 3u8]
        .into_iter()
        .flat_map(|target_ws| {
            [1u8, 2u8, 3u8]
                .into_iter()
                .map(move |eval_ws| DeltaOverride {
                    add_nodes: Some(vec![DeltaNodeAdd::new(46475, target_ws)]),
                    weapon_set: Some(eval_ws),
                    main_socket_group: Some(primary_skill_group_for_ws(duelist_ref, eval_ws)),
                    use_full_dps: Some(true),
                    skip_ehp: Some(false),
                    ..Default::default()
                })
        })
        .collect();
    let fwd_ws = sup.delta(&ws_overrides).expect("forward 3-WS delta batch");
    let rev_overrides: Vec<DeltaOverride> = ws_overrides.iter().cloned().rev().collect();
    let bwd_ws = sup.delta(&rev_overrides).expect("reverse 3-WS delta batch");
    for (idx, (f, b)) in fwd_ws.iter().zip(bwd_ws.iter().rev()).enumerate() {
        for key in ["Armour", "Evasion", "TotalDPS", "FullDPS"] {
            assert_close(
                &format!("ws3_order_indep[{idx}].{key}"),
                f.get_f64(key).unwrap_or(0.0),
                b.get_f64(key).unwrap_or(0.0),
            );
        }
    }
    for (t_idx, target_ws) in [1u8, 2u8, 3u8].into_iter().enumerate() {
        for (e_idx, eval_ws) in [1u8, 2u8, 3u8].into_iter().enumerate() {
            let res = &fwd_ws[t_idx * 3 + e_idx];
            let armour = res.get_f64("Armour").expect("Armour");
            let base_armour = base_armour_by_ws[&eval_ws];
            if target_ws == eval_ws {
                assert!(
                    armour > base_armour,
                    "adding 46475 to WS{target_ws} must increase Armour on WS{eval_ws}: {armour} vs {base_armour}"
                );
            } else {
                assert_close(
                    &format!("ws_isolation_target{target_ws}_eval{eval_ws}"),
                    armour,
                    base_armour,
                );
            }
        }
    }
    for target_ws in [1u8, 2u8, 3u8] {
        verify_tier_a_add_node_matches_tier_c(
            &mut sup,
            &duelist,
            "early-maps",
            46475,
            target_ws,
            target_ws,
            &[
                "Armour",
                "Evasion",
                "PhysicalMaximumHitTaken",
                "TotalDPS",
                "FullDPS",
            ],
        );
    }

    let granted_spec = build_item_granted_skill_spec(graph);
    let granted_frontier = find_non_attribute_frontier_node(graph, &granted_spec);
    let (_, granted_eval) = verify_tier_a_add_node_matches_tier_c(
        &mut sup,
        &granted_spec,
        "endgame",
        granted_frontier,
        0,
        1,
        &["Speed", "TotalDPS", "FullDPS", "Life"],
    );
    assert!(
        granted_eval.get_f64("FullDPS").unwrap_or(0.0) > 0.0,
        "skill_id-only granted Chaos Bolt must retain FullDPS > 0"
    );

    let multi_spec = build_multi_effect_gem_spec(graph);
    let blade_rows = db
        .entity_coverage("gem", "Metadata/Items/Gems/SkillGemBladeOfNight", "")
        .expect("query Blade of Night DB coverage");
    let (blade_status, blade_counts) = summarize_coverage(&blade_rows);
    assert_eq!(
        blade_status,
        CoverageOverallStatus::Partial,
        "data/poe2.db must aggregate Blade of Night's multi-effect coverage as Partial"
    );
    assert!(
        blade_counts.none > 0,
        "Blade of Night static DB coverage must include secondary-effect unparsed lines: {blade_counts:?}"
    );
    let multi_ctx = MilestoneContext::for_milestone("endgame").expect("endgame ctx");
    let multi_xml = buildspec_to_xml(&multi_spec, &multi_ctx).expect("render multi-effect XML");
    let loaded_multi = sup.load_xml(&multi_xml).expect("load multi-effect spec");
    let runtime_blade_cov = loaded_multi
        .applied_state
        .coverage
        .gems
        .iter()
        .find(|g| g.gem_id.as_deref() == Some("Metadata/Items/Gems/SkillGemBladeOfNight"))
        .expect("runtime Blade of Night coverage must report secondary-effect unsupported lines");
    assert!(!runtime_blade_cov.unsupported_lines.is_empty());
    let multi_frontier = find_non_attribute_frontier_node(graph, &multi_spec);
    verify_tier_a_add_node_matches_tier_c(
        &mut sup,
        &multi_spec,
        "endgame",
        multi_frontier,
        0,
        1,
        &["Life", "Evasion", "TotalDPS", "FullDPS"],
    );

    let tl_spec = build_time_lost_jewel_spec();
    let tl_ctx = MilestoneContext::for_milestone("early-maps").expect("early-maps ctx");
    let tl_xml = buildspec_to_xml(&tl_spec, &tl_ctx).expect("render Time-Lost XML");
    sup.load_xml(&tl_xml).expect("load Time-Lost base spec");

    let jewel_small = "\
Rarity: RARE
Small Radius Ruby
Time-Lost Ruby
Radius: Medium
Implicits: 0
Small Passive Skills in Radius also grant +5 to maximum Life
Notable Passive Skills in Radius also grant +10 to maximum Life";
    let jewel_large = "\
Rarity: RARE
Large Radius Ruby
Time-Lost Ruby
Radius: Medium
Implicits: 0
Small Passive Skills in Radius also grant +45 to maximum Life
Notable Passive Skills in Radius also grant +90 to maximum Life";

    let tl_batch = sup
        .delta(&[
            DeltaOverride {
                rep_slot_name: Some("Jewel 11753".to_string()),
                rep_item_raw: Some(jewel_small.to_string()),
                ..Default::default()
            },
            DeltaOverride {
                rep_slot_name: Some("Jewel 11753".to_string()),
                rep_item_raw: Some(jewel_large.to_string()),
                ..Default::default()
            },
            DeltaOverride {
                rep_slot_name: Some("Jewel 11753".to_string()),
                rep_item_raw: Some(jewel_large.to_string()),
                ..Default::default()
            },
            DeltaOverride {
                rep_slot_name: Some("Jewel 11753".to_string()),
                rep_item_raw: Some(jewel_small.to_string()),
                ..Default::default()
            },
        ])
        .expect("Time-Lost radius jewel delta batch");

    let life_s1 = tl_batch[0].get_f64("Life").expect("Life small 1");
    let life_l1 = tl_batch[1].get_f64("Life").expect("Life large 1");
    let life_l2 = tl_batch[2].get_f64("Life").expect("Life large 2");
    let life_s2 = tl_batch[3].get_f64("Life").expect("Life small 2");
    assert!(
        life_l1 > life_s1,
        "Large Time-Lost Ruby ({life_l1}) must exceed Small ({life_s1})"
    );
    assert_close("time_lost_large_cache_isolation", life_l1, life_l2);
    assert_close("time_lost_small_cache_isolation", life_s1, life_s2);

    for (label, raw, expected_life) in [
        ("time_lost_tier_c_small", jewel_small, life_s1),
        ("time_lost_tier_c_large", jewel_large, life_l1),
    ] {
        let mut tc = tl_spec.clone();
        tc.items
            .iter_mut()
            .find(|it| it.key == "jewel-ruby-1")
            .expect("jewel-ruby-1")
            .raw = raw.to_string();
        let tc_xml = buildspec_to_xml(&tc, &tl_ctx).expect("render Time-Lost Tier C XML");
        sup.load_xml(&tc_xml).expect("load Time-Lost Tier C");
        let tc_eval = sup.eval(Some(1), Some(1)).expect("eval Time-Lost Tier C");
        assert_close(label, tc_eval.get_f64("Life").expect("Life"), expected_life);
    }
}

#[test]
fn scenario_matrix_xml_round_trip_identity_across_all_eight_archetypes() {
    let graph = shared_graph();
    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let duelist_triset = BuildSpec::from_file(&fixture_path("regress/duelist_maa_triset.toml"))
        .expect("load duelist triset fixture");
    let shadow_endgame =
        BuildSpec::from_file(&fixture_path("regress/shadow_infiltrator_endgame.toml"))
            .expect("load shadow endgame fixture");

    let cases: Vec<(&str, BuildSpec, &str)> = vec![
        ("ci_witch", build_witch_ci_spec(graph, true), "endgame"),
        (
            "eternal_youth_shadow",
            build_shadow_eternal_youth_spec(graph),
            "endgame",
        ),
        (
            "staged_channel_flameblast",
            build_staged_channel_flameblast_spec(graph),
            "endgame",
        ),
        (
            "blood_magic_life_cost",
            build_blood_magic_life_cost_spec(graph),
            "endgame",
        ),
        ("triset_duelist_ws123", duelist_triset, "early-maps"),
        (
            "item_granted_skill_id_only",
            build_item_granted_skill_spec(graph),
            "endgame",
        ),
        (
            "multi_effect_gems",
            build_multi_effect_gem_spec(graph),
            "endgame",
        ),
        (
            "time_lost_radius_jewel",
            build_time_lost_jewel_spec(),
            "early-maps",
        ),
        ("shadow_variants_and_ws12", shadow_endgame, "endgame"),
    ];

    for (label, orig, milestone) in cases {
        let ctx = MilestoneContext::for_milestone(milestone).expect("milestone ctx");
        let xml_1 = buildspec_to_xml(&orig, &ctx)
            .unwrap_or_else(|e| panic!("{label}: buildspec_to_xml failed: {e}"));
        if label == "item_granted_skill_id_only" {
            assert!(
                xml_1.contains(r#"skillId="WeaponGrantedChaosboltPlayer""#)
                    && !xml_1.contains(r#"gemId="WeaponGrantedChaosboltPlayer""#),
                "{label}: buildspec_to_xml must emit skillId without conflating gemId"
            );
            let direct_rt = xml_to_buildspec(&xml_1).expect("direct xml_to_buildspec");
            assert_eq!(direct_rt.skills.len(), orig.skills.len());
            assert_eq!(direct_rt.skills[0].gems, orig.skills[0].gems);
            assert_eq!(direct_rt.skills[0].source, orig.skills[0].source);
            assert_eq!(direct_rt.skills[0].slot, orig.skills[0].slot);
            assert_eq!(direct_rt.skills[0].full_dps, orig.skills[0].full_dps);
        }
        let share_code = encode_share_code(&xml_1).expect("encode share code");
        let decoded_xml = decode_share_code(&share_code).expect("decode share code");
        assert_eq!(
            decoded_xml, xml_1,
            "{label}: share code encode/decode must be byte-identical"
        );

        let loaded_1 = sup
            .load_xml(&decoded_xml)
            .unwrap_or_else(|e| panic!("{label}: worker load_xml #1 failed: {e}"));
        assert!(
            !loaded_1.applied_state.has_mismatches(),
            "{label}: applied_state mismatches on load #1: {:?}",
            loaded_1.applied_state
        );
        let active_sets = active_weapon_sets_for_spec(&orig);
        let mut evals_1 = BTreeMap::new();
        for &ws in &active_sets {
            let group = primary_skill_group_for_ws(&orig, ws);
            let ev = sup
                .eval(Some(ws), Some(group))
                .unwrap_or_else(|e| panic!("{label}: eval #1 WS{ws} failed: {e}"));
            evals_1.insert(ws, ev);
        }

        let saved_xml_1 = sup.save_xml().expect("save_xml #1");
        let rt_1 = xml_to_buildspec(&saved_xml_1)
            .unwrap_or_else(|e| panic!("{label}: xml_to_buildspec #1 failed: {e}"));

        assert_eq!(
            rt_1.character, orig.character,
            "{label}: character mismatch"
        );
        let mut expected_nodes = orig.tree.nodes.clone();
        expected_nodes.sort_unstable();
        expected_nodes.dedup();
        assert_eq!(
            rt_1.tree.nodes, expected_nodes,
            "{label}: Set 0 tree.nodes mismatch"
        );
        assert_eq!(
            rt_1.tree.weapon_set_1, orig.tree.weapon_set_1,
            "{label}: WS1 nodes mismatch"
        );
        assert_eq!(
            rt_1.tree.weapon_set_2, orig.tree.weapon_set_2,
            "{label}: WS2 nodes mismatch"
        );
        assert_eq!(
            rt_1.tree.weapon_set_3, orig.tree.weapon_set_3,
            "{label}: WS3 nodes mismatch"
        );
        assert_eq!(
            rt_1.tree.attributes, orig.tree.attributes,
            "{label}: attribute overrides mismatch"
        );
        assert_eq!(
            rt_1.tree.variants, orig.tree.variants,
            "{label}: variant overrides mismatch"
        );
        assert_eq!(
            rt_1.tree.jewels.keys().collect::<Vec<_>>(),
            orig.tree.jewels.keys().collect::<Vec<_>>(),
            "{label}: jewel socket mapping mismatch"
        );
        assert_eq!(
            rt_1.skills.len(),
            orig.skills.len(),
            "{label}: skill group count mismatch"
        );
        for (o_grp, r_grp) in orig.skills.iter().zip(rt_1.skills.iter()) {
            assert_eq!(r_grp.enabled, o_grp.enabled, "{label}: skill enabled");
            assert_eq!(r_grp.sets, o_grp.sets, "{label}: skill sets");
            assert_eq!(r_grp.full_dps, o_grp.full_dps, "{label}: skill full_dps");
            assert_eq!(r_grp.slot, o_grp.slot, "{label}: skill slot");
            assert_eq!(r_grp.source, o_grp.source, "{label}: skill source");
            assert_eq!(r_grp.gems.len(), o_grp.gems.len(), "{label}: gem count");
            for (o_gem, r_gem) in o_grp.gems.iter().zip(r_grp.gems.iter()) {
                if o_gem.id.is_empty() {
                    assert!(
                        r_gem.skill_id == o_gem.skill_id || !r_gem.id.is_empty(),
                        "{label}: skill_id-only gem lost both skill_id and gem_id: {r_gem:?}"
                    );
                } else {
                    assert_eq!(r_gem.id, o_gem.id, "{label}: gem id");
                    assert_eq!(r_gem.skill_id, o_gem.skill_id, "{label}: gem skill_id");
                }
                assert_eq!(r_gem.level, o_gem.level, "{label}: gem level");
                assert_eq!(r_gem.quality, o_gem.quality, "{label}: gem quality");
                assert_eq!(
                    r_gem.skill_stage_count, o_gem.skill_stage_count,
                    "{label}: gem skill_stage_count"
                );
            }
        }
        assert_eq!(rt_1.items.len(), orig.items.len(), "{label}: item count");
        assert_eq!(rt_1.runes, orig.runes, "{label}: runes mismatch");

        let xml_2 = buildspec_to_xml(&rt_1, &ctx).expect("render XML #2");
        let loaded_2 = sup.load_xml(&xml_2).expect("load XML #2");
        assert!(
            !loaded_2.applied_state.has_mismatches(),
            "{label}: mismatches on load #2: {:?}",
            loaded_2.applied_state
        );
        for &ws in &active_sets {
            let group = primary_skill_group_for_ws(&rt_1, ws);
            let ev_2 = sup.eval(Some(ws), Some(group)).expect("eval #2");
            assert_eq!(
                ev_2.outputs, evals_1[&ws].outputs,
                "{label}: round-trip WS{ws} outputs drifted"
            );
        }
        let saved_xml_2 = sup.save_xml().expect("save_xml #2");
        let rt_2 = xml_to_buildspec(&saved_xml_2).expect("xml_to_buildspec #2");
        assert_eq!(
            rt_1, rt_2,
            "{label}: second round-trip must be literal BuildSpec structural identity"
        );

        let default_ws = rt_1.character.weapon_set.clamp(1, 3);
        let default_group = rt_1.character.main_socket_group.max(1) as usize;
        let default_eval = sup
            .eval(Some(default_ws), Some(default_group))
            .expect("eval default ws for PlayerStat parity");
        let embedded =
            parse_embedded_player_stats(&saved_xml_2).expect("parse embedded PlayerStat");
        let parity = verify_player_stat_parity(&embedded, &default_eval);
        assert!(
            parity.ok,
            "{label}: SaveDB PlayerStat parity failed: {:?}",
            parity.mismatches
        );
    }
}

#[test]
fn scenario_matrix_optimizer_non_regression_and_guardrail_safety() {
    let paths = workspace_paths();
    let graph = shared_graph();
    let db = open_db();
    let keys = shared_keys();
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails");
    let starter_profiles =
        StarterGearProfileFile::load_from_workspace(&paths).expect("load starter_gear");
    let balanced = guardrails.get("balanced").expect("balanced profile");
    let endgame_profile = milestones.get("endgame").expect("endgame profile");
    let endgame_ctx = endgame_profile.to_milestone_context();

    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let ci_seed = build_witch_ci_spec(graph, true);
    let ci_fill = greedy_fill(
        graph,
        &ci_seed,
        endgame_profile,
        balanced,
        &starter_profiles,
        keys,
        &mut sup,
        &GreedyFillConfig {
            seed: 7,
            max_bundle_cost: 6,
            max_candidates_per_step: Some(36),
            max_main_points: Some(ci_seed.tree.nodes.len() as u32 + 8),
            ..Default::default()
        },
    )
    .expect("CI greedy_fill");
    assert!(
        ci_fill.tree_validation.legal,
        "CI greedy_fill must stay 8-rule legal: {:?}",
        ci_fill.tree_validation.violations
    );
    assert!(
        !ci_fill.spec.tree.nodes.contains(&48530) && !ci_fill.spec.tree.nodes.contains(&14294),
        "CI greedy_fill must never allocate fatal life-cost nodes 48530/14294"
    );
    assert!(
        ci_fill.final_metrics.barrier_violation <= ci_fill.initial_metrics.barrier_violation + 1e-6,
        "CI greedy_fill regressed barrier violation: {} -> {}",
        ci_fill.initial_metrics.barrier_violation,
        ci_fill.final_metrics.barrier_violation
    );
    let ci_xml = buildspec_to_xml(&ci_fill.spec, &endgame_ctx).expect("render CI fill XML");
    sup.load_xml(&ci_xml).expect("Tier C load CI fill");
    let ci_eval = sup.eval(Some(1), Some(1)).expect("Tier C eval CI fill");
    assert_close("ci_opt_life", ci_eval.get_f64("Life").unwrap(), 1.0);
    assert!(
        ci_eval.get_f64("LifePerSecondCost").unwrap_or(0.0) <= 1e-6,
        "CI optimizer output must keep LifePerSecondCost == 0"
    );
    let mut ci_ws_evals = BTreeMap::new();
    ci_ws_evals.insert(1u8, ci_eval);
    let ci_p5 = run_pass5_resources_with_db(&ci_fill.spec, balanced, keys, &ci_ws_evals, Some(&db))
        .expect("CI Pass 5 check");
    assert!(
        !ci_p5
            .findings
            .iter()
            .any(|f| f.code == "CI_LIFE_COST_FATAL"),
        "CI optimizer output triggered CI_LIFE_COST_FATAL: {:?}",
        ci_p5.findings
    );

    let ey_seed = build_shadow_eternal_youth_spec(graph);
    let ey_fill = greedy_fill(
        graph,
        &ey_seed,
        endgame_profile,
        balanced,
        &starter_profiles,
        keys,
        &mut sup,
        &GreedyFillConfig {
            seed: 11,
            max_bundle_cost: 5,
            max_candidates_per_step: Some(24),
            max_main_points: Some(ey_seed.tree.nodes.len() as u32 + 6),
            ..Default::default()
        },
    )
    .expect("Eternal Youth greedy_fill");
    assert!(
        ey_fill.tree_validation.legal,
        "Eternal Youth greedy_fill must stay 8-rule legal: {:?}",
        ey_fill.tree_validation.violations
    );
    assert!(
        ey_fill.final_metrics.barrier_violation <= ey_fill.initial_metrics.barrier_violation + 1e-6,
        "Eternal Youth greedy_fill regressed barrier violation"
    );
    let ey_xml = buildspec_to_xml(&ey_fill.spec, &endgame_ctx).expect("render EY fill XML");
    sup.load_xml(&ey_xml).expect("Tier C load EY fill");
    let ey_eval = sup.eval(Some(1), Some(1)).expect("Tier C eval EY fill");
    assert!(
        ey_eval.get_f64("LifeRecharge").unwrap_or(0.0) > 0.0,
        "Eternal Youth optimizer output must retain LifeRecharge > 0"
    );

    let duelist = BuildSpec::from_file(&fixture_path("regress/duelist_maa_triset.toml"))
        .expect("load duelist triset");
    let ws_split = optimize_weapon_set_split(
        &paths,
        &mut sup,
        graph,
        keys,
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
    .expect("3-WS optimize_weapon_set_split");
    assert_eq!(ws_split.active_weapon_sets, vec![1, 2, 3]);
    assert!(ws_split.tier_c_verified);
    assert!(
        ws_split.tree_legality.legal,
        "3-WS split must be 8-rule legal: {:?}",
        ws_split.tree_legality.violations
    );
    assert!(
        ws_split.total_dps_gain_pct >= -1e-6,
        "3-WS split must not regress combined DPS: {}%",
        ws_split.total_dps_gain_pct
    );

    let fb_spec = build_staged_channel_flameblast_spec(graph);
    let fb_supports = rank_supports(
        &mut sup,
        &db,
        keys,
        &milestones,
        &fb_spec,
        &SupportRankOptions {
            group_index: 1,
            metric: SupportRankMetric::CombinedDps,
            top_n: 5,
            candidate_support_ids: Some(vec![
                "Metadata/Items/Gems/SupportGemControlledDestruction".to_string(),
                "Metadata/Items/Gems/SupportGemElementalFocus".to_string(),
                "Metadata/Items/Gem/SupportGemConsideredCasting".to_string(),
            ]),
            ..Default::default()
        },
    )
    .expect("rank supports on 10-stage Flameblast");
    assert!(!fb_supports.rankings.is_empty());
    assert!(
        fb_supports.rankings[0].combined_dps.delta > 0.0,
        "top support for 10-stage Flameblast must increase CombinedDPS"
    );

    let multi_spec = build_multi_effect_gem_spec(graph);
    let multi_supports = rank_supports(
        &mut sup,
        &db,
        keys,
        &milestones,
        &multi_spec,
        &SupportRankOptions {
            group_index: 1,
            metric: SupportRankMetric::CombinedDps,
            top_n: 5,
            candidate_support_ids: Some(vec![
                "Metadata/Items/Gems/SupportGemMartialTempo".to_string(),
                "Metadata/Items/Gems/SupportGemElementalFocus".to_string(),
            ]),
            ..Default::default()
        },
    )
    .expect("rank supports on multi-effect Explosive Shot");
    assert!(!multi_supports.rankings.is_empty());
    assert!(
        multi_supports.rankings[0].combined_dps.delta > 0.0,
        "top support for multi-effect Explosive Shot must improve CombinedDPS"
    );

    let coc_scan = compatible_supports_for_group(&db, &multi_spec.skills[1], None, true)
        .expect("scan compatible supports for multi-effect CoC group");
    let coc_ids: BTreeSet<&str> = coc_scan
        .compatible
        .iter()
        .map(|s| s.gem_id.as_str())
        .collect();
    assert!(coc_ids.contains("Metadata/Items/Gems/SupportGemElementalFocus"));
    assert!(!coc_ids.contains("Metadata/Items/Gems/SupportGemUnleash"));

    let granted_spec = build_item_granted_skill_spec(graph);
    let granted_scan = compatible_supports_for_group(&db, &granted_spec.skills[0], None, true)
        .expect("scan compatible supports for item-granted WeaponGrantedChaosboltPlayer");
    assert_eq!(
        granted_scan.active_skill_ids,
        vec!["WeaponGrantedChaosboltPlayer".to_string()]
    );
    assert!(
        !granted_scan.compatible.is_empty(),
        "item-granted WeaponGrantedChaosboltPlayer must yield compatible supports"
    );
    let granted_ids: BTreeSet<&str> = granted_scan
        .compatible
        .iter()
        .map(|s| s.gem_id.as_str())
        .collect();
    assert!(granted_ids.contains("Metadata/Items/Gem/SupportGemConsideredCasting"));
    assert!(granted_ids.contains("Metadata/Items/Gems/SupportGemChaosMastery"));
    assert!(!granted_ids.contains("Metadata/Items/Gems/SupportGemArcaneTempo"));
    assert!(!granted_ids.contains("Metadata/Items/Gems/SupportGemControlledDestruction"));

    let granted_supports = rank_supports(
        &mut sup,
        &db,
        keys,
        &milestones,
        &granted_spec,
        &SupportRankOptions {
            group_index: 1,
            metric: SupportRankMetric::CombinedDps,
            top_n: 5,
            candidate_support_ids: Some(vec![
                "Metadata/Items/Gem/SupportGemConsideredCasting".to_string(),
                "Metadata/Items/Gems/SupportGemChaosMastery".to_string(),
                "Metadata/Items/Gems/SupportGemChaosInfusion".to_string(),
            ]),
            ..Default::default()
        },
    )
    .expect("rank supports on item-granted WeaponGrantedChaosboltPlayer");
    assert!(
        granted_supports.skipped_errors.is_empty(),
        "item-granted Chaos Bolt rank_supports must have empty skipped_errors: {:?}",
        granted_supports.skipped_errors
    );
    assert!(!granted_supports.rankings.is_empty());
    assert!(
        granted_supports.rankings[0].combined_dps.delta > 0.0,
        "top support for item-granted Chaos Bolt must increase CombinedDPS: {:?}",
        granted_supports.rankings[0]
    );

    let spellslinger_gem = GemSpec {
        id: String::new(),
        skill_id: Some("MetaSpellslingerPlayer".to_string()),
        level: 10,
        quality: 0,
        enabled: true,
        ..Default::default()
    };
    let spellslinger_solo_group = make_group(
        "triggered",
        false,
        "Spellslinger Solo",
        vec![1],
        vec![spellslinger_gem.clone()],
    );
    let spellslinger_solo_scan =
        compatible_supports_for_group(&db, &spellslinger_solo_group, None, true)
            .expect("scan compatible supports for standalone MetaSpellslingerPlayer");
    assert_eq!(
        spellslinger_solo_scan.active_skill_ids,
        vec!["MetaSpellslingerPlayer".to_string()]
    );
    assert!(!spellslinger_solo_scan.compatible.is_empty());
    let spellslinger_solo_ids: BTreeSet<&str> = spellslinger_solo_scan
        .compatible
        .iter()
        .map(|s| s.gem_id.as_str())
        .collect();
    assert!(spellslinger_solo_ids.contains("Metadata/Items/Gem/SupportGemCapacitor"));
    assert!(spellslinger_solo_ids.contains("Metadata/Items/Gem/SupportGemEnergyRetention"));

    let spellslinger_fireball_group = make_group(
        "triggered",
        false,
        "Spellslinger Fireball",
        vec![1],
        vec![
            spellslinger_gem,
            make_gem("Metadata/Items/Gem/SkillGemFireball", 20),
        ],
    );
    let spellslinger_fb_scan =
        compatible_supports_for_group(&db, &spellslinger_fireball_group, None, true)
            .expect("scan compatible supports for MetaSpellslingerPlayer + Fireball");
    let spellslinger_fb_ids: BTreeSet<&str> = spellslinger_fb_scan
        .compatible
        .iter()
        .map(|s| s.gem_id.as_str())
        .collect();
    assert!(spellslinger_fb_ids.contains("Metadata/Items/Gems/SupportGemElementalFocus"));
    assert!(spellslinger_fb_ids.contains("Metadata/Items/Gem/SupportGemCapacitor"));
    assert!(
        !spellslinger_fb_ids.contains("Metadata/Items/Gems/SupportGemUnleash"),
        "SupportSpellslingerPlayer must add Triggered to socketed Fireball and exclude Unleash"
    );

    let mana_drain_group = make_group(
        "utility",
        false,
        "Mana Drain Wand",
        vec![1],
        vec![GemSpec {
            id: String::new(),
            skill_id: Some("ManaDrainPlayer".to_string()),
            level: 10,
            quality: 0,
            enabled: true,
            ..Default::default()
        }],
    );
    let mana_drain_scan = compatible_supports_for_group(&db, &mana_drain_group, None, true)
        .expect("scan compatible supports for skill_id-only ManaDrainPlayer");
    assert_eq!(
        mana_drain_scan.active_skill_ids,
        vec!["ManaDrainPlayer".to_string()]
    );
    assert!(!mana_drain_scan.compatible.is_empty());
    let mana_drain_ids: BTreeSet<&str> = mana_drain_scan
        .compatible
        .iter()
        .map(|s| s.gem_id.as_str())
        .collect();
    assert!(mana_drain_ids.contains("Metadata/Items/Gems/SupportGemArcaneTempo"));
    assert!(!mana_drain_ids.contains("Metadata/Items/Gems/SupportGemControlledDestruction"));

    let mut shadow_enchant =
        BuildSpec::from_file(&fixture_path("regress/shadow_infiltrator_endgame.toml"))
            .expect("load shadow endgame");
    if let Some(amulet) = shadow_enchant
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Amulet"))
    {
        amulet.raw = apply_anoint_line_to_item_raw(&amulet.raw, "Pure Power");
        assert_eq!(amulet.raw.matches("Allocates ").count(), 1);
    }
    let anoint_rep = propose_anoints(
        &mut sup,
        &db,
        keys,
        &milestones,
        &shadow_enchant,
        &AnointOptions {
            metric: AnointMetric::FullDps,
            top_n: 5,
            candidate_node_ids: Some(vec![38535, 28975]),
            verify_top_with_tier_c: true,
            ..Default::default()
        },
    )
    .expect("propose_anoints on shadow with existing {enchant}");
    assert!(!anoint_rep.recommendations.is_empty());
    assert!(
        anoint_rep.recommendations[0].full_dps.delta >= 0.0,
        "top proposed anoint must not regress FullDPS"
    );
    if let Some(ver) = &anoint_rep.top_tier_c_verification {
        assert!(
            ver.verified,
            "top proposed anoint must pass Tier C verification: {ver:?}"
        );
    }
    let grants = EngineTreeGrants::infer_from_tree(graph, &shadow_enchant);
    assert!(
        validate_tree(graph, &shadow_enchant, &endgame_ctx, &grants).legal,
        "anointed shadow spec tree must remain legal"
    );
}

#[test]
fn scenario_matrix_guardrails_pass1_through_pass6_negative_checks() {
    let paths = workspace_paths();
    let graph = shared_graph();
    let db = open_db();
    let keys = shared_keys();
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones");
    let balanced = guardrails.get("balanced").expect("balanced");
    let fast_opts = AuditOptions {
        skip_starter_gear: true,
        ..AuditOptions::default()
    };

    let mut pass1_multi = build_multi_effect_gem_spec(graph);
    pass1_multi.meta.core_mechanics = vec![
        "gem:Metadata/Items/Gems/SkillGemBladeOfNight".to_string(),
        "Definitely Nonexistent Mechanic".to_string(),
    ];
    let r_p1 = audit_with_shared_supervisor(&pass1_multi, &fast_opts);
    assert!(!r_p1.passed);
    assert!(r_p1.engine_unverified);
    assert!(r_p1.has_finding_code("CORE_MECHANIC_UNPARSED"));
    assert!(r_p1.has_finding_code("CORE_MECHANIC_NOT_IN_BUILD"));

    let mut pass1_charms = clean_act6_warrior_baseline();
    for idx in 1..=4 {
        pass1_charms.items.push(make_item(
            &format!("extra-charm-{idx}"),
            Some(&format!("Charm {idx}")),
            "Rarity: NORMAL\nThawing Charm\nImplicits: 1\nUsed when you become Frozen\n",
        ));
    }
    let r_p1_charms = audit_with_shared_supervisor(&pass1_charms, &fast_opts);
    assert!(!r_p1_charms.passed);
    assert!(r_p1_charms.engine_unverified);
    assert!(r_p1_charms.has_finding_code("ENGINE_LIMIT_CHARMS_OVER_3"));

    let mut pass2_cheat = clean_act6_warrior_baseline();
    pass2_cheat
        .config
        .insert("conditionEnemyShocked".to_string(), ConfigValue::Bool(true));
    pass2_cheat
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Flask 1"))
        .expect("Flask 1")
        .active = true;
    pass2_cheat
        .custom_modifier_blocks
        .push(CustomModifierBlock {
            title: "PoB Warrior Padding".to_string(),
            enabled: true,
            text: "50% more Damage".to_string(),
        });
    let r_p2 = audit_with_shared_supervisor(&pass2_cheat, &fast_opts);
    assert!(!r_p2.passed);
    assert!(r_p2.has_finding_code("UNCLAIMED_CONFIG_TOGGLE"));
    assert!(r_p2.has_finding_code("UNCLAIMED_FLASK_OR_CHARM_TOGGLE"));
    assert!(r_p2.has_finding_code("CUSTOM_CONFIG_MODS_DISALLOWED"));

    let fb_spec = build_staged_channel_flameblast_spec(graph);
    let r_fb = audit_with_shared_supervisor(&fb_spec, &fast_opts);
    let fb_warn = r_fb
        .findings
        .iter()
        .find(|f| f.code == "STAGED_CHANNEL_DPS_INFLATED")
        .expect("10-stage Flameblast must emit STAGED_CHANNEL_DPS_INFLATED");
    assert_eq!(fb_warn.pass, 2);
    assert_eq!(fb_warn.severity, FindingSeverity::Warning);
    assert!(
        r_fb.headline_metrics
            .as_ref()
            .and_then(|m| m.effective_channel_dps)
            .is_some_and(|v| v > 0.0)
    );

    let mut pass3_enablers = clean_act6_warrior_baseline();
    pass3_enablers.items.push(ItemSpec {
        key: "enabler-unparsed".to_string(),
        slot: Some("Ring 1".to_string()),
        raw: "\
Rarity: UNIQUE
The Taming
Prismatic Ring
Implicits: 1
+10% to all Elemental Resistances
+20% to all Elemental Resistances
20% increased Damage for each type of Elemental Ailment on Enemy
Wind Skills which can be boosted by Elemental Ground Surfaces have:
50% chance to count as being boosted by Ignited Ground,
50% chance to count as being boosted by Shocked Ground,
50% chance to count as being boosted by Chilled Ground
"
        .to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: true,
    });
    pass3_enablers
        .items
        .retain(|it| it.key != "ring-1" || it.build_enabler);
    pass3_enablers.items.push(ItemSpec {
        key: "enabler-extra".to_string(),
        slot: Some("Boots".to_string()),
        raw: "Rarity: UNIQUE\nWanderlust\nWrapped Sandals\n20% increased Movement Speed\n+15 to maximum Energy Shield\n+5 to Dexterity\nYour speed is unaffected by Slows\n"
            .to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: true,
    });
    pass3_enablers
        .items
        .retain(|it| it.key != "boots" || it.build_enabler);
    let r_p3_enablers = audit_with_shared_supervisor(&pass3_enablers, &AuditOptions::default());
    assert!(!r_p3_enablers.passed);
    assert!(r_p3_enablers.has_finding_code("TOO_MANY_BUILD_ENABLER_UNIQUES"));
    assert!(r_p3_enablers.has_finding_code("UNPARSED_BUILD_ENABLER_UNIQUE"));

    let mut pass3_collapse = clean_act6_warrior_baseline();
    pass3_collapse.meta.milestone = "early-maps".to_string();
    pass3_collapse.character.level = 78;
    pass3_collapse.tree.nodes = vec![3936, 38646];
    pass3_collapse.tree.attributes = AttributeOverrides::default();
    pass3_collapse.tree.required = vec![3936];
    pass3_collapse.meta.core_mechanics = vec!["passive:3936".to_string()];
    pass3_collapse.answers.clear();
    pass3_collapse
        .items
        .retain(|it| !matches!(it.slot.as_deref(), Some("Charm 1" | "Charm 2")));
    let r_p3_collapse = audit_with_shared_supervisor(&pass3_collapse, &AuditOptions::default());
    assert!(!r_p3_collapse.passed);
    assert!(
        r_p3_collapse.has_finding_code("STARTER_GEAR_SURVIVABILITY_FAILED"),
        "expected STARTER_GEAR_SURVIVABILITY_FAILED, got {:?}",
        r_p3_collapse.findings
    );

    let mut pass4_glass = clean_act6_warrior_baseline();
    pass4_glass.meta.milestone = "early-maps".to_string();
    pass4_glass.character.level = 78;
    pass4_glass.answers.clear();
    pass4_glass
        .items
        .retain(|it| matches!(it.slot.as_deref(), Some("Weapon 1")));
    let r_p4_glass = audit_with_shared_supervisor(&pass4_glass, &fast_opts);
    assert!(!r_p4_glass.passed);
    assert!(r_p4_glass.has_finding_code("UNCAPPED_ELEMENTAL_RESIST"));
    assert!(r_p4_glass.has_finding_code("BELOW_PHYS_MAX_HIT_FLOOR"));
    assert!(r_p4_glass.has_finding_code("BELOW_ELEM_MAX_HIT_FLOOR"));
    assert!(r_p4_glass.has_finding_code("MISSING_AILMENT_ANSWER"));

    let ey_spec = build_shadow_eternal_youth_spec(graph);
    let r_ey = audit_with_shared_supervisor(&ey_spec, &fast_opts);
    let ey_p4 = r_ey
        .pass4_survivability
        .as_ref()
        .expect("Eternal Youth must complete Pass 4 without missing EnergyShieldRecharge");
    assert!(ey_p4.recovery.life_recharge > 0.0);

    let endgame_floors = balanced
        .survivability_for_milestone("endgame")
        .expect("endgame floors");
    let endgame_ctx = milestones
        .get("endgame")
        .expect("endgame")
        .to_milestone_context();
    let ci_spec = build_witch_ci_spec(graph, false);
    let base_ci_eval = {
        let mut sup = shared_supervisor()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let xml = buildspec_to_xml(&ci_spec, &endgame_ctx).expect("render CI XML");
        sup.load_xml(&xml).expect("load CI XML");
        sup.eval(Some(1), Some(1)).expect("eval CI")
    };
    let mut naked_ci_eval = base_ci_eval.clone();
    naked_ci_eval
        .outputs
        .insert("EnergyShield".to_string(), OutputScalar::Number(200.0));
    naked_ci_eval.outputs.insert(
        "EnergyShieldRecharge".to_string(),
        OutputScalar::Number(500.0),
    );
    naked_ci_eval.outputs.insert(
        "EnergyShieldRegenRecovery".to_string(),
        OutputScalar::Number(0.0),
    );
    naked_ci_eval
        .outputs
        .insert("StunAvoidChance".to_string(), OutputScalar::Number(0.0));
    naked_ci_eval
        .outputs
        .insert("StunThreshold".to_string(), OutputScalar::Number(50.0));
    let mut ci_req_floors = endgame_floors.clone();
    ci_req_floors.required_ailments = vec!["stun".to_string(), "freeze".to_string()];
    let mut naked_ci_spec = ci_spec.clone();
    naked_ci_spec.answers.clear();
    naked_ci_spec
        .items
        .retain(|it| !matches!(it.slot.as_deref(), Some("Charm 1" | "Charm 2")));
    let p4_naked_ci = run_pass4_survivability(
        &naked_ci_spec,
        &ci_req_floors,
        keys,
        &naked_ci_eval,
        graph,
        &db,
    )
    .expect("Pass 4 on naked CI");
    assert!(!p4_naked_ci.passed);
    assert!(
        p4_naked_ci
            .findings
            .iter()
            .any(|f| f.code == "MISSING_RECOVERY_PLAN")
    );
    assert!(
        p4_naked_ci
            .findings
            .iter()
            .any(|f| f.code == "MISSING_AILMENT_ANSWER")
    );

    let mut degen_masked = base_ci_eval;
    degen_masked
        .outputs
        .insert("Life".to_string(), OutputScalar::Number(2000.0));
    degen_masked.outputs.insert(
        "ChaosMaximumHitTaken".to_string(),
        OutputScalar::Number(9000.0),
    );
    degen_masked.outputs.insert(
        "LifeRegenRecovery".to_string(),
        OutputScalar::Number(-100.0),
    );
    degen_masked.outputs.insert(
        "EnergyShieldRegenRecovery".to_string(),
        OutputScalar::Number(500.0),
    );
    let p4_degen =
        run_pass4_survivability(&ci_spec, endgame_floors, keys, &degen_masked, graph, &db)
            .expect("Pass 4 masked life degen");
    assert!(
        p4_degen
            .findings
            .iter()
            .any(|f| f.code == "NEGATIVE_NET_REGEN"),
        "positive ES regen must not mask negative Life regen: {:?}",
        p4_degen.findings
    );

    let mut pass5_ci_life_cost = build_witch_ci_spec(graph, true);
    pass5_ci_life_cost.tree.nodes.push(48530);
    pass5_ci_life_cost.uptime_claims.push(UptimeClaim {
        var: "conditionFullLife".to_string(),
        value: ConfigValue::Bool(true),
        uptime: 1.0,
        source: ClaimSource {
            kind: "passive".to_string(),
            id: "passive:56349".to_string(),
        },
    });
    let r_p5_ci = audit_with_shared_supervisor(&pass5_ci_life_cost, &fast_opts);
    assert!(!r_p5_ci.passed);
    assert!(
        r_p5_ci.has_finding_code("CI_LIFE_COST_FATAL"),
        "expected CI_LIFE_COST_FATAL, got {:?}",
        r_p5_ci.findings
    );

    let bm_spec = build_blood_magic_life_cost_spec(graph);
    let r_p5_bm = audit_with_shared_supervisor(&bm_spec, &fast_opts);
    assert!(!r_p5_bm.passed);
    assert!(r_p5_bm.has_finding_code("INSUFFICIENT_LIFE_COST_SUSTAIN"));

    let mut pass5_spirit_attr = clean_act6_warrior_baseline();
    for idx in 1..=5 {
        pass5_spirit_attr.skills.push(make_group(
            "persistent",
            false,
            &format!("Spirit Hog {idx}"),
            vec![1],
            vec![make_gem("Metadata/Items/Gems/SkillGemGhostDance", 14)],
        ));
    }
    pass5_spirit_attr.skills.push(make_group(
        "utility",
        false,
        "High Int Gem",
        vec![1],
        vec![make_gem("Metadata/Items/Gems/SkillGemSpark", 14)],
    ));
    let r_p5_sa = audit_with_shared_supervisor(&pass5_spirit_attr, &fast_opts);
    assert!(!r_p5_sa.passed);
    assert!(r_p5_sa.has_finding_code("NEGATIVE_SPIRIT"));
    assert!(r_p5_sa.has_finding_code("UNMET_ATTRIBUTE_REQUIREMENT"));

    let mut pass5_mana_eval = {
        let mut sup = shared_supervisor()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let act6_ctx = milestones.get("act6").expect("act6").to_milestone_context();
        let xml = buildspec_to_xml(&clean_act6_warrior_baseline(), &act6_ctx)
            .expect("render act6 baseline XML");
        sup.load_xml(&xml).expect("load act6 baseline");
        sup.eval(Some(1), Some(1)).expect("eval act6 baseline")
    };
    pass5_mana_eval
        .outputs
        .insert("ManaPerSecondCost".to_string(), OutputScalar::Number(90.0));
    pass5_mana_eval
        .outputs
        .insert("ManaRegenRecovery".to_string(), OutputScalar::Number(10.0));
    pass5_mana_eval
        .outputs
        .insert("ManaLeechRateTotal".to_string(), OutputScalar::Number(0.0));
    let mut mana_ws_evals = BTreeMap::new();
    mana_ws_evals.insert(1u8, pass5_mana_eval);
    let p5_mana = run_pass5_resources_with_db(
        &clean_act6_warrior_baseline(),
        balanced,
        keys,
        &mana_ws_evals,
        Some(&db),
    )
    .expect("Pass 5 mana sustain check");
    assert!(!p5_mana.passed);
    assert!(
        p5_mana
            .findings
            .iter()
            .any(|f| f.code == "INSUFFICIENT_MANA_SUSTAIN")
    );

    let mut pass5_swap = clean_act6_warrior_baseline();
    let base_mace_raw = pass5_swap
        .items
        .iter()
        .find(|it| it.slot.as_deref() == Some("Weapon 1"))
        .expect("Weapon 1")
        .raw
        .clone();
    for it in &mut pass5_swap.items {
        if it.slot.as_deref() != Some("Weapon 2") {
            it.raw = it
                .raw
                .lines()
                .filter(|l| !l.to_ascii_lowercase().contains("resistance"))
                .collect::<Vec<_>>()
                .join("\n");
        }
    }
    if let Some(shield) = pass5_swap
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Weapon 2"))
    {
        shield.raw.push_str(
            "\n+100% to Fire Resistance\n+100% to Cold Resistance\n+100% to Lightning Resistance\n+60% to Chaos Resistance\n",
        );
    }
    pass5_swap
        .items
        .push(make_item("ws2-mace", Some("Weapon 1 Swap"), &base_mace_raw));
    let r_p5_swap = audit_with_shared_supervisor(&pass5_swap, &fast_opts);
    assert!(!r_p5_swap.passed);
    assert!(r_p5_swap.has_finding_code("SWAP_RESIST_FLOOR_FAILED"));
    assert!(r_p5_swap.has_finding_code("SWAP_ELEM_MAX_HIT_DROP_EXCEEDED"));

    let mut pass6_clunk = clean_act6_warrior_baseline();
    for (idx, gem_id) in [
        (1, "Metadata/Items/Gems/SkillGemSunder"),
        (2, "Metadata/Items/Gems/SkillGemRollingSlam"),
        (3, "Metadata/Items/Gems/SkillGemEarthquake"),
        (4, "Metadata/Items/Gems/SkillGemBoneshatter"),
    ] {
        pass6_clunk.skills.push(make_group(
            "clear_primary",
            false,
            &format!("Extra Clear {idx}"),
            vec![1],
            vec![make_gem(gem_id, 10)],
        ));
    }
    pass6_clunk.skills.push(make_group(
        "triggered",
        false,
        "Fake Triggered Fireball",
        vec![1],
        vec![make_gem("Metadata/Items/Gem/SkillGemFireball", 10)],
    ));
    pass6_clunk.skills.push(make_group(
        "mystery_unrecognized_role",
        false,
        "Bogus Role Group",
        vec![1],
        vec![make_gem("Metadata/Items/Gem/SkillGemFireball", 10)],
    ));
    pass6_clunk.skills.push(make_group(
        "maintenance_buff",
        false,
        "Short Loop Spark",
        vec![1],
        vec![make_gem("Metadata/Items/Gems/SkillGemSpark", 1)],
    ));
    let r_p6_full = audit_with_shared_supervisor(&pass6_clunk, &fast_opts);
    assert!(!r_p6_full.passed);
    assert!(r_p6_full.has_finding_code("TOO_MANY_CLEAR_BUTTONS"));
    assert!(r_p6_full.has_finding_code("TOO_MANY_ACTIVE_BUTTONS"));
    assert!(r_p6_full.has_finding_code("UNVERIFIED_EXEMPT_SKILL_ROLE"));
    assert!(r_p6_full.has_finding_code("UNKNOWN_SKILL_ROLE"));
    assert!(r_p6_full.has_finding_code("SHORT_MAINTENANCE_LOOP"));

    let p6_direct =
        run_pass6_playability(&pass6_clunk, balanced, keys, &BTreeMap::new(), &db).unwrap();
    assert!(!p6_direct.passed);
}

#[test]
fn real_gameplay_items_fixture_bin_sweep() {
    let paths = workspace_paths();
    let items_dir = fixture_path("real_gameplay/items");
    let mut item_files: Vec<PathBuf> = fs::read_dir(&items_dir)
        .expect("read tests/fixtures/real_gameplay/items")
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("txt"))
        .collect();
    item_files.sort();
    assert!(
        item_files.len() >= 8,
        "expected >=8 real gameplay item fixtures in {}, found {}",
        items_dir.display(),
        item_files.len()
    );

    let spec_path = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let base_spec = BuildSpec::from_file(&spec_path).expect("load shadow spec");
    let ctx = MilestoneContext::for_milestone(&base_spec.meta.milestone).expect("milestone ctx");
    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let mut saw_unparsed_fixture = false;
    let mut tier_c_checked = 0usize;

    for path in &item_files {
        let filename = path
            .file_name()
            .and_then(|s| s.to_str())
            .expect("utf8 filename");
        let (raw_item, source) = read_item_from_file(path)
            .unwrap_or_else(|e| panic!("failed to read fixture {filename}: {e}"));
        assert!(
            is_poe2_item_clipboard(&raw_item),
            "fixture {filename} must be recognized as PoE 2 clipboard item text"
        );

        let report = evaluate_item_with_supervisor(
            &paths,
            &mut sup,
            &spec_path.display().to_string(),
            &raw_item,
            source,
            &ItemEvalOptions::default(),
        )
        .unwrap_or_else(|e| panic!("item-eval failed for real gameplay fixture {filename}: {e}"));

        assert!(
            !report.item_name.trim().is_empty(),
            "{filename}: empty item_name"
        );
        assert!(
            !report.resolved_slot.trim().is_empty(),
            "{filename}: empty resolved_slot"
        );
        assert!(
            !report.weapon_sets.is_empty(),
            "{filename}: expected evaluated weapon_sets"
        );
        let verdict = classify_item_eval_verdict(&report);

        let expect_unparsed = filename.contains("unparsed") || filename.contains("partial");
        let is_charm_fixture = filename.contains("charm");
        if expect_unparsed {
            saw_unparsed_fixture = true;
            assert!(
                report.has_unparsed_lines,
                "{filename}: expected has_unparsed_lines=true, got unparsed={:?} partial={:?}",
                report.unparsed_lines, report.partial_lines
            );
            assert_eq!(
                verdict,
                LootEvalVerdict::Warning,
                "{filename}: unparsed/partial fixture must classify as Warning"
            );
        } else if is_charm_fixture {
            assert!(
                !report
                    .unparsed_lines
                    .iter()
                    .any(|l| l.contains("Charges gained")),
                "{filename}: explicit charm affix must be parsed by PoB2, got unparsed={:?}",
                report.unparsed_lines
            );
        } else {
            assert!(
                !report.has_unparsed_lines,
                "{filename}: clean real gameplay fixture had unexpected unparsed={:?} partial={:?}",
                report.unparsed_lines, report.partial_lines
            );
        }

        if filename.contains("sceptre") {
            assert_eq!(report.resolved_slot, "Weapon 2");
            assert!(report.weapon_sets.iter().all(|w| w.warnings.is_empty()));
            assert_close(
                "sceptre_spirit_plus_100",
                report.weapon_sets[0].spirit.spirit.delta,
                100.0,
            );
        }
        if filename.contains("ring") {
            assert_eq!(report.resolved_slot, "Ring 1");
            assert!(
                report
                    .alternate_slot_comparisons
                    .iter()
                    .any(|alt| alt.slot == "Ring 2"),
                "{filename}: ring must include Ring 2 alternate comparison"
            );
        }
        if filename.contains("jewel") {
            assert_eq!(report.resolved_slot, "Jewel 32671");
        }
        if filename.contains("charm") {
            assert!(report.resolved_slot.starts_with("Charm "));
            assert!(
                report.weapon_sets.iter().all(|w| w.evaluated_active),
                "{filename}: inactive charm slot must be evaluated active"
            );
        }
        if filename.contains("amulet") {
            assert_eq!(report.resolved_slot, "Amulet");
            assert!(
                report.weapon_sets[0].dps.full_dps.delta > 0.0,
                "{filename}: Stormcharged anoint + cast speed amulet must increase FullDPS"
            );
        }

        let tier_c_eligible = matches!(
            report.resolved_slot.as_str(),
            "Helmet" | "Body Armour" | "Amulet" | "Ring 1" | "Jewel 32671" | "Weapon 2"
        );
        if tier_c_eligible && !expect_unparsed {
            for ws_delta in &report.weapon_sets {
                let mut tier_c_spec = base_spec.clone();
                if ws_delta.slot == "Jewel 32671" {
                    let key = tier_c_spec
                        .tree
                        .jewels
                        .get(&32671)
                        .expect("socket 32671")
                        .clone();
                    tier_c_spec
                        .items
                        .iter_mut()
                        .find(|it| it.key == key)
                        .expect("jewel item")
                        .raw = raw_item.clone();
                } else {
                    tier_c_spec
                        .items
                        .iter_mut()
                        .find(|it| it.slot.as_deref() == Some(ws_delta.slot.as_str()))
                        .unwrap_or_else(|| panic!("missing slot {}", ws_delta.slot))
                        .raw = raw_item.clone();
                }

                let tc_xml = buildspec_to_xml(&tier_c_spec, &ctx).expect("render Tier C item XML");
                sup.load_xml(&tc_xml)
                    .unwrap_or_else(|e| panic!("{filename}: Tier C load failed: {e}"));
                let tc_eval = sup
                    .eval(Some(ws_delta.weapon_set), Some(ws_delta.main_socket_group))
                    .expect("Tier C eval");
                for (key, tier_a_val) in [
                    ("FullDPS", ws_delta.dps.full_dps.candidate),
                    ("CombinedDPS", ws_delta.dps.combined_dps.candidate),
                    ("Life", ws_delta.max_hits.life.candidate),
                    ("EnergyShield", ws_delta.max_hits.energy_shield.candidate),
                    (
                        "PhysicalMaximumHitTaken",
                        ws_delta.max_hits.physical.candidate,
                    ),
                    ("FireResist", ws_delta.resists.fire.candidate),
                    ("Spirit", ws_delta.spirit.spirit.candidate),
                ] {
                    let tier_c_val = tc_eval
                        .get_f64(key)
                        .unwrap_or_else(|| panic!("{filename}: Tier C missing {key}"));
                    assert_close(
                        &format!("{filename}::WS{}::{key}", ws_delta.weapon_set),
                        tier_a_val,
                        tier_c_val,
                    );
                }
            }
            tier_c_checked += 1;
        }
    }

    assert!(
        saw_unparsed_fixture,
        "item fixture bin must contain at least one partial/unparsed mod fixture"
    );
    assert!(
        tier_c_checked >= 6,
        "expected >=6 item fixtures cross-verified against Tier C, got {tier_c_checked}"
    );
}

struct ParsedDeathRecapFixture {
    profile: Option<String>,
    milestone: Option<String>,
    damage_type: DeathDamageType,
    kind: DeathDamageKind,
    source: String,
    area_mods: Vec<String>,
    notes: Option<String>,
    expected_primary_floors: Vec<String>,
}

fn parse_death_recap_fixture(raw: &str, filename: &str) -> ParsedDeathRecapFixture {
    let mut profile = None;
    let mut milestone = None;
    let mut damage_type = None;
    let mut kind = None;
    let mut source = None;
    let mut area_mods = Vec::new();
    let mut notes = None;
    let mut expected_primary_floors = Vec::new();

    for line in raw.lines().map(str::trim) {
        if let Some(val) = line.strip_prefix("Profile:") {
            profile = Some(val.trim().to_string());
        } else if let Some(val) = line.strip_prefix("Milestone:") {
            milestone = Some(val.trim().to_string());
        } else if let Some(val) = line.strip_prefix("Damage Type:") {
            damage_type = Some(
                DeathDamageType::from_str(val.trim())
                    .unwrap_or_else(|e| panic!("{filename}: invalid Damage Type: {e}")),
            );
        } else if let Some(val) = line.strip_prefix("Kind:") {
            kind = Some(
                DeathDamageKind::from_str(val.trim())
                    .unwrap_or_else(|e| panic!("{filename}: invalid Kind: {e}")),
            );
        } else if let Some(val) = line.strip_prefix("Source:") {
            source = Some(val.trim().to_string());
        } else if let Some(val) = line.strip_prefix("Area Mods:") {
            area_mods = parse_area_mods(&[val.trim().to_string()]);
        } else if let Some(val) = line.strip_prefix("Notes:") {
            notes = Some(val.trim().to_string());
        } else if let Some(val) = line.strip_prefix("Expected Primary Floors:") {
            expected_primary_floors = val
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
    }

    ParsedDeathRecapFixture {
        profile,
        milestone,
        damage_type: damage_type
            .unwrap_or_else(|| panic!("{filename}: missing Damage Type header")),
        kind: kind.unwrap_or_else(|| panic!("{filename}: missing Kind header")),
        source: source.unwrap_or_else(|| panic!("{filename}: missing Source header")),
        area_mods,
        notes,
        expected_primary_floors,
    }
}

#[test]
fn real_gameplay_deaths_fixture_bin_sweep() {
    let paths = workspace_paths();
    let graph = shared_graph();
    let deaths_dir = fixture_path("real_gameplay/deaths");
    let mut death_files: Vec<PathBuf> = fs::read_dir(&deaths_dir)
        .expect("read tests/fixtures/real_gameplay/deaths")
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("txt"))
        .collect();
    death_files.sort();
    assert!(
        death_files.len() >= 5,
        "expected >=5 real gameplay death fixtures in {}, found {}",
        deaths_dir.display(),
        death_files.len()
    );

    let spec_path = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let dir = tempdir().expect("tempdir for deaths sweep");
    let log_file = dir.path().join("deaths.jsonl");

    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut expected_damage_types: BTreeMap<String, usize> = BTreeMap::new();
    let mut expected_kinds: BTreeMap<String, usize> = BTreeMap::new();

    for (idx, path) in death_files.iter().enumerate() {
        let filename = path
            .file_name()
            .and_then(|s| s.to_str())
            .expect("utf8 filename");
        let raw = fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("failed to read death fixture {filename}: {e}"));
        let parsed = parse_death_recap_fixture(&raw, filename);
        assert!(
            !parsed.expected_primary_floors.is_empty(),
            "{filename}: must declare at least one expected primary floor"
        );

        let opts = DeathLogOptions {
            build_input: spec_path.display().to_string(),
            damage_type: parsed.damage_type,
            kind: parsed.kind,
            source: parsed.source.clone(),
            area_mods: parsed.area_mods.clone(),
            notes: parsed.notes.clone(),
            profile: parsed.profile.clone(),
            milestone: parsed.milestone.clone(),
            slug: None,
            audit_file: None,
            log_file: Some(log_file.clone()),
            no_eval: false,
        };
        let report = record_death_with_supervisor(&paths, Some(&mut sup), &opts)
            .unwrap_or_else(|e| panic!("record_death failed for {filename}: {e}"));

        assert_eq!(report.entry.schema_version, DEATH_LOG_SCHEMA_VERSION);
        assert_eq!(report.entry.audit_source, "live_pass4");
        assert_eq!(report.entry.damage_type, parsed.damage_type);
        assert_eq!(report.entry.kind, parsed.kind);
        assert!(!report.entry.recommendation.trim().is_empty());
        assert_eq!(report.history.total_deaths, idx + 1);

        for expected_floor in &parsed.expected_primary_floors {
            let found =
                report.entry.implicated_floors.iter().find(|f| {
                    f.floor_key == *expected_floor && f.relevance == FloorRelevance::Primary
                });
            assert!(
                found.is_some(),
                "{filename}: expected primary floor '{expected_floor}' in {:?}",
                report.entry.implicated_floors
            );
        }
        if !parsed.area_mods.is_empty() {
            assert!(
                !report.entry.area_mod_factors.is_empty(),
                "{filename}: expected area_mod_factors for {:?}",
                parsed.area_mods
            );
        }

        *expected_damage_types
            .entry(parsed.damage_type.as_str().to_string())
            .or_insert(0) += 1;
        *expected_kinds
            .entry(parsed.kind.as_str().to_string())
            .or_insert(0) += 1;
    }

    let persisted = read_death_entries(&log_file).expect("read persisted deaths.jsonl");
    assert_eq!(persisted.len(), death_files.len());
    let summary = summarize_death_history(&persisted);
    assert_eq!(summary.total_deaths, death_files.len());
    assert_eq!(summary.by_damage_type, expected_damage_types);
    assert_eq!(summary.by_kind, expected_kinds);

    let ci_spec = build_witch_ci_spec(graph, false);
    let ci_spec_path = dir.path().join("ci_witch.toml");
    fs::write(
        &ci_spec_path,
        ci_spec.to_toml_string().expect("serialize CI spec"),
    )
    .expect("write CI spec");
    let ci_log = dir.path().join("ci_deaths.jsonl");
    let ci_report = record_death_with_supervisor(
        &paths,
        Some(&mut sup),
        &DeathLogOptions {
            build_input: ci_spec_path.display().to_string(),
            damage_type: DeathDamageType::Chaos,
            kind: DeathDamageKind::Dot,
            source: "Ritual Chaos Cloud".to_string(),
            area_mods: vec!["Monsters Poison on Hit".to_string()],
            notes: Some("CI chaos immunity verification".to_string()),
            profile: Some("balanced".to_string()),
            milestone: Some("endgame".to_string()),
            slug: Some("ci-death-check".to_string()),
            audit_file: None,
            log_file: Some(ci_log),
            no_eval: false,
        },
    )
    .expect("record Chaos DoT on CI spec");
    let ci_chaos_res = ci_report
        .entry
        .implicated_floors
        .iter()
        .find(|f| f.floor_key == "chaos_resist")
        .expect("chaos_resist floor");
    assert_eq!(ci_chaos_res.floor_passed, Some(true));
    assert!(
        ci_chaos_res
            .current_summary
            .as_deref()
            .is_some_and(|s| s.contains("Chaos Inoculation")),
        "CI chaos_resist summary must report Chaos Inoculation: {:?}",
        ci_chaos_res.current_summary
    );

    let pen_log = dir.path().join("penetration_death.jsonl");
    let pen_mod = "Monsters penetrate 25% Elemental Resistances";
    let pen_report = record_death_with_supervisor(
        &paths,
        Some(&mut sup),
        &DeathLogOptions {
            build_input: spec_path.display().to_string(),
            damage_type: DeathDamageType::Lightning,
            kind: DeathDamageKind::Hit,
            source: "Rare Storm Herald - Arc Burst".to_string(),
            area_mods: vec![pen_mod.to_string()],
            notes: Some("Penetration verb phrasing verification".to_string()),
            profile: Some("balanced".to_string()),
            milestone: Some("endgame".to_string()),
            slug: Some("penetration-death-check".to_string()),
            audit_file: None,
            log_file: Some(pen_log),
            no_eval: false,
        },
    )
    .expect("record elemental hit death with Monsters penetrate area mod");
    assert!(
        pen_report
            .entry
            .area_mod_factors
            .iter()
            .any(|f| f.contains("resist/curse pressure") && f.contains(pen_mod)),
        "expected resist/curse pressure factor for '{pen_mod}', got {:?}",
        pen_report.entry.area_mod_factors
    );
    let pen_overcap = pen_report
        .entry
        .implicated_floors
        .iter()
        .find(|f| f.floor_key == "elem_overcap")
        .expect("elem_overcap floor must be implicated on elemental hit death");
    assert_eq!(
        pen_overcap.relevance,
        FloorRelevance::Primary,
        "Monsters penetrate area mod must elevate elem_overcap to Primary: {pen_overcap:?}"
    );
}
