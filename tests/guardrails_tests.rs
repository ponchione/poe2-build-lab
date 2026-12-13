use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use poe2lab::buildspec::{
    AilmentAnswer, AttributeOverrides, BuildSpec, CharacterSpec, ClaimSource,
    ConfigValue as SpecConfigValue, GemSpec, ItemSpec, MetaSpec, ObjectiveSpec, SkillGroup,
    StarterGearSpec, TreeSpec, UptimeClaim, buildspec_to_xml,
};
use poe2lab::config::WorkspacePaths;
use poe2lab::db::{IndexDb, default_db_path};
use poe2lab::eval::InputFormat;
use poe2lab::guardrails::{
    AuditOptions, GuardrailsFile, MilestonesFile, OutputKeyError, OutputKeyRegistry,
    StarterGearProfileFile, audit_spec_with_supervisor, generate_starter_build, roll_mod_line,
    run_pass4_survivability, run_pass5_resources,
};
use poe2lab::pob::{DeltaNodeAdd, DeltaOverride, EvalOutput, PobSupervisor};
use poe2lab::tree::PassiveGraph;
use serde_json::Value as JsonValue;
use tempfile::tempdir;

static SHARED_GRAPH: OnceLock<PassiveGraph> = OnceLock::new();
static SHARED_KEYS: OnceLock<OutputKeyRegistry> = OnceLock::new();
static SHARED_SUPERVISOR: OnceLock<Mutex<PobSupervisor>> = OnceLock::new();

fn workspace_paths() -> WorkspacePaths {
    WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("discover workspace root")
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
        .expect("boot persistent PobSupervisor for guardrails tests");
        Mutex::new(sup)
    })
}

fn open_db() -> IndexDb {
    IndexDb::open_readonly(&default_db_path(&workspace_paths()))
        .expect("open data/poe2.db (run `poe2lab ingest` first)")
}

fn poe2lab_bin() -> &'static str {
    env!("CARGO_BIN_EXE_poe2lab")
}

/// Constructs a 100% legal, honest, fully-parsed Level 62 Act 6 Warrior baseline BuildSpec that
/// passes tree legality AND all 6 guardrail passes under `balanced` (including deterministic
/// Pass 3 starter-gear re-evaluation!).
fn clean_act6_warrior_baseline() -> BuildSpec {
    // 32 connected 100%-parsed Warrior Set 0 nodes from Warrior start 47175 (verified against data/poe2.db),
    // including Brutal (5710), Relentless (7721: +15% Armour, 0.5% Life Regen/s, +10 Str),
    // Sturdy Metal (32416: +80% Armour from Body Armour), and 12 generic attribute nodes all assigned Strength.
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
            },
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
                raw:
                    "Rarity: NORMAL\nStaunching Charm\nImplicits: 1\nUsed when you start Bleeding\n"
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

fn run_audit_in_test(spec: &BuildSpec, opts: &AuditOptions) -> poe2lab::guardrails::AuditReport {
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
        "<test-spec>".to_string(),
        InputFormat::BuildSpecToml,
        spec,
        opts,
    )
    .expect("audit_spec_with_supervisor")
}

// ============================================================================
// 1. Profile TOMLs & data/poe2.db Ground-Truth Parity
// ============================================================================

#[test]
fn profiles_match_poe2_db_and_spec_thresholds() {
    let paths = workspace_paths();
    let db = open_db();

    // 1. milestones.toml matches data/poe2.db quest_reward + resistancePenalty.
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones.toml");
    milestones
        .verify_against_db(&db)
        .expect("milestones.toml must match data/poe2.db quest points, penalties, and checkboxes");

    for name in ["act1", "act3", "act6", "early-maps", "endgame"] {
        assert!(
            milestones.milestones.contains_key(name),
            "missing milestone {name}"
        );
    }
    assert_eq!(milestones.get("act1").unwrap().quest_weapon_set_points, 4);
    assert_eq!(milestones.get("act3").unwrap().quest_weapon_set_points, 12);
    assert_eq!(milestones.get("act6").unwrap().quest_weapon_set_points, 24);
    assert_eq!(milestones.get("act1").unwrap().resistance_penalty, 0);
    assert_eq!(milestones.get("act3").unwrap().resistance_penalty, -20);
    assert_eq!(milestones.get("act6").unwrap().resistance_penalty, -50);
    assert_eq!(
        milestones.get("early-maps").unwrap().resistance_penalty,
        -60
    );
    assert_eq!(milestones.get("endgame").unwrap().resistance_penalty, -60);

    // 2. guardrails.toml defines balanced, relaxed, active matching §6.6 numbers.
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails.toml");
    let balanced = guardrails.get("balanced").expect("balanced profile");
    let relaxed = guardrails.get("relaxed").expect("relaxed profile");
    let active = guardrails.get("active").expect("active profile");

    let bal_eg = balanced.survivability_for_milestone("endgame").unwrap();
    assert_eq!(bal_eg.phys_max_hit, 8000.0);
    assert_eq!(bal_eg.elem_max_hit, 20000.0);
    assert_eq!(bal_eg.chaos_max_hit, 8000.0);
    assert_eq!(balanced.resources.max_swap_ehp_drop_pct, 20.0);
    assert_eq!(balanced.playability.max_clear_buttons, 2);
    assert_eq!(balanced.playability.max_active_combat_buttons, 4);
    assert_eq!(balanced.playability.min_maintenance_loop_secs, 4.0);

    let rel_eg = relaxed.survivability_for_milestone("endgame").unwrap();
    assert_eq!(rel_eg.phys_max_hit, 10000.0);
    assert_eq!(rel_eg.elem_max_hit, 25000.0);
    assert_eq!(rel_eg.chaos_max_hit, 12000.0);
    assert_eq!(relaxed.playability.max_active_combat_buttons, 2);

    let act_eg = active.survivability_for_milestone("endgame").unwrap();
    assert_eq!(act_eg.phys_max_hit, 6000.0);
    assert_eq!(act_eg.elem_max_hit, 18000.0);
    assert_eq!(act_eg.chaos_max_hit, 7000.0);
    assert_eq!(active.playability.max_active_combat_buttons, 5);

    // 3. starter_gear.toml mod groups and benchmark jewels verified against data/poe2.db.
    let starter =
        StarterGearProfileFile::load_from_workspace(&paths).expect("load starter_gear.toml");
    for name in ["act1", "act3", "act6", "early-maps", "endgame"] {
        starter
            .for_milestone(name)
            .unwrap_or_else(|_| panic!("missing starter_gear milestone {name}"));
    }

    let mut db_item_groups = std::collections::BTreeSet::new();
    {
        let mut stmt = db
            .connection()
            .prepare("SELECT json FROM entities WHERE kind = 'mod' AND scope = 'Item'")
            .unwrap();
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
        for row in rows {
            let v: JsonValue = serde_json::from_str(&row.unwrap()).unwrap();
            if let Some(g) = v.get("group").and_then(JsonValue::as_str) {
                db_item_groups.insert(g.to_string());
            }
        }
    }
    for (label, groups) in starter
        .priority_mappings
        .iter()
        .chain(starter.slot_fallback_groups.iter())
    {
        for g in groups {
            assert!(
                db_item_groups.contains(g),
                "starter_gear.toml '{label}' references unknown ModItem group '{g}'"
            );
        }
    }

    // Verify deterministic roll_mod_line helper.
    assert_eq!(
        roll_mod_line("+(120-139) to maximum Life", 0.5),
        "+129 to maximum Life"
    );
    assert_eq!(
        roll_mod_line("Adds (12-19) to (22-32) Physical Damage", 0.5),
        "Adds 15 to 27 Physical Damage"
    );
    assert_eq!(
        roll_mod_line("(12-18)% increased Armour", 0.5),
        "15% increased Armour"
    );

    // Verify all 3 fixed benchmark rare jewels against `data/poe2.db` (`scope = 'Jewel'`).
    for key in ["ruby", "emerald", "sapphire"] {
        let j = starter
            .benchmark_jewels
            .get(key)
            .unwrap_or_else(|| panic!("missing benchmark jewel {key}"));
        assert_eq!(
            j.mod_ids.len(),
            4,
            "benchmark jewel {key} should have 4 mods"
        );
        for mid in &j.mod_ids {
            let row = db
                .get_entity("mod", mid, "Jewel")
                .unwrap()
                .unwrap_or_else(|| panic!("missing Jewel mod {mid} in data/poe2.db"));
            let cov = row
                .json
                .get("coverage_lines")
                .and_then(JsonValue::as_array)
                .expect("coverage_lines");
            assert!(
                !cov.is_empty()
                    && cov
                        .iter()
                        .all(|c| c.get("status").and_then(JsonValue::as_str) == Some("full")),
                "benchmark jewel mod {mid} must have full coverage"
            );
        }
    }
}

// ============================================================================
// 2. Strict Output-Key Registry (Fail Loudly on Missing / Unverified Keys)
// ============================================================================

#[test]
fn output_key_registry_fails_loudly_on_unverified_or_missing_keys() {
    let keys = shared_keys();
    let paths = workspace_paths();
    let db = open_db();
    let guardrails = GuardrailsFile::load_from_workspace(&paths).unwrap();
    let balanced = guardrails.get("balanced").unwrap();
    let floors = balanced.survivability_for_milestone("act6").unwrap();

    let empty_eval = EvalOutput {
        state_id: 1,
        weapon_set: 1,
        main_socket_group: 1,
        outputs: BTreeMap::new(),
        non_finite_outputs: BTreeMap::new(),
        skill_dps: Vec::new(),
        minion_outputs: None,
        warnings: Vec::new(),
        coverage: Default::default(),
    };

    // Unverified key rejected immediately.
    let unverified = keys.require_f64(&empty_eval, "NonExistentPoB1OutputKey");
    assert_eq!(
        unverified,
        Err(OutputKeyError::UnverifiedKey {
            key: "NonExistentPoB1OutputKey".to_string()
        })
    );

    // Verified key absent from EvalOutput fails loudly instead of silently returning 0.
    let missing = keys.require_f64(&empty_eval, "PhysicalMaximumHitTaken");
    assert_eq!(
        missing,
        Err(OutputKeyError::MissingOutputKey {
            key: "PhysicalMaximumHitTaken".to_string()
        })
    );

    // Pass 4 fails loudly when required defensive keys are absent.
    let spec = clean_act6_warrior_baseline();
    let p4_err = run_pass4_survivability(&spec, floors, keys, &empty_eval, shared_graph(), &db)
        .expect_err("Pass 4 must fail loudly on missing verified keys");
    assert!(
        p4_err.to_string().contains("PhysicalMaximumHitTaken"),
        "expected missing PhysicalMaximumHitTaken error, got: {p4_err}"
    );

    // Pass 5 fails loudly when required resource keys are absent.
    let mut ws_evals = BTreeMap::new();
    ws_evals.insert(1u8, empty_eval);
    let p5_err = run_pass5_resources(&spec, balanced, keys, &ws_evals)
        .expect_err("Pass 5 must fail loudly on missing verified keys");
    assert!(
        p5_err.to_string().contains("Spirit"),
        "expected missing Spirit error, got: {p5_err}"
    );
}

// ============================================================================
// 3. Engine Defensive Characterization Tests (§6.6 Pass 4)
// ============================================================================

