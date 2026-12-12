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
            weapon_set_1: Vec::new(),
            weapon_set_2: Vec::new(),
            weapon_set_3: Vec::new(),
            attributes: AttributeOverrides {
                str: str_attrs,
                dex: Vec::new(),
                int: Vec::new(),
            },
            variants: BTreeMap::new(),
            jewels: BTreeMap::new(),
            required: vec![7721, 32416],
            mastery_effects: BTreeMap::new(),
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
                        variant_id: None,
                        count: None,
                        skill_part: None,
                        skill_stage_count: None,
                        note: None,
                    },
                    GemSpec {
                        id: "Metadata/Items/Gems/SupportGemHeavySwing".to_string(),
                        level: 1,
                        quality: 0,
                        enabled: true,
                        variant_id: None,
                        count: None,
                        skill_part: None,
                        skill_stage_count: None,
                        note: None,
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
                    variant_id: None,
                    count: None,
                    skill_part: None,
                    skill_stage_count: None,
                    note: None,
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
    assert_eq!(milestones.get("early-maps").unwrap().resistance_penalty, -60);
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
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap();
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
        assert_eq!(j.mod_ids.len(), 4, "benchmark jewel {key} should have 4 mods");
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
        keys.require_f64(&eval_endgame, "MissingFireResist").unwrap() > 0.0,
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
    let es_ring = "Rarity: RARE\nES Probe\nGold Ring\nImplicits: 0\n+1000 to maximum Energy Shield\n";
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
        !p4_ci.findings.iter().any(|f| f.code == "UNCAPPED_CHAOS_RESIST" || f.code == "BELOW_CHAOS_MAX_HIT_FLOOR"),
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
    let expected_poe2_phys_mh =
        (10.0 * base_life + (100.0 * base_life * base_life + 40.0 * armour_val * base_life).sqrt())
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
    assert!(p2.burst_only_vars.contains(&"conditionEnemyShocked".to_string()));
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
                variant_id: None,
                count: None,
                skill_part: None,
                skill_stage_count: None,
                note: None,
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
            variant_id: None,
            count: None,
            skill_part: None,
            skill_stage_count: None,
            note: None,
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
        raw: "Rarity: RARE\nSwap Stick\nBrigand Mace\nImplicits: 0\n50% increased Physical Damage\n"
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
                variant_id: None,
                count: None,
                skill_part: None,
                skill_stage_count: None,
                note: None,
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
            variant_id: None,
            count: None,
            skill_part: None,
            skill_stage_count: None,
            note: None,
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
    unparsed_core.items.iter_mut().find(|i| i.key == "ring-1").unwrap().raw = r#"Rarity: RARE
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
    // Note: Charm 4 is not a PoB2 slot so PoB2 would flag it unequipped; verify Pass 1 directly
    // catches >3 charms via `run_pass1_coverage`!
    let db = open_db();
    let p1 = poe2lab::guardrails::run_pass1_coverage(
        &four_charms,
        &Default::default(),
        shared_graph(),
        &db,
    )
    .expect("pass1 >3 charms");
    assert!(!p1.passed);
    assert!(p1.engine_unverified);
    assert!(
        p1.findings
            .iter()
            .any(|f| f.code == "ENGINE_LIMIT_CHARMS_OVER_3"),
        "expected ENGINE_LIMIT_CHARMS_OVER_3, got {:?}",
        p1.findings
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
    let json: JsonValue =
        serde_json::from_slice(&out.stdout).expect("parse audit --json output");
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
                variant_id: None,
                count: None,
                skill_part: None,
                skill_stage_count: None,
                note: None,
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
    assert_eq!(json_rel["pass6_playability"]["passed"], JsonValue::Bool(false));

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
