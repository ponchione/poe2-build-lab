#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use poe2lab::buildspec::{
    AilmentAnswer, AttributeOverrides, BuildSpec, CharacterSpec, ClaimSource, ConfigValue, GemSpec,
    ItemSpec, MetaSpec, ObjectiveSpec, SkillGroup, StarterGearSpec, TreeSpec, UptimeClaim,
};
use poe2lab::config::WorkspacePaths;
use poe2lab::db::{IndexDb, default_db_path};
use poe2lab::eval::InputFormat;
use poe2lab::guardrails::{
    AuditOptions, AuditReport, AuditResources, GuardrailsFile, MilestonesFile, OutputKeyRegistry,
    StarterGearProfileFile, audit_spec_with_supervisor,
};
use poe2lab::ingest::{IngestOptions, run_ingest};
use poe2lab::pob::{EvalOutput, OutputScalar, PobSupervisor};
use poe2lab::tree::{PassiveGraph, PassiveNode};
use serde::de::DeserializeOwned;
use serde_json::Value as JsonValue;
use tempfile::{TempDir, tempdir};

pub const MINIMAL_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0,
    0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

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

pub fn lock_supervisor() -> MutexGuard<'static, PobSupervisor> {
    shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub fn ensure_default_index_db() -> PathBuf {
    let paths = workspace_paths();
    let db_path = default_db_path(&paths);
    if !db_path.is_file() {
        run_ingest(&paths, &IngestOptions::default())
            .expect("ingest default data/poe2.db for tests");
    }
    db_path
}