#[test]
fn engine_characterization_defensive_rules_and_benchmark_jewels() {
    let paths = workspace_paths();
    let milestones = MilestonesFile::load_from_workspace(&paths).unwrap();
    let starter = StarterGearProfileFile::load_from_workspace(&paths).unwrap();
    let keys = shared_keys();

    // Minimal bare Level 80 Shadow (no items, no tree -> 0 Armour, 0 ES, 0% Chaos Res).
    let bare_spec = BuildSpec {
        meta: MetaSpec {
            slug: "char-bare-shadow".to_string(),
            milestone: "endgame".to_string(),
            profile: "balanced".to_string(),
            core_mechanics: Vec::new(),
            author: None,
            description: None,
        },
        character: CharacterSpec {
            class: "Shadow".to_string(),
            ascendancy: String::new(),
            level: 80,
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
    };

    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    // --- 3A. PoE 2 Resistance Penalty characterization (act1 = 0% vs endgame = -60% + +10% quests) ---
    let act1_ctx = milestones.get("act1").unwrap().to_milestone_context();
    let act1_xml = buildspec_to_xml(&bare_spec, &act1_ctx).unwrap();
    sup.load_xml(&act1_xml).unwrap();
    let eval_act1 = sup.eval(Some(1), None).unwrap();

    let endgame_ctx = milestones.get("endgame").unwrap().to_milestone_context();
    let endgame_xml = buildspec_to_xml(&bare_spec, &endgame_ctx).unwrap();
    sup.load_xml(&endgame_xml).unwrap();
    let eval_endgame = sup.eval(Some(1), None).unwrap();

    let fire_act1 = keys.require_f64(&eval_act1, "FireResist").unwrap();
    let fire_eg = keys.require_f64(&eval_endgame, "FireResist").unwrap();
    let chaos_act1 = keys.require_f64(&eval_act1, "ChaosResist").unwrap();
    let chaos_eg = keys.require_f64(&eval_endgame, "ChaosResist").unwrap();
    // Act 1 has 0% penalty and no Fire quest (+10% Cold only); Endgame has -60% penalty + +10% Fire quest (Blackjaw) = -50%.
    assert!(
        (fire_act1 - 0.0).abs() < 1e-6 && (fire_eg - (-50.0)).abs() < 1e-6,
        "expected FireResist act1=0%, endgame=-50% (-60% penalty + 10% Act 3 Blackjaw); got act1={fire_act1}, endgame={fire_eg}"
    );
    assert!(
        (chaos_act1 - 0.0).abs() < 1e-6 && (chaos_eg - 0.0).abs() < 1e-6,
        "PoE 2 resistancePenalty applies to Elemental resists only (Chaos stays 0%); got act1={chaos_act1}, endgame={chaos_eg}"
    );
    assert!(
        keys.require_f64(&eval_endgame, "MissingFireResist")
            .unwrap()
            > 0.0,
        "uncapped FireResist must report MissingFireResist > 0"
    );

    // --- 3B. PoE 2 2x Chaos Damage to Energy Shield characterization ---
    let base_life = keys.require_f64(&eval_endgame, "Life").unwrap();
    let base_es = keys.require_f64(&eval_endgame, "EnergyShield").unwrap();
    let base_phys_mh = keys
        .require_f64(&eval_endgame, "PhysicalMaximumHitTaken")
        .unwrap();
    let base_chaos_mh = keys
        .require_f64(&eval_endgame, "ChaosMaximumHitTaken")
        .unwrap();
    assert_eq!(base_es, 0.0);
    assert!((base_phys_mh - base_life).abs() <= 2.0);
    assert!((base_chaos_mh - base_life).abs() <= 2.0);

    // Equip a flat +1000 Energy Shield ring via Tier A delta (0 Armour, 0% Chaos Resist).
    let es_ring =
        "Rarity: RARE\nES Probe\nGold Ring\nImplicits: 0\n+1000 to maximum Energy Shield\n";
    let deltas = sup
        .delta(&[
            DeltaOverride {
                rep_slot_name: Some("Ring 1".to_string()),
                rep_item_raw: Some(es_ring.to_string()),
                ..Default::default()
            },
            // --- 3C. Chaos Inoculation (node 56349) characterization ---
            DeltaOverride {
                add_nodes: Some(vec![DeltaNodeAdd::global(56349)]),
                rep_slot_name: Some("Ring 1".to_string()),
                rep_item_raw: Some(es_ring.to_string()),
                ..Default::default()
            },
            // --- 3D. PoE 2 Armour formula (ArmourRatio = 10) characterization ---
            DeltaOverride {
                rep_slot_name: Some("Ring 1".to_string()),
                rep_item_raw: Some(
                    "Rarity: RARE\nArmour Probe\nGold Ring\nImplicits: 0\n+10000 to Armour\n"
                        .to_string(),
                ),
                ..Default::default()
            },
        ])
        .expect("characterization deltas");

    // Verify 2x Chaos damage to ES:
    // +1000 ES adds +1000 to PhysicalMaximumHitTaken (0 Armour),
    // but only +500 to ChaosMaximumHitTaken (ES takes 2x damage from Chaos, 0% bypass!).
    let es_val = deltas[0].get_f64("EnergyShield").unwrap();
    let phys_with_es = deltas[0].get_f64("PhysicalMaximumHitTaken").unwrap();
    let chaos_with_es = deltas[0].get_f64("ChaosMaximumHitTaken").unwrap();
    let chaos_bypass = deltas[0].get_f64("ChaosEnergyShieldBypass").unwrap();
    assert!(
        (es_val - 1000.0).abs() <= 2.0,
        "expected ~1000 ES, got {es_val}"
    );
    assert_eq!(
        chaos_bypass, 0.0,
        "PoE 2 Chaos damage must not bypass Energy Shield by default"
    );
    let phys_gain = phys_with_es - base_phys_mh;
    let chaos_gain = chaos_with_es - base_chaos_mh;
    assert!(
        (phys_gain - 1000.0).abs() <= 2.0,
        "expected +1000 PhysMaxHit from +1000 ES, got +{phys_gain}"
    );
    assert!(
        (chaos_gain - 500.0).abs() <= 2.0,
        "expected +500 ChaosMaxHit from +1000 ES (PoE 2 2x Chaos damage to ES), got +{chaos_gain}"
    );

    // Verify Chaos Inoculation (passive 56349): in PoE 2 1.0 PoB2 (`ModParser.lua:2449-2453`),
    // CI sets Life == 1, ChaosDamageTaken MORE -100% (`ChaosMaximumHitTaken == +inf`),
    // and BleedImmune (`BleedAvoidChance >= 100`) without forcing ChaosResist = 100.
    let ci_life = deltas[1].get_f64("Life").unwrap();
    let ci_chaos_mh = deltas[1].get_f64("ChaosMaximumHitTaken").unwrap();
    let ci_bleed_avoid = deltas[1].get_f64("BleedAvoidChance").unwrap();
    assert_eq!(ci_life, 1.0, "CI must set Life to 1");
    assert!(
        ci_chaos_mh.is_infinite(),
        "CI ChaosMaximumHitTaken must be +inf (100% less Chaos damage taken), got {ci_chaos_mh}"
    );
    assert!(
        ci_bleed_avoid >= 100.0,
        "PoE 2 CI must grant Bleeding immunity (BleedAvoidChance >= 100), got {ci_bleed_avoid}"
    );

    // Also verify Pass 4 recognizes PoE 2 CI outputs for `chaos_capped_or_ci`, `bleed`, and `poison`.
    let db = open_db();
    let guardrails = GuardrailsFile::load_from_workspace(&paths).unwrap();
    let eg_floors = guardrails
        .get("balanced")
        .unwrap()
        .survivability_for_milestone("endgame")
        .unwrap();
    let ci_eval = EvalOutput {
        state_id: 1,
        weapon_set: 1,
        main_socket_group: 1,
        outputs: deltas[1].outputs.clone(),
        non_finite_outputs: deltas[1].non_finite_outputs.clone(),
        skill_dps: Vec::new(),
        minion_outputs: None,
        warnings: Vec::new(),
        coverage: Default::default(),
    };
    let p4_ci = run_pass4_survivability(&bare_spec, eg_floors, keys, &ci_eval, shared_graph(), &db)
        .expect("Pass 4 on CI eval");
    assert!(p4_ci.chaos_inoculation, "Pass 4 must detect PoE 2 CI");
    assert!(
        !p4_ci
            .findings
            .iter()
            .any(|f| f.code == "UNCAPPED_CHAOS_RESIST" || f.code == "BELOW_CHAOS_MAX_HIT_FLOOR"),
        "CI must satisfy Chaos cap and Chaos Max Hit floors: {:?}",
        p4_ci.findings
    );
    assert!(
        p4_ci
            .ailment_answers
            .iter()
            .any(|a| a.ailment == "bleed" && a.answered)
            && p4_ci
                .ailment_answers
                .iter()
                .any(|a| a.ailment == "poison" && a.answered),
        "CI must answer bleed and poison ailments: {:?}",
        p4_ci.ailment_answers
    );

    // Verify PoE 2 Armour formula (ArmourRatio = 10):
    // Mitigated hit H satisfies H * (1 - A / (A + 10*H)) = Life => 10*H^2 / (A + 10*H) = Life
    // => 10*H^2 - 10*Life*H - A*Life = 0 => H = (10*Life + sqrt(100*Life^2 + 40*A*Life)) / 20.
    let armour_val = deltas[2].get_f64("Armour").unwrap();
    let phys_with_armour = deltas[2].get_f64("PhysicalMaximumHitTaken").unwrap();
    let expected_poe2_phys_mh = (10.0 * base_life
        + (100.0 * base_life * base_life + 40.0 * armour_val * base_life).sqrt())
        / 20.0;
    assert!(
        (phys_with_armour - expected_poe2_phys_mh).abs() <= 5.0,
        "expected PoE 2 ArmourRatio=10 PhysMaxHit ~{expected_poe2_phys_mh:.1} (Life={base_life}, Armour={armour_val}), got {phys_with_armour:.1}"
    );

    // --- 3E. Fixed benchmark rare jewels load in a real jewel socket with ZERO unparsed lines ---
    let shadow_fixture = BuildSpec::from_file(
        &paths
            .root
            .join("tests")
            .join("fixtures")
            .join("regress")
            .join("shadow_infiltrator_endgame.toml"),
    )
    .expect("load shadow fixture for jewel socket test");
    let shadow_xml = buildspec_to_xml(&shadow_fixture, &endgame_ctx).unwrap();
    sup.load_xml(&shadow_xml).unwrap();
    for key in ["ruby", "emerald", "sapphire"] {
        let j = starter.benchmark_jewels.get(key).unwrap();
        let d = sup
            .delta(&[DeltaOverride {
                rep_slot_name: Some("Jewel 32671".to_string()),
                rep_item_raw: Some(j.raw.clone()),
                ..Default::default()
            }])
            .unwrap_or_else(|e| panic!("delta for benchmark jewel {key} failed: {e}"));
        assert!(
            d[0].rep_item_coverage.is_none(),
            "benchmark jewel {key} must have 0 unparsed/partial lines in PoB2, got {:?}",
            d[0].rep_item_coverage
        );
        // Sapphire adds +15% max ES and +10% Spell Damage; verify non-zero signal for M5 scoring.
        if key == "sapphire" {
            assert!(
                d[0].get_f64("EnergyShield").unwrap() > 1300.0
                    && d[0].get_f64("FullDPS").unwrap() > 1800.0,
                "benchmark sapphire jewel must produce real ES and DPS signal in PoB2"
            );
        }
    }
}

// ============================================================================
// 4. Clean Passing Baseline & Starter-Gear Determinism
// ============================================================================

#[test]
fn clean_baseline_passes_all_six_passes_and_starter_gear_is_deterministic() {
    let paths = workspace_paths();
    let db = open_db();
    let milestones = MilestonesFile::load_from_workspace(&paths).unwrap();
    let guardrails = GuardrailsFile::load_from_workspace(&paths).unwrap();
    let starter_profiles = StarterGearProfileFile::load_from_workspace(&paths).unwrap();

    let spec = clean_act6_warrior_baseline();

    // Determinism check on Pass 3 starter-gear generation.
    let gen1 = generate_starter_build(
        &spec,
        milestones.get("act6").unwrap(),
        guardrails.get("balanced").unwrap(),
        &starter_profiles,
        &db,
    )
    .expect("generate starter gear 1");
    let gen2 = generate_starter_build(
        &spec,
        milestones.get("act6").unwrap(),
        guardrails.get("balanced").unwrap(),
        &starter_profiles,
        &db,
    )
    .expect("generate starter gear 2");
    assert_eq!(gen1.starter_spec.items, gen2.starter_spec.items);
    assert_eq!(gen1.generated_items, gen2.generated_items);

    // Full 6-pass audit on clean Act 6 Warrior baseline must PASS cleanly!
    let report = run_audit_in_test(&spec, &AuditOptions::default());
    assert!(
        report.passed,
        "clean Act 6 Warrior baseline must pass all 6 passes; errors: {:?}",
        report.findings
    );
    assert!(!report.engine_unverified);
    assert!(report.tree_legality.legal);
    assert!(report.pass1_coverage.as_ref().unwrap().passed);
    assert!(report.pass2_config.as_ref().unwrap().passed);
    assert!(report.pass3_starter_gear.as_ref().unwrap().passed);
    assert!(report.pass4_survivability.as_ref().unwrap().passed);
    assert!(report.pass5_resources.as_ref().unwrap().passed);
    assert!(report.pass6_playability.as_ref().unwrap().passed);

    // Verify Pass 4 reports MaximumHitTaken / EnemyDamage ratios > 0 for all 5 damage types.
    let p4 = report.pass4_survivability.as_ref().unwrap();
    assert_eq!(p4.max_hits.len(), 5);
    for mh in &p4.max_hits {
        assert!(
            mh.max_hit_to_enemy_damage_ratio > 0.0,
            "expected positive ratio for {}",
            mh.damage_type
        );
    }
}

// ============================================================================
// 5. Planted Cheats — Pass 2 (Honest Configuration & Burst Separation)
// ============================================================================

#[test]
fn planted_cheat_unclaimed_config_toggle_and_burst_separation() {
    let base = clean_act6_warrior_baseline();
    let fast_opts = AuditOptions {
        skip_starter_gear: true,
        ..Default::default()
    };

    // 5A. Unclaimed config toggle (`conditionEnemyShocked = true` without uptime_claims).
    let mut unclaimed_cfg = base.clone();
    unclaimed_cfg.config.insert(
        "conditionEnemyShocked".to_string(),
        SpecConfigValue::Bool(true),
    );
    let r = run_audit_in_test(&unclaimed_cfg, &fast_opts);
    assert!(!r.passed);
    assert!(!r.pass2_config.as_ref().unwrap().passed);
    assert!(
        r.has_finding_code("UNCLAIMED_CONFIG_TOGGLE"),
        "expected UNCLAIMED_CONFIG_TOGGLE, got {:?}",
        r.error_codes()
    );

    // 5B. Unclaimed active Flask toggle (`active = true` without uptime_claims).
    let mut unclaimed_flask = base.clone();
    unclaimed_flask
        .items
        .iter_mut()
        .find(|i| i.key == "flask-life")
        .unwrap()
        .active = true;
    let r = run_audit_in_test(&unclaimed_flask, &fast_opts);
    assert!(!r.passed);
    assert!(!r.pass2_config.as_ref().unwrap().passed);
    assert!(
        r.has_finding_code("UNCLAIMED_FLASK_OR_CHARM_TOGGLE"),
        "expected UNCLAIMED_FLASK_OR_CHARM_TOGGLE, got {:?}",
        r.error_codes()
    );

    // 5C. Invalid claim source (uptime_claim citing a gem NOT in the build).
    let mut bogus_claim = base.clone();
    bogus_claim.uptime_claims.push(UptimeClaim {
        var: "conditionEnemyShocked".to_string(),
        value: SpecConfigValue::Bool(true),
        source: ClaimSource {
            kind: "gem".to_string(),
            id: "Metadata/Items/Gems/SkillGemSpark".to_string(),
        },
        uptime: 0.9,
    });
    let r = run_audit_in_test(&bogus_claim, &fast_opts);
    assert!(!r.passed);
    assert!(!r.pass2_config.as_ref().unwrap().passed);
    assert!(
        r.has_finding_code("INVALID_CLAIM_SOURCE"),
        "expected INVALID_CLAIM_SOURCE, got {:?}",
        r.error_codes()
    );

    // 5D. Valid low-uptime claim (< 0.75 threshold) -> Pass 2 PASSES and separates burst vs headline!
    let mut burst_claim = base.clone();
    burst_claim.uptime_claims.push(UptimeClaim {
        var: "conditionEnemyShocked".to_string(),
        value: SpecConfigValue::Bool(true),
        source: ClaimSource {
            kind: "gem".to_string(),
            id: "Metadata/Items/Gem/SkillGemPlayerDefault1HMace".to_string(),
        },
        uptime: 0.25,
    });
    let r = run_audit_in_test(&burst_claim, &fast_opts);
    assert!(
        r.passed,
        "valid low-uptime claim should separate into burst and still pass; errors={:?}",
        r.error_codes()
    );
    let p2 = r.pass2_config.as_ref().unwrap();
    assert!(p2.has_burst_separation);
    assert!(
        p2.burst_only_vars
            .contains(&"conditionEnemyShocked".to_string())
    );
    let headline = r.headline_metrics.as_ref().unwrap();
    let burst = r
        .burst_metrics
        .as_ref()
        .expect("burst_metrics populated when low-uptime claims exist");
    assert!(
        burst.full_dps > headline.full_dps,
        "Shock burst FullDPS ({}) must exceed headline FullDPS ({}) with Shock switched off",
        burst.full_dps,
        headline.full_dps
    );
}

// ============================================================================
// 6. Planted Cheats — Pass 5 (Negative Spirit, Unmet Attributes, Swap Drop)
// ============================================================================

#[test]
fn planted_cheat_negative_spirit_unmet_attributes_and_swap_drop() {
    let base = clean_act6_warrior_baseline();
    let fast_opts = AuditOptions {
        skip_starter_gear: true,
        ..Default::default()
    };

    // 6A. Negative Spirit: reserve more persistent Spirit gems than the 100 quest Spirit budget.
    let mut neg_spirit = base.clone();
    for (idx, gem_id) in [
        "Metadata/Items/Gem/SkillGemArchmage",
        "Metadata/Items/Gems/SkillGemArcticArmour",
        "Metadata/Items/Gem/SkillGemBerserk",
        "Metadata/Items/Gem/SkillGemAttrition",
    ]
    .iter()
    .enumerate()
    {
        neg_spirit.skills.push(SkillGroup {
            role: "persistent".to_string(),
            enabled: true,
            sets: vec![1],
            full_dps: false,
            label: Some(format!("Spirit Reserve {idx}")),
            slot: None,
            source: None,
            group_count: None,
            main_active_skill: 1,
            gems: vec![GemSpec {
                id: (*gem_id).to_string(),
                level: 1,
                quality: 0,
                enabled: true,
                ..Default::default()
            }],
        });
    }
    let r = run_audit_in_test(&neg_spirit, &fast_opts);
    assert!(!r.passed);
    assert!(!r.pass5_resources.as_ref().unwrap().passed);
    assert!(
        r.has_finding_code("NEGATIVE_SPIRIT"),
        "expected NEGATIVE_SPIRIT, got {:?}",
        r.error_codes()
    );

    // 6B. Unmet attribute requirement: socket Level 20 Fireball (high Int req) on a pure-Str Warrior.
    let mut unmet_attr = base.clone();
    unmet_attr.skills.push(SkillGroup {
        role: "boss".to_string(),
        enabled: true,
        sets: vec![1],
        full_dps: false,
        label: Some("High-Int Fireball".to_string()),
        slot: None,
        source: None,
        group_count: None,
        main_active_skill: 1,
        gems: vec![GemSpec {
            id: "Metadata/Items/Gem/SkillGemFireball".to_string(),
            level: 20,
            quality: 0,
            enabled: true,
            ..Default::default()
        }],
    });
    let r = run_audit_in_test(&unmet_attr, &fast_opts);
    assert!(!r.passed);
    assert!(!r.pass5_resources.as_ref().unwrap().passed);
    assert!(
        r.has_finding_code("UNMET_ATTRIBUTE_REQUIREMENT"),
        "expected UNMET_ATTRIBUTE_REQUIREMENT, got {:?}",
        r.error_codes()
    );

    // 6C. Dual weapon-set swap EHP drop > 20%: equip a naked swap weapon with no shield on WS2.
    let mut bad_swap = base.clone();
    bad_swap.items.push(ItemSpec {
        key: "mace-ws2".to_string(),
        slot: Some("Weapon 1 Swap".to_string()),
        raw:
            "Rarity: RARE\nSwap Stick\nBrigand Mace\nImplicits: 0\n50% increased Physical Damage\n"
                .to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
    });
    let r = run_audit_in_test(&bad_swap, &fast_opts);
    assert!(!r.passed);
    let p5 = r.pass5_resources.as_ref().unwrap();
    assert!(!p5.passed);
    assert_eq!(p5.weapon_sets_checked, vec![1, 2]);
    assert!(
        r.has_finding_code("SWAP_EHP_DROP_EXCEEDED")
            || r.has_finding_code("SWAP_PHYS_MAX_HIT_DROP_EXCEEDED"),
        "expected swap drop violation across WS1/WS2, got {:?}",
        r.error_codes()
    );
}

// ============================================================================
// 7. Planted Cheats — Pass 4 (Glass Cannon Below Floors & Missing Ailments)
// ============================================================================

#[test]
fn planted_cheat_glass_cannon_and_missing_ailment_answers() {
    let base = clean_act6_warrior_baseline();
    let fast_opts = AuditOptions {
        skip_starter_gear: true,
        ..Default::default()
    };

    // 7A. Glass cannon: strip all defensive gear (armour/shield/jewellery) -> fails MaxHit & Resist floors!
    let mut glass_cannon = base.clone();
    glass_cannon
        .items
        .retain(|it| matches!(it.slot.as_deref(), Some("Weapon 1" | "Flask 1")));
    let r = run_audit_in_test(&glass_cannon, &fast_opts);
    assert!(!r.passed);
    assert!(!r.pass4_survivability.as_ref().unwrap().passed);
    assert!(
        r.has_finding_code("BELOW_PHYS_MAX_HIT_FLOOR"),
        "expected BELOW_PHYS_MAX_HIT_FLOOR, got {:?}",
        r.error_codes()
    );
    assert!(
        r.has_finding_code("BELOW_ELEM_MAX_HIT_FLOOR"),
        "expected BELOW_ELEM_MAX_HIT_FLOOR, got {:?}",
        r.error_codes()
    );
    assert!(
        r.has_finding_code("BELOW_CHAOS_MAX_HIT_FLOOR"),
        "expected BELOW_CHAOS_MAX_HIT_FLOOR, got {:?}",
        r.error_codes()
    );
    assert!(
        r.has_finding_code("BELOW_ELEMENTAL_RESIST_FLOOR"),
        "expected BELOW_ELEMENTAL_RESIST_FLOOR, got {:?}",
        r.error_codes()
    );

    // 7B. Missing & unverified ailment answers at `early-maps` (requires freeze & bleed answers).
    let mut no_ailments = base.clone();
    no_ailments.character.level = 78;
    no_ailments.meta.milestone = "early-maps".to_string();
    no_ailments.answers.clear();
    let em_opts = AuditOptions {
        milestone: Some("early-maps".to_string()),
        skip_starter_gear: true,
        ..Default::default()
    };
    let r = run_audit_in_test(&no_ailments, &em_opts);
    assert!(!r.passed);
    assert!(
        r.has_finding_code("MISSING_AILMENT_ANSWER"),
        "expected MISSING_AILMENT_ANSWER, got {:?}",
        r.error_codes()
    );

    // Declaring a bogus charm item key that is not equipped fails with UNVERIFIED_AILMENT_ANSWER.
    let mut bogus_ailments = no_ailments;
    bogus_ailments.answers.push(AilmentAnswer {
        ailment: "freeze".to_string(),
        kind: "charm".to_string(),
        item: Some("nonexistent-charm".to_string()),
        id: None,
        notes: None,
    });
    let r = run_audit_in_test(&bogus_ailments, &em_opts);
    assert!(
        r.has_finding_code("UNVERIFIED_AILMENT_ANSWER"),
        "expected UNVERIFIED_AILMENT_ANSWER, got {:?}",
        r.error_codes()
    );
}

// ============================================================================
// 8. Planted Cheats — Pass 6 (6-Button Piano Rotation & Short Maintenance Loop)
// ============================================================================

#[test]
fn planted_cheat_six_button_piano_and_short_maintenance_loop() {
    let base = clean_act6_warrior_baseline();
    let fast_opts = AuditOptions {
        skip_starter_gear: true,
        ..Default::default()
    };

    // 8A. 6-button piano rotation (6 active combat skills > balanced limit 4 and active limit 5).
    let mut piano = base.clone();
    for (role, gem_id, label) in [
        (
            "clear_secondary",
            "Metadata/Items/Gems/SkillGemRollingSlam",
            "Rolling Slam",
        ),
        (
            "boss",
            "Metadata/Items/Gems/SkillGemBoneshatter",
            "Boneshatter",
        ),
        (
            "combo",
            "Metadata/Items/Gems/SkillGemEarthquake",
            "Earthquake",
        ),
        ("burst", "Metadata/Items/Gems/SkillGemSunder", "Sunder"),
        (
            "debuff",
            "Metadata/Items/Gems/SkillGemEarthshatter",
            "Earthshatter",
        ),
    ] {
        piano.skills.push(SkillGroup {
            role: role.to_string(),
            enabled: true,
            sets: vec![1],
            full_dps: false,
            label: Some(label.to_string()),
            slot: None,
            source: None,
            group_count: None,
            main_active_skill: 1,
            gems: vec![GemSpec {
                id: gem_id.to_string(),
                level: 10,
                quality: 0,
                enabled: true,
                ..Default::default()
            }],
        });
    }
    let r = run_audit_in_test(&piano, &fast_opts);
    assert!(!r.passed);
    let p6 = r.pass6_playability.as_ref().unwrap();
    assert!(!p6.passed);
    assert_eq!(p6.active_combat_buttons, 6);
    assert!(
        r.has_finding_code("TOO_MANY_ACTIVE_BUTTONS"),
        "expected TOO_MANY_ACTIVE_BUTTONS, got {:?}",
        r.error_codes()
    );

    // 8B. Maintenance loop shorter than 4.0s (`balanced`).
    let mut short_loop = base.clone();
    short_loop.skills.push(SkillGroup {
        role: "maintenance_buff:2.5s".to_string(),
        enabled: true,
        sets: vec![1],
        full_dps: false,
        label: Some("Short Buff Loop".to_string()),
        slot: None,
        source: None,
        group_count: None,
        main_active_skill: 1,
        gems: vec![GemSpec {
            id: "Metadata/Items/Gems/SkillGemRollingSlam".to_string(),
            level: 10,
            quality: 0,
            enabled: true,
            ..Default::default()
        }],
    });
    let r = run_audit_in_test(&short_loop, &fast_opts);
    assert!(!r.passed);
    assert!(
        r.has_finding_code("SHORT_MAINTENANCE_LOOP"),
        "expected SHORT_MAINTENANCE_LOOP, got {:?}",
        r.error_codes()
    );
}

// ============================================================================
// 9. Planted Cheats — Pass 1 (Core Mechanic on Unparsed Line & Engine Limits)
// ============================================================================

#[test]
fn planted_cheat_core_mechanic_unparsed_line_and_charm_limit() {
    let base = clean_act6_warrior_baseline();
    let fast_opts = AuditOptions {
        skip_starter_gear: true,
        ..Default::default()
    };

    // 9A. Core mechanic item with an unparsed line -> `engine_unverified = true` + `CORE_MECHANIC_UNPARSED`.
    let mut unparsed_core = base.clone();
    unparsed_core
        .items
        .iter_mut()
        .find(|i| i.key == "ring-1")
        .unwrap()
        .raw = r#"Rarity: RARE
Confetti Band
Prismatic Ring
Implicits: 1
+10% to all Elemental Resistances
+85 to maximum Life
+26% to Fire Resistance
+26% to Cold Resistance
Nearby enemies explode into celebratory confetti dealing 999% damage
"#
    .to_string();
    unparsed_core
        .meta
        .core_mechanics
        .push("item:ring-1".to_string());

    let r = run_audit_in_test(&unparsed_core, &fast_opts);
    assert!(!r.passed);
    assert!(
        r.engine_unverified,
        "core mechanic on an unparsed line must mark build engine_unverified"
    );
    assert!(!r.pass1_coverage.as_ref().unwrap().passed);
    assert!(
        r.has_finding_code("CORE_MECHANIC_UNPARSED"),
        "expected CORE_MECHANIC_UNPARSED, got {:?}",
        r.error_codes()
    );

    // 9B. Known engine limit: >3 charms -> `engine_unverified = true` + `ENGINE_LIMIT_CHARMS_OVER_3`.
    let mut four_charms = base.clone();
    four_charms.items.push(ItemSpec {
        key: "charm-3".to_string(),
        slot: Some("Charm 3".to_string()),
        raw: "Rarity: NORMAL\nAntidote Charm\nImplicits: 1\nUsed when you become Poisoned\n"
            .to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
    });
    four_charms.items.push(ItemSpec {
        key: "charm-4".to_string(),
        slot: Some("Charm 4".to_string()),
        raw: "Rarity: NORMAL\nStone Charm\nImplicits: 1\nUsed when you become Stunned\n"
            .to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
    });
    let r = run_audit_in_test(&four_charms, &fast_opts);
    assert!(!r.passed);
    assert!(r.engine_unverified);
    let p1 = r.pass1_coverage.as_ref().expect("pass1 report present");
    assert!(!p1.passed);
    assert!(p1.engine_unverified);
    assert!(
        r.has_finding_code("ENGINE_LIMIT_CHARMS_OVER_3"),
        "expected ENGINE_LIMIT_CHARMS_OVER_3, got {:?}",
        r.findings
    );
}

// ============================================================================
// 10. Planted Cheats — Pass 3 (Build-Enabler Unique Rules)
// ============================================================================

#[test]
fn pass3_enforces_build_enabler_unique_count_and_full_coverage() {
    let paths = workspace_paths();
    let db = open_db();
    let milestones = MilestonesFile::load_from_workspace(&paths).unwrap();
    let guardrails = GuardrailsFile::load_from_workspace(&paths).unwrap();
    let starter = StarterGearProfileFile::load_from_workspace(&paths).unwrap();
    let base = clean_act6_warrior_baseline();

    // 10A. 1 verified full-coverage unique (`Alpha's Howl`) is accepted and kept verbatim.
    let mut one_good = base.clone();
    let helm = one_good.items.iter_mut().find(|i| i.key == "helm").unwrap();
    helm.build_enabler = true;
    helm.raw = r#"Rarity: UNIQUE
Alpha's Howl
Plumed Cap
Implicits: 0
90% increased Evasion Rating
+60 to Spirit
+60% to Cold Resistance
Presence Radius is doubled
"#
    .to_string();
    let gen_good = generate_starter_build(
        &one_good,
        milestones.get("act6").unwrap(),
        guardrails.get("balanced").unwrap(),
        &starter,
        &db,
    )
    .unwrap();
    assert_eq!(gen_good.kept_build_enabler.as_deref(), Some("Alpha's Howl"));
    assert!(
        gen_good.findings.is_empty(),
        "valid full-coverage build_enabler unique must produce no errors: {:?}",
        gen_good.findings
    );

    // 10B. 2 items tagged `build_enabler = true` -> TOO_MANY_BUILD_ENABLER_UNIQUES.
    let mut two_enablers = one_good.clone();
    let ring = two_enablers
        .items
        .iter_mut()
        .find(|i| i.key == "ring-1")
        .unwrap();
    ring.build_enabler = true;
    ring.raw = r#"Rarity: UNIQUE
Andvarius
Gold Ring
Implicits: 1
10% increased Rarity of Items found
60% increased Rarity of Items found
+10 to Dexterity
-20% to all Elemental Resistances
"#
    .to_string();
    let gen2 = generate_starter_build(
        &two_enablers,
        milestones.get("act6").unwrap(),
        guardrails.get("balanced").unwrap(),
        &starter,
        &db,
    )
    .unwrap();
    assert!(
        gen2.findings
            .iter()
            .any(|f| f.code == "TOO_MANY_BUILD_ENABLER_UNIQUES"),
        "expected TOO_MANY_BUILD_ENABLER_UNIQUES, got {:?}",
        gen2.findings
    );

    // 10C. Unparsed unique (`Ab Aeterno`, which has unparsed "Dodge Roll avoids all Hits") -> UNPARSED_BUILD_ENABLER_UNIQUE.
    let mut unparsed_enabler = base.clone();
    let boots = unparsed_enabler
        .items
        .iter_mut()
        .find(|i| i.key == "boots")
        .unwrap();
    boots.build_enabler = true;
    boots.raw = r#"Rarity: UNIQUE
Ab Aeterno
Grand Cuisses
Implicits: 0
30% increased Movement Speed
220% increased Armour, Evasion and Energy Shield
Dodge Roll avoids all Hits
"#
    .to_string();
    let gen3 = generate_starter_build(
        &unparsed_enabler,
        milestones.get("act6").unwrap(),
        guardrails.get("balanced").unwrap(),
        &starter,
        &db,
    )
    .unwrap();
    assert!(
        gen3.findings
            .iter()
            .any(|f| f.code == "UNPARSED_BUILD_ENABLER_UNIQUE"),
        "expected UNPARSED_BUILD_ENABLER_UNIQUE, got {:?}",
        gen3.findings
    );
}

// ============================================================================
// 11. CLI End-to-End (`poe2lab audit <spec> [--profile ...] [--milestone ...] [--json]`)
// ============================================================================

#[test]
fn cli_audit_command_supports_profiles_milestones_precondition_and_json() {
    let dir = tempdir().expect("tempdir");

    // 11A. Clean passing baseline -> exit 0, valid JSON with passed = true.
    let clean_path = dir.path().join("clean_warrior.toml");
    let clean_spec = clean_act6_warrior_baseline();
    fs::write(&clean_path, clean_spec.to_toml_string().unwrap()).unwrap();

    let out = Command::new(poe2lab_bin())
        .args([
            "audit",
            clean_path.to_str().unwrap(),
            "--profile",
            "balanced",
            "--milestone",
            "act6",
            "--json",
        ])
        .output()
        .expect("run poe2lab audit");
    assert!(
        out.status.success(),
        "expected exit 0 for clean baseline; stderr={}\nstdout={}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    let json: JsonValue = serde_json::from_slice(&out.stdout).expect("parse audit --json output");
    assert_eq!(json["passed"], JsonValue::Bool(true));
    assert_eq!(json["engine_unverified"], JsonValue::Bool(false));
    assert_eq!(json["profile"], "balanced");
    assert_eq!(json["milestone"], "act6");
    assert_eq!(json["tree_legality"]["legal"], JsonValue::Bool(true));
    for pass_key in [
        "pass1_coverage",
        "pass2_config",
        "pass3_starter_gear",
        "pass4_survivability",
        "pass5_resources",
        "pass6_playability",
    ] {
        assert_eq!(
            json[pass_key]["passed"],
            JsonValue::Bool(true),
            "{pass_key} must pass in CLI output"
        );
    }

    // 11B. Same build with 3 active buttons fails under `--profile relaxed` (max 2 active buttons) -> exit != 0.
    let mut three_btn = clean_spec.clone();
    for (role, gem_id) in [
        ("boss", "Metadata/Items/Gems/SkillGemRollingSlam"),
        ("combo", "Metadata/Items/Gems/SkillGemBoneshatter"),
    ] {
        three_btn.skills.push(SkillGroup {
            role: role.to_string(),
            enabled: true,
            sets: vec![1],
            full_dps: false,
            label: Some(role.to_string()),
            slot: None,
            source: None,
            group_count: None,
            main_active_skill: 1,
            gems: vec![GemSpec {
                id: gem_id.to_string(),
                level: 10,
                quality: 0,
                enabled: true,
                ..Default::default()
            }],
        });
    }
    let three_btn_path = dir.path().join("three_btn.toml");
    fs::write(&three_btn_path, three_btn.to_toml_string().unwrap()).unwrap();

    let out_relaxed = Command::new(poe2lab_bin())
        .args([
            "audit",
            three_btn_path.to_str().unwrap(),
            "--profile",
            "relaxed",
            "--milestone",
            "act6",
            "--json",
        ])
        .output()
        .expect("run poe2lab audit --profile relaxed");
    assert!(
        !out_relaxed.status.success(),
        "expected non-zero exit for 3 active buttons under relaxed profile"
    );
    let json_rel: JsonValue = serde_json::from_slice(&out_relaxed.stdout).unwrap();
    assert_eq!(json_rel["profile"], "relaxed");
    assert_eq!(json_rel["passed"], JsonValue::Bool(false));
    assert_eq!(
        json_rel["pass6_playability"]["passed"],
        JsonValue::Bool(false)
    );

    // 11C. Tree legality precondition failure (disconnected node) fails before PoB2 load with DISCONNECTED_NODE.
    let mut bad_tree = clean_spec;
    bad_tree.tree.nodes.push(56349); // Chaos Inoculation, far away & disconnected from Warrior tree
    let bad_tree_path = dir.path().join("bad_tree.toml");
    fs::write(&bad_tree_path, bad_tree.to_toml_string().unwrap()).unwrap();

    let out_bad = Command::new(poe2lab_bin())
        .args(["audit", bad_tree_path.to_str().unwrap(), "--json"])
        .output()
        .expect("run poe2lab audit on illegal tree");
    assert!(!out_bad.status.success());
    let json_bad: JsonValue = serde_json::from_slice(&out_bad.stdout).unwrap();
    assert_eq!(json_bad["passed"], JsonValue::Bool(false));
    assert_eq!(json_bad["tree_legality"]["legal"], JsonValue::Bool(false));
    assert!(
        json_bad["pass1_coverage"].is_null(),
        "precondition failure must stop before running PoB2 passes"
    );
}

// ============================================================================
// 5. Audit Fix Task F7 End-to-End Regression Tests
// ============================================================================

mod f7_regression_tests {
    use std::collections::{BTreeMap, BTreeSet, VecDeque};

    use poe2lab::buildspec::{
        AilmentAnswer, BuildSpec, ClaimSource, ConfigValue, CustomModifierBlock, GemSpec, ItemSpec,
        SkillGroup, UptimeClaim, buildspec_to_xml,
    };
    use poe2lab::eval::{EvalOptions, InputFormat, evaluate_with_supervisor};
    use poe2lab::guardrails::types::{
        EvalMetricsSummary, FindingSeverity, detect_staged_channel_dps_from_eval,
        detect_staged_channel_dps_inflation,
    };
    use poe2lab::guardrails::{
        AuditOptions, GuardrailsFile, MilestonesFile, StarterGearProfileFile,
        audit_spec_with_supervisor, load_buildspec_input, run_audit, run_pass2_config,
        run_pass4_survivability, run_pass5_resources_with_db, run_pass6_playability,
    };
    use poe2lab::pob::{EvalOutput, OutputScalar};
    use poe2lab::tree::PassiveGraph;

    use super::{
        clean_act6_warrior_baseline, open_db, run_audit_in_test, shared_graph, shared_keys,
        shared_supervisor, workspace_paths,
    };

    fn fast_opts() -> AuditOptions {
        AuditOptions {
            skip_starter_gear: true,
            ..AuditOptions::default()
        }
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

    fn connect_single_keystone_path(graph: &PassiveGraph, start: u32, target: u32) -> Vec<u32> {
        let mut parent: BTreeMap<u32, u32> = BTreeMap::new();
        let mut seen: BTreeSet<u32> = BTreeSet::new();
        let mut q = VecDeque::new();
        seen.insert(start);
        q.push_back(start);

        while let Some(cur) = q.pop_front() {
            if cur == target {
                let mut rev = vec![target];
                let mut p = target;
                while let Some(&prev) = parent.get(&p) {
                    rev.push(prev);
                    p = prev;
                    if p == start {
                        break;
                    }
                }
                rev.reverse();
                return rev;
            }
            for &nxt in graph.neighbors(cur) {
                if !seen.insert(nxt) {
                    continue;
                }
                let Some(node) = graph.node(nxt) else {
                    continue;
                };
                if nxt != target && (node.is_start_node() || node.ascendancy_id.is_some()) {
                    continue;
                }
                parent.insert(nxt, cur);
                q.push_back(nxt);
            }
        }
        panic!("no path found in passive graph from {start} to {target}");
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
    }

    #[test]
    fn f7_c7_eternal_youth_life_recharge_and_disabled_primary_skill_zero_dps() {
        let paths = workspace_paths();
        let graph = shared_graph();

        // A. Eternal Youth (33404) redirects recharge to LifeRecharge and omits EnergyShieldRecharge.
        let shadow_path = paths
            .root
            .join("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
        let mut ey_spec = BuildSpec::from_file(&shadow_path).expect("load shadow fixture");
        let start_node = graph
            .start_node_for_class_name(&ey_spec.character.class)
            .expect("Shadow start node");
        ey_spec.tree.nodes = connect_single_keystone_path(graph, start_node, 33404);
        ey_spec.tree.weapon_set_1.clear();
        ey_spec.tree.weapon_set_2.clear();
        ey_spec.tree.jewels.clear();
        for g in &mut ey_spec.skills {
            for gem in &mut g.gems {
                gem.level = gem.level.min(5);
            }
        }
        sync_tree_attributes(graph, &mut ey_spec);

        let ey_report = run_audit_in_test(&ey_spec, &fast_opts());
        let p4 = ey_report
            .pass4_survivability
            .as_ref()
            .unwrap_or_else(|| {
                panic!(
                    "Eternal Youth spec must complete Pass 4 without missing EnergyShieldRecharge; findings={:?}, legal={:?}",
                    ey_report.findings, ey_report.tree_legality
                )
            });
        assert!(
            p4.recovery.life_recharge > 0.0,
            "expected Eternal Youth to populate LifeRecharge > 0, got {:?}",
            p4.recovery
        );

        // B. Bow primary skill with incompatible Wand -> TotalDPS omitted and CombinedDPS == 0 -> C7 error.
        let mut disabled_spec = clean_act6_warrior_baseline();
        if let Some(wep) = disabled_spec
            .items
            .iter_mut()
            .find(|it| it.slot.as_deref() == Some("Weapon 1"))
        {
            wep.raw = "\
Rarity: RARE
Gale Branch
Withered Wand
+10% to Spell Damage"
                .to_string();
        }
        disabled_spec
            .items
            .retain(|it| it.slot.as_deref() != Some("Weapon 2"));
        disabled_spec.skills.clear();
        disabled_spec.skills.push(make_group(
            "clear_primary",
            true,
            "Bow With Wand",
            vec![1],
            vec![make_gem("Metadata/Items/Gems/SkillGemLightningArrow", 14)],
        ));

        let disabled_report = run_audit_in_test(&disabled_spec, &fast_opts());
        assert!(!disabled_report.passed);
        assert!(
            disabled_report.has_finding_code("PRIMARY_SKILL_DISABLED_OR_ZERO_DPS"),
            "expected PRIMARY_SKILL_DISABLED_OR_ZERO_DPS, got findings: {:?}",
            disabled_report.findings
        );
    }

    #[test]
    fn f7_c8_shadow_passives_and_unresolved_core_mechanics_cannot_pass_verified() {
        let paths = workspace_paths();
        let shadow_path = paths
            .root
            .join("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
        let base_shadow = BuildSpec::from_file(&shadow_path).expect("load shadow fixture");

        // A. Prefixed and unprefixed Shadow passives resolve and detect unparsed lines -> engine_unverified.
        let mut with_shadow_cores = base_shadow.clone();
        with_shadow_cores.meta.core_mechanics = vec![
            "passive:From the Shadows".to_string(),
            "Leave No Trace".to_string(),
            "passive:Assassinate".to_string(),
        ];
        let report_a = run_audit_in_test(&with_shadow_cores, &fast_opts());
        assert!(
            report_a.engine_unverified,
            "expected Shadow core passives with unparsed lines to set engine_unverified=true; checks={:?}",
            report_a.pass1_coverage.as_ref().map(|p| &p.core_mechanics)
        );
        assert!(!report_a.passed);
        assert!(report_a.has_finding_code("CORE_MECHANIC_UNPARSED"));

        // B. Nonexistent / unresolved core mechanic must NEVER pass as verified.
        let mut with_fake_core = base_shadow;
        with_fake_core.meta.core_mechanics = vec![
            "Definitely Nonexistent Keystone Name".to_string(),
            "passive:Assassinate".to_string(),
        ];
        let report_b = run_audit_in_test(&with_fake_core, &fast_opts());
        assert!(!report_b.passed);
        assert!(report_b.engine_unverified);
        assert!(report_b.has_finding_code("CORE_MECHANIC_NOT_IN_BUILD"));
        let p1 = report_b.pass1_coverage.as_ref().expect("pass1 report");
        let fake_chk = p1
            .core_mechanics
            .iter()
            .find(|c| c.declared == "Definitely Nonexistent Keystone Name")
            .expect("unresolved mechanic check recorded");
        assert!(!fake_chk.present_in_build);
        assert!(!fake_chk.fully_parsed);
    }

    #[test]
    fn f7_h15_m10_l3_charm_preflight_earlier_milestone_derivation_and_caps() {
        let paths = workspace_paths();

        // A. Charm 4 returns structured `engine_unverified: true` via audit_spec_with_supervisor.
        let mut four_charms = clean_act6_warrior_baseline();
        for idx in 1..=4 {
            four_charms.items.push(make_item(
                &format!("charm_{idx}"),
                Some(&format!("Charm {idx}")),
                "\
Rarity: MAGIC
Thawing Charm
Lasts 4 Seconds",
            ));
        }
        let charm_report = run_audit_in_test(&four_charms, &fast_opts());
        assert!(!charm_report.passed);
        assert!(charm_report.engine_unverified);
        assert!(charm_report.has_finding_code("ENGINE_LIMIT_CHARMS_OVER_3"));
        assert!(
            charm_report
                .pass1_coverage
                .as_ref()
                .is_some_and(|p| p.engine_unverified && !p.passed)
        );

        // B. L3 shared loader + H15 auto-derivation when `--milestone act6` audits an endgame spec.
        let shadow_path = paths
            .root
            .join("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
        let shadow_str = shadow_path.to_str().expect("utf8 path");
        let (_, _, via_guardrails_loader) =
            load_buildspec_input(shadow_str, Some("act6")).expect("shared loader delegates");
        let canonical =
            poe2lab::buildspec::load_buildspec_input(shadow_str, Some("act6"), Some(&paths))
                .expect("canonical loader");
        assert_eq!(via_guardrails_loader.character, canonical.spec.character);

        let derived_report = run_audit(
            &paths,
            shadow_str,
            &AuditOptions {
                milestone: Some("act6".to_string()),
                ..fast_opts()
            },
            std::time::Duration::from_secs(15),
            std::time::Duration::from_secs(15),
        )
        .expect("run_audit earlier milestone derivation");
        assert_eq!(derived_report.milestone, "act6");
        assert!(derived_report.tree_legality.legal);
        assert!(!derived_report.has_finding_code("MILESTONE_LEVEL_EXCEEDED"));
        assert!(!derived_report.has_finding_code("GEM_LEVEL_EXCEEDS_MILESTONE"));
        assert!(!derived_report.has_finding_code("SUPPORT_COUNT_EXCEEDS_MILESTONE"));

        // C. M10 + H15: Act 6 spec cheating level, gem level, and support count is rejected.
        let mut cheating_act6 = clean_act6_warrior_baseline();
        cheating_act6.character.level = 92;
        if let Some(group) = cheating_act6.skills.first_mut() {
            if let Some(active) = group.gems.first_mut() {
                active.level = 20;
            }
            for support_id in [
                "Metadata/Items/Gems/SupportGemBrutality",
                "Metadata/Items/Gems/SupportGemBrutalityTwo",
                "Metadata/Items/Gems/SupportGemHeavySwing",
                "Metadata/Items/Gems/SupportGemClarity",
            ] {
                group.gems.push(make_gem(support_id, 1));
            }
        }
        let cap_report = run_audit_in_test(&cheating_act6, &fast_opts());
        assert!(!cap_report.passed);
        assert!(cap_report.has_finding_code("MILESTONE_LEVEL_EXCEEDED"));
        assert!(cap_report.has_finding_code("GEM_LEVEL_EXCEEDS_MILESTONE"));
        assert!(cap_report.has_finding_code("SUPPORT_COUNT_EXCEEDS_MILESTONE"));
    }

    #[test]
    fn f7_h5_h6_l2_custom_modifier_blocks_and_duplicate_claims() {
        let mut spec = clean_act6_warrior_baseline();
        spec.custom_modifier_blocks.push(CustomModifierBlock {
            title: "Cheated Damage Block".to_string(),
            enabled: true,
            text: "50% more Damage".to_string(),
        });
        spec.uptime_claims.push(UptimeClaim {
            var: "conditionUsingFlask".to_string(),
            value: ConfigValue::Bool(true),
            uptime: 1.0,
            source: ClaimSource {
                kind: "item".to_string(),
                id: "life_flask".to_string(),
            },
        });
        spec.uptime_claims.push(UptimeClaim {
            var: "conditionUsingFlask".to_string(),
            value: ConfigValue::Bool(true),
            uptime: 0.5,
            source: ClaimSource {
                kind: "item".to_string(),
                id: "mana_flask".to_string(),
            },
        });

        let report = run_audit_in_test(&spec, &fast_opts());
        assert!(!report.passed);
        assert!(report.has_finding_code("CUSTOM_CONFIG_MODS_DISALLOWED"));
        assert!(report.has_finding_code("DUPLICATE_UPTIME_CLAIM"));
    }

    #[test]
    fn f7_c10_m12_pass4_ailment_verification_ci_and_separate_life_es_regen() {
        let paths = workspace_paths();
        let db = open_db();
        let graph = shared_graph();
        let keys = shared_keys();
        let milestones = MilestonesFile::load_from_workspace(&paths).unwrap();
        let guardrails = GuardrailsFile::load_from_workspace(&paths).unwrap();
        let endgame_floors = guardrails
            .get("balanced")
            .unwrap()
            .survivability_for_milestone("endgame")
            .unwrap()
            .clone();

        // Real PoB2 eval on a non-CI build claiming fake ailment answers & ES-only regen masking Life degen.
        let mut spec = clean_act6_warrior_baseline();
        spec.meta.milestone = "endgame".to_string();
        spec.character.level = 92;
        // Add Fireball active skill to try using it as a fake "freeze" ailment answer.
        spec.skills.push(make_group(
            "utility",
            false,
            "Fake Ailment Gem",
            vec![1],
            vec![make_gem("Metadata/Items/Gem/SkillGemFireball", 5)],
        ));
        if let Some(ring1) = spec
            .items
            .iter_mut()
            .find(|it| it.slot.as_deref() == Some("Ring 1"))
        {
            ring1.key = "chaos_ring_cheat".to_string();
            ring1.raw = "\
Rarity: RARE
Viper Loop
Amethyst Ring
+35% to Chaos Resistance"
                .to_string();
        }
        spec.answers = vec![
            AilmentAnswer {
                ailment: "freeze".to_string(),
                kind: "gem".to_string(),
                item: None,
                id: Some("Metadata/Items/Gem/SkillGemFireball".to_string()),
                notes: None,
            },
            AilmentAnswer {
                ailment: "bleed".to_string(),
                kind: "item".to_string(),
                item: Some("chaos_ring_cheat".to_string()),
                id: None,
                notes: None,
            },
            AilmentAnswer {
                ailment: "poison".to_string(),
                kind: "item".to_string(),
                item: Some("chaos_ring_cheat".to_string()),
                id: None,
                notes: None,
            },
        ];

        let milestone_ctx = milestones.get("endgame").unwrap().to_milestone_context();
        let xml = poe2lab::buildspec::buildspec_to_xml(&spec, &milestone_ctx).unwrap();
        let eval_out = {
            let mut sup = shared_supervisor().lock().unwrap();
            sup.load_xml(&xml).unwrap();
            sup.eval(Some(1), Some(1)).unwrap()
        };

        let p4 = run_pass4_survivability(&spec, &endgame_floors, keys, &eval_out, graph, &db)
            .expect("Pass 4 evaluation");
        assert!(!p4.passed);
        for ail in ["freeze", "bleed", "poison"] {
            let check = p4
                .ailment_answers
                .iter()
                .find(|a| a.ailment == ail)
                .unwrap_or_else(|| panic!("missing ailment check for {ail}"));
            assert!(
                !check.answered,
                "expected fake '{ail}' answer to be rejected: {check:?}"
            );
        }
        assert!(
            p4.findings
                .iter()
                .any(|f| f.code == "MISSING_AILMENT_ANSWER")
        );

        // M12 + C10: Naked Chaos Inoculation (Life=1, EnergyShield < 50% elem_max_hit floor)
        // must NOT satisfy stun/freeze thresholds when StunAvoidChance/FreezeAvoidChance < 100.
        let mut naked_ci_eval = eval_out.clone();
        naked_ci_eval
            .outputs
            .insert("Life".to_string(), poe2lab::pob::OutputScalar::Number(1.0));
        naked_ci_eval.outputs.insert(
            "ChaosMaximumHitTaken".to_string(),
            poe2lab::pob::OutputScalar::Number(f64::INFINITY),
        );
        naked_ci_eval.outputs.insert(
            "EnergyShield".to_string(),
            poe2lab::pob::OutputScalar::Number(200.0),
        );
        naked_ci_eval.outputs.insert(
            "StunAvoidChance".to_string(),
            poe2lab::pob::OutputScalar::Number(0.0),
        );
        naked_ci_eval.outputs.insert(
            "StunThreshold".to_string(),
            poe2lab::pob::OutputScalar::Number(100.0),
        );
        let mut ci_floors = endgame_floors.clone();
        ci_floors.required_ailments = vec!["stun".to_string(), "freeze".to_string()];
        let p4_ci =
            run_pass4_survivability(&spec, &ci_floors, keys, &naked_ci_eval, graph, &db).unwrap();
        for ail in ["stun", "freeze"] {
            let check = p4_ci
                .ailment_answers
                .iter()
                .find(|a| a.ailment == ail)
                .expect("ci ailment check");
            assert!(
                !check.answered,
                "naked low-ES CI must NOT auto-satisfy '{ail}': {check:?}"
            );
        }

        // M12: ES recharge only (with zero continuous regen/leech) cannot satisfy recovery plan,
        // and positive ES regen cannot hide negative Life net regen.
        let mut m12_eval = eval_out;
        m12_eval.outputs.insert(
            "LifeRegenRecovery".to_string(),
            poe2lab::pob::OutputScalar::Number(-120.0),
        );
        m12_eval.outputs.insert(
            "EnergyShieldRegenRecovery".to_string(),
            poe2lab::pob::OutputScalar::Number(400.0),
        );
        m12_eval.outputs.insert(
            "LifeLeechRateTotal".to_string(),
            poe2lab::pob::OutputScalar::Number(0.0),
        );
        m12_eval.outputs.insert(
            "EnergyShieldLeechRateTotal".to_string(),
            poe2lab::pob::OutputScalar::Number(0.0),
        );
        m12_eval.outputs.insert(
            "EnergyShield".to_string(),
            poe2lab::pob::OutputScalar::Number(1500.0),
        );
        m12_eval.outputs.insert(
            "EnergyShieldRecharge".to_string(),
            poe2lab::pob::OutputScalar::Number(900.0),
        );
        m12_eval.outputs.insert(
            "LifeFlaskRecovery".to_string(),
            poe2lab::pob::OutputScalar::Number(0.0),
        );
        let p4_regen =
            run_pass4_survivability(&spec, &endgame_floors, keys, &m12_eval, graph, &db).unwrap();
        assert!(
            p4_regen
                .findings
                .iter()
                .any(|f| f.code == "NEGATIVE_NET_REGEN"),
            "expected NEGATIVE_NET_REGEN for Life degen masked by ES regen: {:?}",
            p4_regen.findings
        );

        m12_eval.outputs.insert(
            "LifeRegenRecovery".to_string(),
            poe2lab::pob::OutputScalar::Number(0.0),
        );
        m12_eval.outputs.insert(
            "EnergyShieldRegenRecovery".to_string(),
            poe2lab::pob::OutputScalar::Number(0.0),
        );
        let p4_recharge =
            run_pass4_survivability(&spec, &endgame_floors, keys, &m12_eval, graph, &db).unwrap();
        assert!(
            p4_recharge
                .findings
                .iter()
                .any(|f| f.code == "MISSING_RECOVERY_PLAN"),
            "expected delayed ES recharge alone to fail MISSING_RECOVERY_PLAN: {:?}",
            p4_recharge.findings
        );
    }

    #[test]
    fn f7_h17_m12_pass5_ws_swap_resists_life_cost_and_rejected_mana_multiplier() {
        let paths = workspace_paths();
        let db = open_db();
        let graph = shared_graph();
        let keys = shared_keys();
        let guardrails = GuardrailsFile::load_from_workspace(&paths).unwrap();
        let balanced = guardrails.get("balanced").unwrap();

        // A. WS2 resist collapse (WS1 holds heavy resist shield; WS2 swaps away from it).
        let mut swap_spec = clean_act6_warrior_baseline();
        let existing_wep1_raw = swap_spec
            .items
            .iter()
            .find(|it| it.slot.as_deref() == Some("Weapon 1"))
            .expect("baseline Weapon 1")
            .raw
            .clone();
        for it in &mut swap_spec.items {
            if it.slot.as_deref() != Some("Weapon 2") {
                it.raw = it
                    .raw
                    .lines()
                    .filter(|l| !l.to_ascii_lowercase().contains("resistance"))
                    .collect::<Vec<_>>()
                    .join("\n");
            }
        }
        if let Some(shield) = swap_spec
            .items
            .iter_mut()
            .find(|it| it.slot.as_deref() == Some("Weapon 2"))
        {
            shield.raw.push_str(
                "\n+100% to Fire Resistance\n+100% to Cold Resistance\n+100% to Lightning Resistance\n+60% to Chaos Resistance",
            );
        }
        swap_spec.items.push(make_item(
            "ws2_mace",
            Some("Weapon 1 Swap"),
            &existing_wep1_raw,
        ));
        let swap_report = run_audit_in_test(&swap_spec, &fast_opts());
        assert!(!swap_report.passed);
        assert!(
            swap_report.has_finding_code("SWAP_RESIST_FLOOR_FAILED"),
            "expected SWAP_RESIST_FLOOR_FAILED, got: {:?}",
            swap_report.findings
        );
        assert!(
            swap_report.has_finding_code("SWAP_ELEM_MAX_HIT_DROP_EXCEEDED"),
            "expected SWAP_ELEM_MAX_HIT_DROP_EXCEEDED, got: {:?}",
            swap_report.findings
        );

        // B. Blood Magic (51749) converts cost to LifePerSecondCost -> INSUFFICIENT_LIFE_COST_SUSTAIN.
        let mut bm_spec = clean_act6_warrior_baseline();
        bm_spec.meta.milestone = "endgame".to_string();
        bm_spec.character.level = 92;
        let start = bm_spec.tree.nodes[0];
        let bm_path = connect_single_keystone_path(graph, start, 51749);
        for nid in bm_path {
            if !bm_spec.tree.nodes.contains(&nid) {
                bm_spec.tree.nodes.push(nid);
            }
        }
        sync_tree_attributes(graph, &mut bm_spec);
        bm_spec
            .items
            .retain(|it| !it.raw.contains("Life Regeneration"));
        if let Some(wep1) = bm_spec
            .items
            .iter_mut()
            .find(|it| it.slot.as_deref() == Some("Weapon 1"))
        {
            wep1.raw = "\
Rarity: RARE
Blood Caster
Withered Wand
+180 to Intelligence
25% increased Cast Speed"
                .to_string();
        }
        if let Some(ring1) = bm_spec
            .items
            .iter_mut()
            .find(|it| it.slot.as_deref() == Some("Ring 1"))
        {
            ring1
                .raw
                .push_str("\n+50 to Strength\n+100 to Intelligence");
        }
        if let Some(group1) = bm_spec.skills.first_mut() {
            group1.gems = vec![
                make_gem("Metadata/Items/Gems/SkillGemSpark", 20),
                make_gem("Metadata/Items/Gems/SupportGemAcceleration", 1),
            ];
        }
        let bm_report = run_audit_in_test(&bm_spec, &fast_opts());
        assert!(
            bm_report.has_finding_code("INSUFFICIENT_LIFE_COST_SUSTAIN"),
            "expected INSUFFICIENT_LIFE_COST_SUSTAIN under Blood Magic, got: {:?}",
            bm_report.findings
        );

        // C. M12: `multiplierCurrentManaPercentage` cannot waive INSUFFICIENT_MANA_SUSTAIN.
        let mut fake_mana_spec = clean_act6_warrior_baseline();
        fake_mana_spec.uptime_claims.push(UptimeClaim {
            var: "multiplierCurrentManaPercentage".to_string(),
            value: ConfigValue::Int(100),
            uptime: 1.0,
            source: ClaimSource {
                kind: "passive".to_string(),
                id: start.to_string(),
            },
        });
        let milestones = MilestonesFile::load_from_workspace(&paths).unwrap();
        let ctx = milestones.get("act6").unwrap().to_milestone_context();
        let xml = poe2lab::buildspec::buildspec_to_xml(&fake_mana_spec, &ctx).unwrap();
        let mut ws1_eval = {
            let mut sup = shared_supervisor().lock().unwrap();
            sup.load_xml(&xml).unwrap();
            sup.eval(Some(1), Some(1)).unwrap()
        };
        ws1_eval.outputs.insert(
            "ManaPerSecondCost".to_string(),
            poe2lab::pob::OutputScalar::Number(80.0),
        );
        ws1_eval.outputs.insert(
            "ManaRegenRecovery".to_string(),
            poe2lab::pob::OutputScalar::Number(10.0),
        );
        ws1_eval.outputs.insert(
            "ManaLeechRateTotal".to_string(),
            poe2lab::pob::OutputScalar::Number(0.0),
        );
        let mut ws_evals = BTreeMap::new();
        ws_evals.insert(1u8, ws1_eval);
        let p5 = run_pass5_resources_with_db(&fake_mana_spec, balanced, keys, &ws_evals, Some(&db))
            .unwrap();
        assert!(
            p5.findings
                .iter()
                .any(|f| f.code == "INSUFFICIENT_MANA_SUSTAIN"),
            "expected multiplierCurrentManaPercentage to NOT waive mana sustain: {:?}",
            p5.findings
        );
    }

    #[test]
    fn f7_m12_pass6_db_role_validation_multi_gem_scan_ws2_duration_and_unknown_role() {
        let paths = workspace_paths();
        let db = open_db();
        let keys = shared_keys();
        let guardrails = GuardrailsFile::load_from_workspace(&paths).unwrap();
        let balanced = guardrails.get("balanced").unwrap();

        let mut spec = clean_act6_warrior_baseline();
        spec.skills.push(make_group(
            "triggered",
            false,
            "Fake Triggered Fireball",
            vec![1],
            vec![make_gem("Metadata/Items/Gem/SkillGemFireball", 14)],
        ));
        spec.skills.push(make_group(
            "movement",
            false,
            "Fake Movement Fireball",
            vec![1],
            vec![make_gem("Metadata/Items/Gem/SkillGemFireball", 14)],
        ));
        spec.skills.push(make_group(
            "persistent",
            false,
            "Clarity Support Does Not Exempt Fireball",
            vec![1],
            vec![
                make_gem("Metadata/Items/Gem/SkillGemFireball", 14),
                make_gem("Metadata/Items/Gems/SupportGemClarity", 1),
            ],
        ));
        spec.skills.push(make_group(
            "triggered",
            false,
            "Real Cast on Critical",
            vec![1],
            vec![
                make_gem("Metadata/Items/Gem/SkillGemFireball", 14),
                make_gem("Metadata/Items/Gems/SkillGemCastOnCritical", 14),
            ],
        ));
        spec.skills.push(make_group(
            "custom_mystery_role",
            false,
            "Unknown Role",
            vec![1],
            vec![make_gem("Metadata/Items/Gem/SkillGemFireball", 14)],
        ));

        let p6 = run_pass6_playability(&spec, balanced, keys, &BTreeMap::new(), &db).unwrap();
        assert!(!p6.passed);
        assert!(p6.findings.iter().any(|f| f.code == "UNKNOWN_SKILL_ROLE"));
        let unverified_count = p6
            .findings
            .iter()
            .filter(|f| f.code == "UNVERIFIED_EXEMPT_SKILL_ROLE")
            .count();
        assert_eq!(
            unverified_count, 3,
            "expected exactly 3 fake exempt roles rejected (not Real Cast on Critical): {:?}",
            p6.findings
        );
        let real_coc = p6
            .skills
            .iter()
            .find(|s| s.label == "Real Cast on Critical")
            .expect("CoC entry");
        assert_eq!(real_coc.classification, "persistent_or_passive");
        assert!(!real_coc.counts_as_active_combat);

        // B. Maintenance group bound to WS2 evaluates Duration on `group.sets[0]` (= 2) in audit_spec_with_supervisor.
        let mut ws2_maint = clean_act6_warrior_baseline();
        ws2_maint.items.push(make_item(
            "ws2_wand",
            Some("Weapon 1 Swap"),
            "\
Rarity: RARE
Swap Wand
Withered Wand
+10% to Spell Damage
+80 to Intelligence",
        ));
        ws2_maint.skills.push(make_group(
            "maintenance_buff",
            false,
            "WS2 Spark Maintenance",
            vec![2],
            vec![make_gem("Metadata/Items/Gems/SkillGemSpark", 1)],
        ));
        let report_ws2 = run_audit_in_test(&ws2_maint, &fast_opts());
        let ws2_p6 = report_ws2.pass6_playability.as_ref().expect("pass6 report");
        let entry = ws2_p6
            .skills
            .iter()
            .find(|s| s.label == "WS2 Spark Maintenance")
            .expect("WS2 Spark Maintenance entry");
        assert!(
            entry.maintenance_loop_secs.is_some_and(|d| d > 0.0),
            "expected WS2 maintenance group Duration to be evaluated on WS2: {entry:?}"
        );
    }

    #[test]
    fn m7_bug1_ci_life_cost_fatal_unconditional_in_pass5() {
        let paths = workspace_paths();
        let db = open_db();
        let keys = shared_keys();
        let milestones = MilestonesFile::load_from_workspace(&paths).unwrap();
        let guardrails = GuardrailsFile::load_from_workspace(&paths).unwrap();
        let balanced = guardrails.get("balanced").unwrap();

        let mut spec = clean_act6_warrior_baseline();
        // Add a valid high-uptime life sustain claim (`flask:flask-life`): CI must STILL fail unconditionally!
        spec.uptime_claims.push(UptimeClaim {
            var: "conditionFullLife".to_string(),
            value: ConfigValue::Bool(true),
            uptime: 1.0,
            source: ClaimSource {
                kind: "flask".to_string(),
                id: "flask:flask-life".to_string(),
            },
        });
        let ctx = milestones.get("act6").unwrap().to_milestone_context();
        let xml = buildspec_to_xml(&spec, &ctx).unwrap();
        let base_eval = {
            let mut sup = shared_supervisor().lock().unwrap();
            sup.load_xml(&xml).unwrap();
            sup.eval(Some(1), Some(1)).unwrap()
        };

        let mut ci_eval = base_eval.clone();
        ci_eval
            .outputs
            .insert("Life".to_string(), OutputScalar::Number(1.0));
        ci_eval.outputs.insert(
            "ChaosMaximumHitTaken".to_string(),
            OutputScalar::Number(f64::INFINITY),
        );
        ci_eval
            .outputs
            .insert("EnergyShield".to_string(), OutputScalar::Number(8000.0));
        ci_eval
            .outputs
            .insert("LifePerSecondCost".to_string(), OutputScalar::Number(12.0));
        ci_eval
            .outputs
            .insert("LifeRegenRecovery".to_string(), OutputScalar::Number(100.0));
        ci_eval
            .outputs
            .insert("LifeLeechRateTotal".to_string(), OutputScalar::Number(50.0));

        let mut ws_evals = BTreeMap::new();
        ws_evals.insert(1u8, ci_eval.clone());

        let p5 = run_pass5_resources_with_db(&spec, balanced, keys, &ws_evals, Some(&db)).unwrap();
        assert!(!p5.passed, "CI + LifePerSecondCost > 0 must fail Pass 5");
        assert!(
            !p5.weapon_sets[0].life_sustain_covered,
            "life_sustain_covered must be false on CI with LifePerSecondCost > 0"
        );
        assert!(
            p5.findings.iter().any(|f| f.code == "CI_LIFE_COST_FATAL"),
            "expected CI_LIFE_COST_FATAL, got: {:?}",
            p5.findings
        );

        // Unconditional even if profile disables require_mana_sustain!
        let mut relaxed_sustain = balanced.clone();
        relaxed_sustain.resources.require_mana_sustain = false;
        let p5_uncond =
            run_pass5_resources_with_db(&spec, &relaxed_sustain, keys, &ws_evals, Some(&db))
                .unwrap();
        assert!(!p5_uncond.passed);
        assert!(
            p5_uncond
                .findings
                .iter()
                .any(|f| f.code == "CI_LIFE_COST_FATAL"),
            "CI_LIFE_COST_FATAL must fire unconditionally: {:?}",
            p5_uncond.findings
        );

        // Zero LifePerSecondCost on CI must NOT trigger CI_LIFE_COST_FATAL.
        ci_eval
            .outputs
            .insert("LifePerSecondCost".to_string(), OutputScalar::Number(0.0));
        ws_evals.insert(1u8, ci_eval);
        let p5_ok =
            run_pass5_resources_with_db(&spec, balanced, keys, &ws_evals, Some(&db)).unwrap();
        assert!(
            !p5_ok
                .findings
                .iter()
                .any(|f| f.code == "CI_LIFE_COST_FATAL"),
            "CI with LifePerSecondCost == 0 must not trigger CI_LIFE_COST_FATAL: {:?}",
            p5_ok.findings
        );
    }

    #[test]
    fn m7_bug3_pass2_accepts_canonical_entity_prefixes_and_rejects_invalid() {
        let paths = workspace_paths();
        let db = open_db();
        let graph = shared_graph();
        let milestones = MilestonesFile::load_from_workspace(&paths).unwrap();
        let guardrails = GuardrailsFile::load_from_workspace(&paths).unwrap();
        let act6 = milestones.get("act6").unwrap();
        let act6_ctx = act6.to_milestone_context();
        let balanced = guardrails.get("balanced").unwrap();

        // 1. Canonical `<kind>:<id>` and bare IDs for passive, gem, support, item, flask, charm.
        let mut valid_spec = clean_act6_warrior_baseline();
        valid_spec
            .items
            .iter_mut()
            .find(|i| i.key == "flask-life")
            .unwrap()
            .active = true;
        valid_spec.uptime_claims = vec![
            UptimeClaim {
                var: "conditionEnemyShocked".to_string(),
                value: ConfigValue::Bool(true),
                uptime: 0.9,
                source: ClaimSource {
                    kind: "passive".to_string(),
                    id: "passive:7721".to_string(),
                },
            },
            UptimeClaim {
                var: "conditionEnemyChilled".to_string(),
                value: ConfigValue::Bool(true),
                uptime: 0.9,
                source: ClaimSource {
                    kind: "passive".to_string(),
                    id: "32416".to_string(),
                },
            },
            UptimeClaim {
                var: "conditionEnemyIgnited".to_string(),
                value: ConfigValue::Bool(true),
                uptime: 0.9,
                source: ClaimSource {
                    kind: "notable".to_string(),
                    id: "Notable:Relentless".to_string(),
                },
            },
            UptimeClaim {
                var: "conditionMoving".to_string(),
                value: ConfigValue::Bool(true),
                uptime: 0.9,
                source: ClaimSource {
                    kind: "gem".to_string(),
                    id: "gem:Metadata/Items/Gem/SkillGemPlayerDefault1HMace".to_string(),
                },
            },
            UptimeClaim {
                var: "conditionFullMana".to_string(),
                value: ConfigValue::Bool(true),
                uptime: 0.9,
                source: ClaimSource {
                    kind: "support".to_string(),
                    id: "support:Heavy Swing".to_string(),
                },
            },
            UptimeClaim {
                var: "conditionLowMana".to_string(),
                value: ConfigValue::Bool(true),
                uptime: 0.9,
                source: ClaimSource {
                    kind: "item".to_string(),
                    id: "item:mace-1".to_string(),
                },
            },
            UptimeClaim {
                var: "conditionHaveEnergyShield".to_string(),
                value: ConfigValue::Bool(true),
                uptime: 0.9,
                source: ClaimSource {
                    kind: "charm".to_string(),
                    id: "charm:charm-freeze".to_string(),
                },
            },
            UptimeClaim {
                var: "conditionFullLife".to_string(),
                value: ConfigValue::Bool(true),
                uptime: 0.9,
                source: ClaimSource {
                    kind: "flask".to_string(),
                    id: "flask:flask-life".to_string(),
                },
            },
        ];

        let loaded = {
            let mut sup = shared_supervisor().lock().unwrap();
            let xml = buildspec_to_xml(&valid_spec, &act6_ctx).unwrap();
            sup.load_xml(&xml).unwrap()
        };
        let p2_ok = run_pass2_config(
            &valid_spec,
            act6,
            balanced,
            &loaded.applied_state,
            graph,
            &db,
        )
        .unwrap();
        assert!(
            p2_ok.report.passed,
            "canonical <kind>:<id> and bare claim sources must pass Pass 2: {:?}",
            p2_ok.report.findings
        );
        assert!(
            p2_ok.report.claims.iter().all(|c| c.source_verified),
            "every canonical and bare claim must be source_verified: {:?}",
            p2_ok.report.claims
        );
        assert!(
            p2_ok.report.unclaimed_flask_or_charm_slots.is_empty(),
            "flask:flask-life canonical claim must match active Flask 1: {:?}",
            p2_ok.report.unclaimed_flask_or_charm_slots
        );

        // 2. Unallocated, double-prefixed, cross-kind, empty-after-prefix, missing gem/item rejected.
        let mut bad_spec = clean_act6_warrior_baseline();
        bad_spec.uptime_claims = vec![
            UptimeClaim {
                var: "badUnallocated".to_string(),
                value: ConfigValue::Bool(true),
                uptime: 0.9,
                source: ClaimSource {
                    kind: "passive".to_string(),
                    id: "passive:56349".to_string(),
                },
            },
            UptimeClaim {
                var: "badDoublePrefix".to_string(),
                value: ConfigValue::Bool(true),
                uptime: 0.9,
                source: ClaimSource {
                    kind: "passive".to_string(),
                    id: "passive:passive:7721".to_string(),
                },
            },
            UptimeClaim {
                var: "badCrossKind".to_string(),
                value: ConfigValue::Bool(true),
                uptime: 0.9,
                source: ClaimSource {
                    kind: "passive".to_string(),
                    id: "gem:7721".to_string(),
                },
            },
            UptimeClaim {
                var: "badEmptyRest".to_string(),
                value: ConfigValue::Bool(true),
                uptime: 0.9,
                source: ClaimSource {
                    kind: "passive".to_string(),
                    id: "passive:".to_string(),
                },
            },
            UptimeClaim {
                var: "badMissingGem".to_string(),
                value: ConfigValue::Bool(true),
                uptime: 0.9,
                source: ClaimSource {
                    kind: "gem".to_string(),
                    id: "gem:Metadata/Items/Gems/SkillGemSpark".to_string(),
                },
            },
            UptimeClaim {
                var: "badMissingItem".to_string(),
                value: ConfigValue::Bool(true),
                uptime: 0.9,
                source: ClaimSource {
                    kind: "unique".to_string(),
                    id: "unique:Headhunter".to_string(),
                },
            },
        ];
        let p2_bad =
            run_pass2_config(&bad_spec, act6, balanced, &loaded.applied_state, graph, &db).unwrap();
        assert!(!p2_bad.report.passed);
        assert!(
            p2_bad.report.claims.iter().all(|c| !c.source_verified),
            "all invalid claim sources must remain rejected: {:?}",
            p2_bad.report.claims
        );
        let invalid_count = p2_bad
            .report
            .findings
            .iter()
            .filter(|f| f.code == "INVALID_CLAIM_SOURCE")
            .count();
        assert_eq!(invalid_count, 6);
    }

    #[test]
    fn m7_bug4_staged_channel_dps_inflation_diagnostic() {
        let paths = workspace_paths();
        let db = open_db();
        let graph = shared_graph();
        let keys = shared_keys();
        let milestones = MilestonesFile::load_from_workspace(&paths).unwrap();
        let guardrails = GuardrailsFile::load_from_workspace(&paths).unwrap();
        let starter_profiles = StarterGearProfileFile::load_from_workspace(&paths).unwrap();

        // 1. Deterministic unit tests on Flameblast 10-stage fixture vs 1-stage vs non-channeled.
        let diag = detect_staged_channel_dps_inflation(
            Some(0.96899224806202),
            Some(10.32),
            Some(142024.43),
            Some(1465692.1176),
            Some(1465692.1176),
        )
        .expect("10-stage Flameblast fixture must trigger inflation detector");
        assert!((diag.effective_channel_dps - 146569.21176).abs() < 1.0);
        assert!((diag.inflation_factor - 10.0).abs() < 0.01);

        assert!(
            detect_staged_channel_dps_inflation(
                Some(1.0 / 10.32),
                Some(10.32),
                Some(14202.443),
                Some(146569.21),
                Some(146569.21),
            )
            .is_none(),
            "1-stage channel (ChannelTime == 1/Speed) must not trigger inflation warning"
        );
        assert!(
            detect_staged_channel_dps_inflation(
                None,
                Some(3.5),
                Some(10000.0),
                Some(35000.0),
                Some(35000.0),
            )
            .is_none(),
            "non-channeled spell without ChannelTime must not trigger"
        );

        let mut synthetic_eval = EvalOutput {
            state_id: 1,
            weapon_set: 1,
            main_socket_group: 1,
            outputs: BTreeMap::new(),
            non_finite_outputs: BTreeMap::new(),
            skill_dps: Vec::new(),
            minion_outputs: None,
            warnings: Vec::new(),
            coverage: Default::default(),
        };
        for (k, v) in [
            ("FullDPS", 1465692.1176),
            ("CombinedDPS", 142024.43),
            ("TotalDPS", 1465692.1176),
            ("TotalDotDPS", 0.0),
            ("AverageDamage", 142024.43),
            ("Speed", 10.32),
            ("ChannelTime", 0.96899224806202),
            ("TotalEHP", 20000.0),
            ("Life", 1.0),
            ("EnergyShield", 8000.0),
            ("PhysicalMaximumHitTaken", 8000.0),
            ("FireMaximumHitTaken", 30000.0),
            ("ColdMaximumHitTaken", 30000.0),
            ("LightningMaximumHitTaken", 30000.0),
            ("ChaosMaximumHitTaken", f64::INFINITY),
            ("SpiritUnreserved", 100.0),
            ("ManaUnreserved", 1000.0),
        ] {
            synthetic_eval
                .outputs
                .insert(k.to_string(), OutputScalar::Number(v));
        }
        assert!(detect_staged_channel_dps_from_eval(&synthetic_eval).is_some());
        let summary = EvalMetricsSummary::extract(keys, &synthetic_eval).unwrap();
        assert_eq!(summary.full_dps, 1465692.1176);
        assert_eq!(summary.total_dps, 1465692.1176);
        assert!(
            summary
                .effective_channel_dps
                .is_some_and(|v| (v - 146569.21176).abs() < 1.0),
            "expected effective_channel_dps ~146569.2, got {:?}",
            summary.effective_channel_dps
        );

        // 2. Live PoB2 integration test: 10-stage Flameblast vs Fireball & Arc.
        let mut fb_spec = clean_act6_warrior_baseline();
        fb_spec.meta.milestone = "endgame".to_string();
        fb_spec.character.class = "Witch".to_string();
        fb_spec.character.level = 92;
        fb_spec.tree.nodes = vec![44871, 56216, 9485];
        fb_spec.tree.attributes = Default::default();
        fb_spec.tree.required = Vec::new();
        for &nid in &fb_spec.tree.nodes {
            if graph.node(nid).is_some_and(|n| n.is_generic_attribute) {
                fb_spec.tree.attributes.int.push(nid);
            }
        }
        fb_spec
            .items
            .retain(|it| !matches!(it.slot.as_deref(), Some("Weapon 1" | "Weapon 2")));
        fb_spec.items.push(make_item(
            "wand-1",
            Some("Weapon 1"),
            "Rarity: RARE\nSolar Spire\nDueling Wand\nQuality: 20\nImplicits: 0\n80% increased Spell Damage\n+3 to Level of all Fire Spell Skills\n20% increased Cast Speed\n+120 to Intelligence\n",
        ));
        fb_spec.items.push(make_item(
            "focus-1",
            Some("Weapon 2"),
            "Rarity: RARE\nAegis Mirror\nTasalian Focus\nQuality: 20\nImplicits: 0\n+60 to maximum Energy Shield\n60% increased Spell Damage\n+80 to Intelligence\n",
        ));

        let mut flameblast_gem = make_gem("Metadata/Items/Gems/SkillGemFlameblast", 20);
        flameblast_gem.skill_stage_count = Some(10);
        fb_spec.skills = vec![make_group(
            "boss",
            true,
            "Flameblast 10-Stage",
            vec![1],
            vec![flameblast_gem],
        )];

        let endgame_ctx = milestones.get("endgame").unwrap().to_milestone_context();
        let fb_xml = buildspec_to_xml(&fb_spec, &endgame_ctx).unwrap();

        let (eval_rep, audit_rep) = {
            let mut sup = shared_supervisor().lock().unwrap();
            let ev = evaluate_with_supervisor(&paths, &mut sup, &fb_xml, &EvalOptions::default())
                .expect("eval 10-stage Flameblast");
            let au = audit_spec_with_supervisor(
                &paths,
                &mut sup,
                graph,
                &db,
                keys,
                &milestones,
                &guardrails,
                &starter_profiles,
                "flameblast_test.toml".to_string(),
                InputFormat::BuildSpecToml,
                &fb_spec,
                &fast_opts(),
            )
            .expect("audit 10-stage Flameblast");
            (ev, au)
        };

        let raw_total = eval_rep.get_f64("TotalDPS").unwrap();
        let raw_full = eval_rep.get_f64("FullDPS").unwrap();
        let avg_dmg = eval_rep.get_f64("AverageDamage").unwrap();
        let ch_time = eval_rep.get_f64("ChannelTime").unwrap();
        let expected_eff = avg_dmg / ch_time;

        assert!(
            raw_full > expected_eff * 5.0,
            "expected ~10x raw FullDPS={raw_full} vs effective={expected_eff}"
        );
        assert!(
            eval_rep
                .effective_channel_dps
                .is_some_and(|v| ((v - expected_eff).abs() / expected_eff) < 1e-6),
            "EvalReport.effective_channel_dps mismatch: {:?} vs expected {expected_eff}",
            eval_rep.effective_channel_dps
        );
        assert!(
            eval_rep
                .warnings
                .iter()
                .any(|w| w.contains("STAGED_CHANNEL_DPS_INFLATED")),
            "expected STAGED_CHANNEL_DPS_INFLATED warning in EvalReport.warnings: {:?}",
            eval_rep.warnings
        );
        let headline = audit_rep.headline_metrics.as_ref().unwrap();
        assert_eq!(
            headline.full_dps, raw_full,
            "raw PoB2 FullDPS parity must stay untouched"
        );
        assert_eq!(
            headline.total_dps, raw_total,
            "raw PoB2 TotalDPS parity must stay untouched"
        );
        assert!(
            headline
                .effective_channel_dps
                .is_some_and(|v| ((v - expected_eff).abs() / expected_eff) < 1e-6)
        );
        let warning_finding = audit_rep
            .findings
            .iter()
            .find(|f| f.code == "STAGED_CHANNEL_DPS_INFLATED")
            .expect("expected STAGED_CHANNEL_DPS_INFLATED AuditFinding");
        assert_eq!(warning_finding.severity, FindingSeverity::Warning);
        assert_eq!(warning_finding.pass, 2);

        // Non-channeled spells (`Fireball`, `Arc`) must NOT trigger STAGED_CHANNEL_DPS_INFLATED.
        for (label, gem_id) in [
            ("Fireball", "Metadata/Items/Gem/SkillGemFireball"),
            ("Arc", "Metadata/Items/Gems/SkillGemArc"),
        ] {
            let mut normal_spec = fb_spec.clone();
            normal_spec.skills = vec![make_group(
                "boss",
                true,
                label,
                vec![1],
                vec![make_gem(gem_id, 20)],
            )];
            let normal_xml = buildspec_to_xml(&normal_spec, &endgame_ctx).unwrap();
            let mut sup = shared_supervisor().lock().unwrap();
            let ev =
                evaluate_with_supervisor(&paths, &mut sup, &normal_xml, &EvalOptions::default())
                    .unwrap();
            assert!(
                ev.effective_channel_dps.is_none(),
                "{label} must not populate effective_channel_dps: {:?}",
                ev.effective_channel_dps
            );
            assert!(
                !ev.warnings
                    .iter()
                    .any(|w| w.contains("STAGED_CHANNEL_DPS_INFLATED")),
                "{label} must not emit STAGED_CHANNEL_DPS_INFLATED warning: {:?}",
                ev.warnings
            );
            let raw_eval = sup.eval(Some(1), Some(1)).unwrap();
            let p4 = run_pass4_survivability(
                &normal_spec,
                guardrails
                    .get("balanced")
                    .unwrap()
                    .survivability_for_milestone("endgame")
                    .unwrap(),
                keys,
                &raw_eval,
                graph,
                &db,
            )
            .unwrap();
            assert!(
                !p4.findings
                    .iter()
                    .any(|f| f.code == "STAGED_CHANNEL_DPS_INFLATED"),
                "{label} Pass 4 must not emit STAGED_CHANNEL_DPS_INFLATED: {:?}",
                p4.findings
            );
        }
    }
}

#[test]
fn guardrails_derive_milestone_variant_with_db_export_index_caps_tree_and_gems() {
    let paths = workspace_paths();
    let graph = shared_graph();
    let db = open_db();
    let index = poe2lab::db::ExportIndex::load(&db).expect("load ExportIndex from db");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails");
    let starters = StarterGearProfileFile::load_from_workspace(&paths).expect("load starter gear");

    assert_eq!(
        poe2lab::guardrails::CANONICAL_MILESTONES.first(),
        Some(&"act1")
    );
    assert_eq!(
        poe2lab::guardrails::CANONICAL_MILESTONES.last(),
        Some(&"endgame")
    );
    assert!(
        index
            .resolve_gem("Metadata/Items/Gems/SupportGemHeavySwing")
            .is_some_and(|g| g.is_support)
    );
    assert!(
        index
            .resolve_base("MAGIC", "Bubbling Ultimate Life Flask of the Brewer")
            .is_some()
    );

    let mut base = clean_act6_warrior_baseline();
    for sup_id in [
        "Metadata/Items/Gems/SupportGemBrutality",
        "Metadata/Items/Gems/SupportGemAcceleration",
    ] {
        base.skills[0].gems.push(GemSpec {
            id: sup_id.to_string(),
            level: 1,
            quality: 0,
            enabled: true,
            ..Default::default()
        });
    }

    let act1 = milestones.get("act1").expect("act1 milestone");
    let balanced = guardrails.get("balanced").expect("balanced profile");
    let staged = poe2lab::guardrails::derive_milestone_variant(
        &base, None, act1, balanced, &starters, graph, &index, &db, true, 0,
    )
    .expect("derive act1 milestone variant");

    assert_eq!(
        staged.source,
        poe2lab::guardrails::MilestoneVariantSource::DerivedPrefix
    );
    assert!(
        staged.tree_validation.legal,
        "derived act1 tree must be legal: {:?}",
        staged.tree_validation.violations
    );
    assert_eq!(staged.level, act1.level);
    assert!(staged.spec.tree.nodes.len() < base.tree.nodes.len());
    assert!(
        staged
            .spec
            .skills
            .iter()
            .flat_map(|g| g.gems.iter())
            .all(|gem| gem.level <= act1.max_gem_level)
    );
    let act1_supports = staged.spec.skills[0]
        .gems
        .iter()
        .filter(|g| g.enabled && index.resolve_gem(&g.id).is_some_and(|rec| rec.is_support))
        .count();
    assert!(
        act1_supports <= act1.max_support_gems as usize,
        "expected <= {} supports for act1, got {act1_supports}",
        act1.max_support_gems
    );
}
