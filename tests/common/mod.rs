#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use poe2lab::buildspec::{
    AilmentAnswer, AttributeOverrides, BuildSpec, CharacterSpec, GemSpec, ItemSpec, MetaSpec,
    ObjectiveSpec, SkillGroup, StarterGearSpec, TreeSpec,
};
use poe2lab::config::WorkspacePaths;
use poe2lab::db::{IndexDb, default_db_path};
use poe2lab::guardrails::{
    GuardrailsFile, MilestonesFile, OutputKeyRegistry, StarterGearProfileFile,
};
use poe2lab::pob::PobSupervisor;
use poe2lab::tree::PassiveGraph;
use tempfile::{TempDir, tempdir};

static SHARED_GRAPH: OnceLock<PassiveGraph> = OnceLock::new();
static SHARED_KEYS: OnceLock<OutputKeyRegistry> = OnceLock::new();
static SHARED_MILESTONES: OnceLock<MilestonesFile> = OnceLock::new();
static SHARED_GUARDRAILS: OnceLock<GuardrailsFile> = OnceLock::new();
static SHARED_STARTER: OnceLock<StarterGearProfileFile> = OnceLock::new();
static SHARED_SUPERVISOR: OnceLock<Mutex<PobSupervisor>> = OnceLock::new();

pub fn workspace_paths() -> WorkspacePaths {
    WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("discover workspace root")
}

pub fn poe2lab_bin() -> &'static str {
    env!("CARGO_BIN_EXE_poe2lab")
}

pub fn poe2lab_cmd() -> std::process::Command {
    let mut cmd = std::process::Command::new(poe2lab_bin());
    cmd.env("POE2LAB_LOG_FILE", "off");
    cmd
}

pub fn fixture_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(rel)
}

pub fn load_fixture_spec(rel: &str) -> BuildSpec {
    let path = fixture_path(rel);
    BuildSpec::from_file(&path)
        .unwrap_or_else(|e| panic!("failed to load fixture {}: {e:#}", path.display()))
}

pub fn shared_graph() -> &'static PassiveGraph {
    SHARED_GRAPH.get_or_init(|| {
        PassiveGraph::load_from_workspace(&workspace_paths()).expect("load PassiveGraph")
    })
}

pub fn shared_keys() -> &'static OutputKeyRegistry {
    SHARED_KEYS.get_or_init(|| {
        OutputKeyRegistry::load_from_workspace(&workspace_paths()).expect("load output_keys.json")
    })
}

pub fn shared_milestones() -> &'static MilestonesFile {
    SHARED_MILESTONES.get_or_init(|| {
        MilestonesFile::load_from_workspace(&workspace_paths()).expect("load milestones.toml")
    })
}

pub fn shared_guardrails() -> &'static GuardrailsFile {
    SHARED_GUARDRAILS.get_or_init(|| {
        GuardrailsFile::load_from_workspace(&workspace_paths()).expect("load guardrails.toml")
    })
}

pub fn shared_starter_profiles() -> &'static StarterGearProfileFile {
    SHARED_STARTER.get_or_init(|| {
        StarterGearProfileFile::load_from_workspace(&workspace_paths())
            .expect("load starter_gear.toml")
    })
}

pub fn shared_supervisor() -> &'static Mutex<PobSupervisor> {
    SHARED_SUPERVISOR.get_or_init(|| {
        let sup = PobSupervisor::new(
            workspace_paths(),
            Duration::from_secs(30),
            Duration::from_secs(30),
        )
        .expect("boot persistent PobSupervisor for tests");
        Mutex::new(sup)
    })
}

pub fn open_db() -> IndexDb {
    IndexDb::open_readonly(&default_db_path(&workspace_paths()))
        .expect("open data/poe2.db (run `poe2lab ingest` first)")
}

pub fn create_temp_workspace() -> (TempDir, WorkspacePaths) {
    let real = workspace_paths();
    let dir = tempdir().expect("create tempdir");
    let root = dir.path();

    fs::copy(real.root.join("vendor.lock"), root.join("vendor.lock")).expect("copy vendor.lock");
    for name in [
        "vendor", ".runtime", "lua", "overlays", "profiles", "data", "web", "tests",
    ] {
        let src = real.root.join(name);
        if src.exists() {
            std::os::unix::fs::symlink(&src, root.join(name))
                .unwrap_or_else(|e| panic!("symlink {name}: {e}"));
        }
    }
    fs::create_dir_all(root.join("builds")).expect("create empty builds dir");
    let ws = WorkspacePaths::discover(Some(root)).expect("discover temp workspace");
    (dir, ws)
}

pub fn assert_close(label: &str, actual: f64, expected: f64) {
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

pub fn make_item(key: &str, slot: Option<&str>, raw: &str) -> ItemSpec {
    ItemSpec {
        key: key.to_string(),
        slot: slot.map(ToString::to_string),
        raw: raw.to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
        mod_ranges: Default::default(),
    }
}

pub fn make_gem(id: &str, level: u32) -> GemSpec {
    GemSpec {
        id: id.to_string(),
        level,
        quality: 0,
        enabled: true,
        ..Default::default()
    }
}

pub fn make_group(
    role: &str,
    sets: Vec<u8>,
    full_dps: bool,
    label: &str,
    gems: Vec<GemSpec>,
) -> SkillGroup {
    SkillGroup {
        role: role.to_string(),
        enabled: true,
        sets,
        full_dps,
        label: Some(label.to_string()),
        slot: None,
        source: None,
        group_count: None,
        main_active_skill: 1,
        gems,
    }
}

pub fn clean_act6_warrior_baseline() -> BuildSpec {
    let nodes = vec![
        3936, 38646, 13397, 46325, 1913, 23570, 1207, 33556, 39581, 4665, 36709, 41031, 38323,
        55473, 6839, 61534, 63393, 54232, 5710, 6015, 22928, 43164, 7721, 16168, 44659, 6529,
        53443, 58528, 35426, 51248, 27373, 18629, 18742, 27726, 25374, 55478, 36629, 32416, 9654,
        14354, 17386, 34570, 46213, 48343, 49123, 49308, 55625,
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
            author: Some("poe2lab-test".to_string()),
            description: Some(
                "Clean legal Act 6 Warrior baseline passing all 6 guardrail passes".to_string(),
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
            nodes,
            attributes: AttributeOverrides {
                str: str_attrs,
                dex: Vec::new(),
                int: Vec::new(),
                other: Default::default(),
            },
            required: vec![7721, 32416],
            ..Default::default()
        },
        skills: vec![
            make_group(
                "clear_primary",
                vec![1],
                true,
                "Mace Strike",
                vec![
                    make_gem("Metadata/Items/Gem/SkillGemPlayerDefault1HMace", 14),
                    make_gem("Metadata/Items/Gems/SupportGemHeavySwing", 1),
                ],
            ),
            make_group(
                "movement",
                vec![1],
                false,
                "Leap Slam",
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

pub fn expand_backbone_bfs_to_points(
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