pub fn run_cli_json_with_env(
    root: &Path,
    args: &[&str],
    envs: &[(&str, Option<&str>)],
    allow_nonzero: bool,
) -> JsonValue {
    let mut cmd = poe2lab_cmd();
    cmd.arg("--root").arg(root).arg("--json").args(args);
    cmd.env_remove("POE2LAB_CHAR");
    for &(k, v) in envs {
        match v {
            Some(val) => {
                cmd.env(k, val);
            }
            None => {
                cmd.env_remove(k);
            }
        }
    }
    let out = cmd
        .output()
        .unwrap_or_else(|e| panic!("failed to run poe2lab {args:?}: {e}"));
    if !allow_nonzero && !out.status.success() {
        panic!(
            "poe2lab {args:?} failed ({}):\nstdout:\n{}\nstderr:\n{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!(
            "invalid JSON from {args:?} ({e}):\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

pub fn run_cli_json(root: &Path, args: &[&str]) -> JsonValue {
    run_cli_json_with_env(root, args, &[], false)
}

pub fn run_cli_json_typed<T: DeserializeOwned>(root: &Path, args: &[&str]) -> T {
    serde_json::from_value(run_cli_json(root, args))
        .unwrap_or_else(|e| panic!("deserialize JSON for {args:?}: {e}"))
}

pub fn run_cli_json_failing(root: &Path, args: &[&str]) -> JsonValue {
    let out = poe2lab_cmd()
        .arg("--root")
        .arg(root)
        .arg("--json")
        .args(args)
        .env_remove("POE2LAB_CHAR")
        .output()
        .unwrap_or_else(|e| panic!("failed to run poe2lab {args:?}: {e}"));
    assert!(
        !out.status.success(),
        "expected poe2lab {args:?} to fail; stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("invalid JSON from failing {args:?}: {e}"))
}

pub fn shared_audit_resources<'a>(
    paths: &'a WorkspacePaths,
    db: &'a IndexDb,
) -> AuditResources<'a> {
    AuditResources {
        paths,
        graph: shared_graph(),
        db,
        keys: shared_keys(),
        milestones: shared_milestones(),
        guardrails: shared_guardrails(),
        starter_profiles: shared_starter_profiles(),
    }
}

pub fn audit_spec(spec: &BuildSpec, opts: &AuditOptions) -> AuditReport {
    let paths = workspace_paths();
    let db = open_db();
    let mut sup = lock_supervisor();
    audit_spec_with_supervisor(
        &mut sup,
        shared_audit_resources(&paths, &db),
        "<test-spec>".to_string(),
        InputFormat::BuildSpecToml,
        spec,
        opts,
    )
    .expect("audit_spec_with_supervisor")
}

pub fn empty_spec(class: &str, ascendancy: &str, level: u8, milestone: &str) -> BuildSpec {
    BuildSpec {
        meta: MetaSpec {
            slug: format!(
                "test-{}-{}",
                class.to_ascii_lowercase(),
                ascendancy.to_ascii_lowercase()
            ),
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

pub fn bfs_node_path(
    graph: &PassiveGraph,
    start: u32,
    target: u32,
    include_start: bool,
    allow_node: impl Fn(u32, &PassiveNode) -> bool,
) -> Option<Vec<u32>> {
    let mut seen: BTreeSet<u32> = [start].into_iter().collect();
    let mut prev: BTreeMap<u32, u32> = BTreeMap::new();
    let mut queue: VecDeque<u32> = [start].into_iter().collect();
    while let Some(cur) = queue.pop_front() {
        if cur == target {
            let mut path = Vec::new();
            let mut node = target;
            while node != start {
                path.push(node);
                node = prev[&node];
            }
            if include_start {
                path.push(start);
            }
            path.reverse();
            return Some(path);
        }
        for &nxt in graph.neighbors(cur) {
            if seen.contains(&nxt) {
                continue;
            }
            let Some(meta) = graph.node(nxt) else {
                continue;
            };
            if !allow_node(nxt, meta) {
                continue;
            }
            seen.insert(nxt);
            prev.insert(nxt, cur);
            queue.push_back(nxt);
        }
    }
    None
}

pub fn sync_tree_attributes(graph: &PassiveGraph, spec: &mut BuildSpec) {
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

pub fn run_luajit_probe(paths: &WorkspacePaths, lua_code: &str, envs: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(paths.luajit_bin());
    cmd.current_dir(paths.pob2_src_dir())
        .env_remove("REGENERATE_MOD_CACHE")
        .env_remove("CI")
        .env_remove("LUA_INIT")
        .env_remove("LUA_INIT_5_1")
        .env(
            "LUA_PATH",
            "../runtime/lua/?.lua;../runtime/lua/?/init.lua;;",
        )
        .env(
            "LUA_CPATH",
            format!("{}/?.so;;", paths.luautf8_lib_dir().display()),
        )
        .arg("-e")
        .arg(lua_code);
    for &(k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().expect("run luajit probe")
}

pub struct PobXmlBuilder {
    pub level: u8,
    pub class_name: String,
    pub ascend_name: String,
    pub class_internal_id: u32,
    pub ascend_internal_id: String,
    pub main_socket_group: usize,
    pub char_level_auto: bool,
    pub nodes: String,
    pub spec_extra: String,
    pub sockets: String,
    pub str_nodes: String,
    pub dex_nodes: String,
    pub int_nodes: String,
    pub overrides_extra: String,
    pub skills: String,
    pub items: String,
    pub item_slots: String,
    pub weapon_set: u8,
    pub config: String,
}

impl PobXmlBuilder {
    pub fn shadow(nodes: &str) -> Self {
        Self {
            level: 90,
            class_name: "Shadow".to_string(),
            ascend_name: "None".to_string(),
            class_internal_id: 4,
            ascend_internal_id: String::new(),
            main_socket_group: 1,
            char_level_auto: false,
            nodes: nodes.to_string(),
            spec_extra: String::new(),
            sockets: String::new(),
            str_nodes: String::new(),
            dex_nodes: String::new(),
            int_nodes: String::new(),
            overrides_extra: String::new(),
            skills: String::new(),
            items: String::new(),
            item_slots: String::new(),
            weapon_set: 1,
            config: String::new(),
        }
    }

    pub fn witch(nodes: &str) -> Self {
        let mut b = Self::shadow(nodes);
        b.class_name = "Witch".to_string();
        b.class_internal_id = 1;
        b
    }

    pub fn ascend(mut self, name: &str, internal_id: &str) -> Self {
        self.ascend_name = name.to_string();
        self.ascend_internal_id = internal_id.to_string();
        self
    }

    pub fn spec_extra(mut self, s: &str) -> Self {
        self.spec_extra = s.to_string();
        self
    }

    pub fn overrides_extra(mut self, s: &str) -> Self {
        self.overrides_extra = s.to_string();
        self
    }

    pub fn level(mut self, l: u8) -> Self {
        self.level = l;
        self
    }

    pub fn weapon_set(mut self, ws: u8) -> Self {
        self.weapon_set = ws;
        self
    }

    pub fn attrs(mut self, str_n: &str, dex_n: &str, int_n: &str) -> Self {
        self.str_nodes = str_n.to_string();
        self.dex_nodes = dex_n.to_string();
        self.int_nodes = int_n.to_string();
        self
    }

    pub fn sockets(mut self, s: &str) -> Self {
        self.sockets = s.to_string();
        self
    }

    pub fn skill(mut self, extra_attrs: &str, gems: &str) -> Self {
        self.skills.push_str(&format!(
            "<Skill enabled=\"true\" {extra_attrs} includeInFullDPS=\"true\">{gems}</Skill>"
        ));
        self
    }

    pub fn item(mut self, id: u32, extra_attrs: &str, raw: &str) -> Self {
        self.items
            .push_str(&format!("<Item id=\"{id}\"{extra_attrs}>\n{raw}\n</Item>"));
        self
    }

    pub fn slot(mut self, name: &str, item_id: u32, extra: &str) -> Self {
        self.item_slots.push_str(&format!(
            "<Slot name=\"{name}\" itemId=\"{item_id}\"{extra}/>"
        ));
        self
    }

    pub fn config(mut self, cfg: &str) -> Self {
        self.config = cfg.to_string();
        self
    }

    pub fn build(&self) -> String {
        let sockets_xml = if self.sockets.is_empty() {
            "<Sockets/>".to_string()
        } else {
            format!("<Sockets>{}</Sockets>", self.sockets)
        };
        let attr = format!(
            "<AttributeOverride strNodes=\"{}\" dexNodes=\"{}\" intNodes=\"{}\"/>",
            self.str_nodes, self.dex_nodes, self.int_nodes
        );
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<PathOfBuilding2>\n\
  <Build level=\"{}\" targetVersion=\"0_1\" className=\"{}\" ascendClassName=\"{}\" mainSocketGroup=\"{}\" characterLevelAutoMode=\"{}\"/>\n\
  <Tree activeSpec=\"1\">\n\
    <Spec treeVersion=\"1_0\" classInternalId=\"{}\" ascendancyInternalId=\"{}\" nodes=\"{}\">\n\
      {}\n\
      {sockets_xml}\n\
      <Overrides>{attr}{}</Overrides>\n\
    </Spec>\n\
  </Tree>\n\
  <Skills activeSkillSet=\"1\"><SkillSet id=\"1\" title=\"Default\">{}</SkillSet></Skills>\n\
  <Items activeItemSet=\"1\" weaponSet=\"{}\">{}<ItemSet id=\"1\" title=\"Default\" weaponSet=\"{}\">{}</ItemSet></Items>\n\
  <Config activeConfigSet=\"1\"><ConfigSet id=\"1\" title=\"Default\">{}</ConfigSet></Config>\n\
</PathOfBuilding2>\n",
            self.level,
            self.class_name,
            self.ascend_name,
            self.main_socket_group,
            self.char_level_auto,
            self.class_internal_id,
            self.ascend_internal_id,
            self.nodes,
            self.spec_extra,
            self.overrides_extra,
            self.skills,
            self.weapon_set,
            self.items,
            self.weapon_set,
            self.item_slots,
            self.config,
        )
    }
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
        ..Default::default()
    }
}

pub fn make_gem(id: &str, level: u32) -> GemSpec {
    GemSpec {
        id: id.to_string(),
        level,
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
        sets,
        full_dps,
        label: Some(label.to_string()),
        gems,
        ..Default::default()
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
                ..Default::default()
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

pub fn uptime_claim(var: &str, kind: &str, id: &str, uptime: f64) -> UptimeClaim {
    UptimeClaim {
        var: var.to_string(),
        value: ConfigValue::Bool(true),
        uptime,
        source: ClaimSource {
            kind: kind.to_string(),
            id: id.to_string(),
        },
    }
}

pub fn set_output(eval: &mut EvalOutput, key: &str, value: f64) {
    eval.outputs
        .insert(key.to_string(), OutputScalar::Number(value));
}
