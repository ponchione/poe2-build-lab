mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use common::{
    load_fixture_spec, open_db, shared_graph, shared_guardrails, shared_keys, shared_milestones,
    shared_starter_profiles, shared_supervisor, workspace_paths,
};
use poe2lab::buildspec::{
    BuildSpec, ClaimSource, ConfigValue as SpecConfigValue, GemSpec, ItemSpec, SkillGroup,
    UptimeClaim,
};
use poe2lab::db::{IndexDb, default_db_path};
use poe2lab::guardrails::{FindingSeverity, generate_starter_build, run_pass3_starter_gear};
use serde_json::Value as JsonValue;
use tempfile::tempdir;

fn load_shadow_fixture() -> BuildSpec {
    load_fixture_spec("regress/shadow_infiltrator_endgame.toml")
}

fn load_mod_types_map(db: &IndexDb) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut stmt = db
        .connection()
        .prepare("SELECT id, json FROM entities WHERE kind = 'mod' AND scope = 'Item'")
        .unwrap();
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .unwrap();
    for row in rows {
        let (id, json_str) = row.unwrap();
        let val: JsonValue = serde_json::from_str(&json_str).unwrap();
        let mt = val
            .get("mod_type")
            .and_then(JsonValue::as_str)
            .unwrap_or("Prefix")
            .to_string();
        out.insert(id, mt);
    }
    out
}

fn load_base_type_and_sub(db: &IndexDb, base_name: &str) -> (String, Option<String>) {
    let json_str: String = db
        .connection()
        .query_row(
            "SELECT json FROM entities WHERE kind = 'base' AND LOWER(name) = LOWER(?1) LIMIT 1",
            [base_name],
            |r| r.get(0),
        )
        .unwrap_or_else(|e| panic!("missing base '{base_name}' in poe2.db: {e}"));
    let val: JsonValue = serde_json::from_str(&json_str).unwrap();
    let item_type = val
        .get("type")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    let sub_type = val
        .get("sub_type")
        .and_then(JsonValue::as_str)
        .map(ToString::to_string);
    (item_type, sub_type)
}

fn has_unparsed_base_implicit(db: &IndexDb, base_name: &str) -> bool {
    let json_str: String = db
        .connection()
        .query_row(
            "SELECT json FROM entities WHERE kind = 'base' AND LOWER(name) = LOWER(?1) AND json_extract(json, '$.hidden') = 0 LIMIT 1",
            [base_name],
            |r| r.get(0),
        )
        .unwrap_or_else(|e| panic!("missing non-hidden base '{base_name}' in poe2.db: {e}"));
    let val: JsonValue = serde_json::from_str(&json_str).unwrap();
    val.get("coverage_lines")
        .and_then(JsonValue::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .any(|c| c.get("status").and_then(JsonValue::as_str) != Some("full"))
        })
}

// ============================================================================
// C9: Quarterstaff (Warstaff) -> weapon_attack + clean base selection
// ============================================================================

#[test]
fn c9_quarterstaff_warstaff_routes_to_weapon_attack_and_picks_clean_base() {
    let db = open_db();
    let milestones = shared_milestones();
    let guardrails = shared_guardrails();
    let starter = shared_starter_profiles();

    // Use defensive priorities so weapon crafting depends on fallback_category_for_base!
    let mut spec = load_shadow_fixture();
    spec.meta.milestone = "early-maps".to_string();
    spec.starter_gear.priorities = vec![
        "maximum life".to_string(),
        "elemental resistances".to_string(),
    ];
    // Replace Weapon 1 with an unparsed Warstaff (Smooth Quarterstaff, req_level 49)
    // and Weapon 1 Swap with an over-level unparsed Warstaff (Dreaming Quarterstaff, req_level 78 > 75).
    spec.items.retain(|it| {
        !matches!(
            it.slot.as_deref(),
            Some("Weapon 2" | "Weapon 1 Swap" | "Weapon 2 Swap")
        )
    });
    let w1 = spec
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Weapon 1"))
        .unwrap();
    w1.raw = r#"Rarity: RARE
Tempest Stick
Smooth Quarterstaff
Implicits: 1
50% increased Broken Stance Magnitude
120% increased Physical Damage
"#
    .to_string();
    spec.items.push(ItemSpec {
        key: "qstaff-ws2".to_string(),
        slot: Some("Weapon 1 Swap".to_string()),
        raw: r#"Rarity: RARE
Dream Stick
Dreaming Quarterstaff
Implicits: 1
50% increased Broken Stance Magnitude
120% increased Physical Damage
"#
        .to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
        mod_ranges: Default::default(),
    });
    // Use Ice Strike (Quarterstaff melee attack) so PoB2 computes real attack DPS.
    spec.tree.weapon_set_1.clear();
    spec.tree.weapon_set_2.clear();
    spec.skills = vec![SkillGroup {
        role: "clear_primary".to_string(),
        enabled: true,
        sets: vec![1, 2],
        full_dps: true,
        label: Some("Ice Strike".to_string()),
        slot: None,
        source: None,
        group_count: None,
        main_active_skill: 1,
        gems: vec![GemSpec {
            id: "Metadata/Items/Gems/SkillGemIceStrike".to_string(),
            level: 18,
            quality: 0,
            enabled: true,
            ..Default::default()
        }],
    }];

    let generated = generate_starter_build(
        &spec,
        milestones.get("early-maps").unwrap(),
        guardrails.get("balanced").unwrap(),
        starter,
        &db,
    )
    .expect("generate starter build for Quarterstaff");

    for slot in ["Weapon 1", "Weapon 1 Swap"] {
        let g = generated
            .generated_items
            .iter()
            .find(|it| it.slot.as_deref() == Some(slot))
            .unwrap_or_else(|| panic!("missing generated item for {slot}"));
        let (itype, sub) = load_base_type_and_sub(&db, &g.base_name);
        assert_eq!(itype, "Staff", "{slot} should stay Staff type");
        assert_eq!(
            sub.as_deref(),
            Some("Warstaff"),
            "{slot} must remain Warstaff sub_type (never caster Staff)"
        );
        assert!(
            !has_unparsed_base_implicit(&db, &g.base_name),
            "{slot} selected '{}' which still has an unparsed implicit when clean Warstaff bases exist",
            g.base_name
        );
        assert_eq!(
            g.base_name, "Skullcrusher Quarterstaff",
            "{slot} at early-maps (ilvl 75) should pick clean lvl-75 Skullcrusher Quarterstaff"
        );
        assert!(
            g.mod_ids.iter().any(|id| id.contains("PhysicalDamage")),
            "{slot} Warstaff must roll weapon_attack PhysicalDamage mods, got {:?} ({:?})",
            g.mod_ids,
            g.mod_lines
        );
        assert!(
            g.mod_ids.iter().any(|id| id.contains("AttackSpeed")),
            "{slot} Warstaff must roll weapon_attack AttackSpeed mod, got {:?}",
            g.mod_ids
        );
        assert!(
            !g.mod_ids
                .iter()
                .any(|id| id.contains("MoreSpellDamage") || id.contains("CastSpeed")),
            "{slot} Warstaff must NOT route to weapon_spell mods: {:?}",
            g.mod_ids
        );
    }

    // Live PoB2 verification via run_pass3_starter_gear.
    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let report = run_pass3_starter_gear(
        &spec,
        milestones.get("early-maps").unwrap(),
        guardrails.get("balanced").unwrap(),
        starter,
        shared_keys(),
        shared_graph(),
        &db,
        &mut sup,
    )
    .expect("run_pass3_starter_gear on Quarterstaff");

    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.code == "STARTER_ITEM_UNPARSED_LINE" || f.code == "STARTER_GEAR_LOAD_FAILED"),
        "clean Warstaff starter gear must load with 0 unparsed lines; findings={:?}",
        report.findings
    );
    let metrics = report.metrics.expect("Pass 3 metrics present");
    assert!(
        metrics.total_dps > 100.0 && metrics.full_dps > 100.0,
        "Quarterstaff with weapon_attack mods must deal real attack DPS in PoB2, got total_dps={}, full_dps={}",
        metrics.total_dps,
        metrics.full_dps
    );
}

// ============================================================================
// C9: Spear fallback picks highest req_level <= item_level (never Lv1 Hardwood)
// ============================================================================

#[test]
fn c9_spear_fallback_picks_highest_req_level_and_preserves_in_level_spears() {
    let db = open_db();
    let milestones = shared_milestones();
    let guardrails = shared_guardrails();
    let starter = shared_starter_profiles();

    let mut spec = load_shadow_fixture();
    spec.starter_gear.priorities = vec![
        "maximum life".to_string(),
        "elemental resistances".to_string(),
    ];
    spec.items.retain(|it| {
        !matches!(
            it.slot.as_deref(),
            Some("Weapon 2" | "Weapon 1 Swap" | "Weapon 2 Swap")
        )
    });
    spec.tree.weapon_set_1.clear();
    spec.tree.weapon_set_2.clear();
    spec.skills = vec![SkillGroup {
        role: "clear_primary".to_string(),
        enabled: true,
        sets: vec![1],
        full_dps: true,
        label: Some("Lightning Spear".to_string()),
        slot: None,
        source: None,
        group_count: None,
        main_active_skill: 1,
        gems: vec![GemSpec {
            id: "Metadata/Items/Gems/SkillGemLightningSpear".to_string(),
            level: 18,
            quality: 0,
            enabled: true,
            ..Default::default()
        }],
    }];

    // 1. Over-level Akoyan Spear (lvl 78) across early-maps (75), act6 (62), act3 (40):
    // must select highest req_level <= item_level instead of Lv1 Hardwood Spear.
    let w1 = spec
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Weapon 1"))
        .unwrap();
    w1.raw = r#"Rarity: RARE
Storm Pike
Akoyan Spear
Implicits: 2
Grants Skill: Spear Throw
Strikes are Ancestrally Boosted, no more than once every 6 seconds
120% increased Physical Damage
"#
    .to_string();

    for (mname, expected_base) in [
        ("early-maps", "Guardian Spear"),
        ("act6", "Massive Spear"),
        ("act3", "Broad Spear"),
    ] {
        let generated = generate_starter_build(
            &spec,
            milestones.get(mname).unwrap(),
            guardrails.get("balanced").unwrap(),
            starter,
            &db,
        )
        .unwrap();
        let g = generated
            .generated_items
            .iter()
            .find(|it| it.slot.as_deref() == Some("Weapon 1"))
            .unwrap();
        assert_eq!(
            g.base_name, expected_base,
            "milestone {mname} Spear fallback must pick {expected_base} (never Lv1 Hardwood Spear)"
        );
        assert_ne!(g.base_name, "Hardwood Spear");
        assert!(
            g.mod_ids.iter().any(|id| id.contains("PhysicalDamage")),
            "Spear at {mname} must roll weapon_attack PhysicalDamage mods: {:?}",
            g.mod_ids
        );
    }

    // 2. In-level Striking Spear (lvl 58 <= 75, +20 to Spirit) must NOT be downgraded or swapped.
    let w1 = spec
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Weapon 1"))
        .unwrap();
    w1.raw = r#"Rarity: RARE
Spirit Pike
Striking Spear
Implicits: 2
Grants Skill: Spear Throw
+20 to Spirit
120% increased Physical Damage
"#
    .to_string();
    let gen_striking = generate_starter_build(
        &spec,
        milestones.get("early-maps").unwrap(),
        guardrails.get("balanced").unwrap(),
        starter,
        &db,
    )
    .unwrap();
    let g_striking = gen_striking
        .generated_items
        .iter()
        .find(|it| it.slot.as_deref() == Some("Weapon 1"))
        .unwrap();
    assert_eq!(
        g_striking.base_name, "Striking Spear",
        "in-level Striking Spear (+20 Spirit) must be preserved without downgrading"
    );

    // 3. Live PoB2 calculation with Guardian Spear at early-maps.
    let w1 = spec
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Weapon 1"))
        .unwrap();
    w1.raw = "Rarity: RARE\nStorm Pike\nAkoyan Spear\nImplicits: 0\n".to_string();
    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let report = run_pass3_starter_gear(
        &spec,
        milestones.get("early-maps").unwrap(),
        guardrails.get("balanced").unwrap(),
        starter,
        shared_keys(),
        shared_graph(),
        &db,
        &mut sup,
    )
    .expect("run_pass3_starter_gear on Spear");
    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.code == "STARTER_GEAR_LOAD_FAILED"),
        "Spear starter gear load failed: {:?}",
        report.findings
    );
    let metrics = report.metrics.expect("Pass 3 Spear metrics present");
    assert!(
        metrics.total_dps > 100.0 && metrics.full_dps > 100.0,
        "Guardian Spear must compute real weapon attack DPS in PoB2, got {:?}",
        metrics
    );
}

// ============================================================================
// C9: Sceptre -> weapon_sceptre (Spirit, Minion/Aura, Attributes)
// ============================================================================

#[test]
fn c9_sceptre_routes_to_weapon_sceptre_with_spirit_minion_aura_and_attributes() {
    let db = open_db();
    let milestones = shared_milestones();
    let guardrails = shared_guardrails();
    let starter = shared_starter_profiles();

    let mut spec = load_shadow_fixture();
    spec.meta.milestone = "early-maps".to_string();
    spec.starter_gear.priorities = vec![
        "maximum life".to_string(),
        "elemental resistances".to_string(),
    ];
    spec.items.retain(|it| {
        !matches!(
            it.slot.as_deref(),
            Some("Weapon 2" | "Weapon 1 Swap" | "Weapon 2 Swap")
        )
    });
    let w1 = spec
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Weapon 1"))
        .unwrap();
    w1.raw = r#"Rarity: RARE
Command Baton
Hallowed Sceptre
Implicits: 1
Grants Skill: Level 18 Skeletal Warrior Minion
"#
    .to_string();
    spec.tree.weapon_set_1.clear();
    spec.tree.weapon_set_2.clear();
    spec.skills = vec![SkillGroup {
        role: "clear_primary".to_string(),
        enabled: true,
        sets: vec![1],
        full_dps: true,
        label: Some("Skeletal Sniper".to_string()),
        slot: None,
        source: None,
        group_count: None,
        main_active_skill: 1,
        gems: vec![GemSpec {
            id: "Metadata/Items/Gems/SkillGemSkeletalSniper".to_string(),
            level: 18,
            quality: 0,
            enabled: true,
            ..Default::default()
        }],
    }];

    let generated = generate_starter_build(
        &spec,
        milestones.get("early-maps").unwrap(),
        guardrails.get("balanced").unwrap(),
        starter,
        &db,
    )
    .expect("generate starter build for Sceptre");
    let g_sceptre = generated
        .generated_items
        .iter()
        .find(|it| it.slot.as_deref() == Some("Weapon 1"))
        .unwrap();
    assert_eq!(g_sceptre.base_name, "Hallowed Sceptre");
    assert!(
        g_sceptre
            .mod_ids
            .iter()
            .any(|id| id.contains("LocalIncreasedSpirit")),
        "Sceptre must roll Spirit mod from weapon_sceptre, got {:?} ({:?})",
        g_sceptre.mod_ids,
        g_sceptre.mod_lines
    );
    assert!(
        g_sceptre
            .mod_ids
            .iter()
            .any(|id| id.contains("Minion") || id.contains("NearbyAllies")),
        "Sceptre must roll minion/aura mods, got {:?}",
        g_sceptre.mod_ids
    );
    assert!(
        !g_sceptre
            .mod_ids
            .iter()
            .any(|id| id.contains("MoreSpellDamage") || id.contains("IncreasedCastSpeed")),
        "Sceptre must NOT route to weapon_spell mods: {:?}",
        g_sceptre.mod_ids
    );

    // Also verify `"attributes"` + `"spirit"` priorities work on Sceptre.
    let mut spec_attr = spec.clone();
    spec_attr.starter_gear.priorities = vec![
        "spirit".to_string(),
        "attributes".to_string(),
        "minion".to_string(),
    ];
    let gen_attr = generate_starter_build(
        &spec_attr,
        milestones.get("early-maps").unwrap(),
        guardrails.get("balanced").unwrap(),
        starter,
        &db,
    )
    .unwrap();
    let g_sceptre_attr = gen_attr
        .generated_items
        .iter()
        .find(|it| it.slot.as_deref() == Some("Weapon 1"))
        .unwrap();
    assert!(
        g_sceptre_attr
            .mod_ids
            .iter()
            .any(|id| id.starts_with("LocalIncreasedSpiritPercent")),
        "priorities=[\"spirit\"] must roll LocalIncreasedSpiritPercent on Sceptre: {:?}",
        g_sceptre_attr.mod_ids
    );
    assert!(
        g_sceptre_attr
            .mod_ids
            .iter()
            .any(|id| id.starts_with("Intelligence") || id.starts_with("Strength")),
        "priorities=[\"attributes\"] must roll Intelligence/Strength on Sceptre: {:?}",
        g_sceptre_attr.mod_ids
    );

    // Live PoB2 check: Spirit reflects Sceptre base (100) * (1 + increased Spirit) + quest Spirit (100).
    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let report = run_pass3_starter_gear(
        &spec,
        milestones.get("early-maps").unwrap(),
        guardrails.get("balanced").unwrap(),
        starter,
        shared_keys(),
        shared_graph(),
        &db,
        &mut sup,
    )
    .expect("run_pass3_starter_gear on Sceptre");
    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.code == "STARTER_ITEM_UNPARSED_LINE" || f.code == "STARTER_GEAR_LOAD_FAILED"),
        "Sceptre starter gear must load cleanly with 0 unparsed lines; findings={:?}",
        report.findings
    );
    let p5_ws1 = report
        .resources
        .as_ref()
        .and_then(|r| r.weapon_sets.first())
        .expect("Pass 5 WS1 resource report");
    assert!(
        p5_ws1.spirit >= 230.0,
        "expected Sceptre Spirit boost (100 quest + 100 base * ~1.5x >= 230), got {}",
        p5_ws1.spirit
    );
}

// ============================================================================
// M11: Focus prefix/suffix slot filtering before sort (no 4-prefix Focus)
// ============================================================================

#[test]
fn m11_focus_filters_by_prefix_suffix_before_sort_preventing_four_prefixes() {
    let paths = workspace_paths();
    let db = open_db();
    let milestones = shared_milestones();
    let guardrails = shared_guardrails();
    let starter = shared_starter_profiles();

    // 1. Real DB check at endgame (max_prefixes=3, max_suffixes=3) with spell+ES priorities.
    let mut spec = load_shadow_fixture();
    spec.starter_gear.priorities = vec![
        "maximum energy shield".to_string(),
        "spell damage".to_string(),
        "elemental resistances".to_string(),
    ];
    let mod_types = load_mod_types_map(&db);
    let gen_real = generate_starter_build(
        &spec,
        milestones.get("endgame").unwrap(),
        guardrails.get("balanced").unwrap(),
        starter,
        &db,
    )
    .unwrap();
    for g in gen_real
        .generated_items
        .iter()
        .filter(|it| it.kind == "starter_rare")
    {
        let prefixes = g
            .mod_ids
            .iter()
            .filter(|id| mod_types.get(*id).is_some_and(|t| t == "Prefix"))
            .count();
        let suffixes = g
            .mod_ids
            .iter()
            .filter(|id| mod_types.get(*id).is_some_and(|t| t == "Suffix"))
            .count();
        assert!(
            prefixes <= 3 && suffixes <= 3,
            "item '{}' ({}) exceeded 3P/3S caps: P={prefixes}, S={suffixes}, mods={:?}",
            g.key,
            g.base_name,
            g.mod_ids
        );
    }

    // 2. Mixed-type GlobalIncreaseSpellSkillGemLevel regression test:
    // Copy poe2.db to a tempdir and make both Suffix (`GlobalSpellGemsLevel1/2`) and higher-level
    // Prefix (`GlobalSpellGemsLevelFociPrefix1`, level 60) spawnable on `focus`.
    // Because `GlobalSpellGemsLevel1` sorts before `GlobalSpellGemsLevelFociPrefix1` by id:
    // - Before the fix, when 3 Prefixes were already filled, checking `eligible[0]` (Suffix)
    //   before sorting allowed sorting to pick the level-60 Prefix -> 4 Prefixes!
    // - When 2 Suffixes are already filled at early-maps (max_suffixes=2), checking `eligible[0]`
    //   (Suffix) skipped the group even though the Prefix tier fits!
    let dir = tempdir().unwrap();
    let temp_db_path = dir.path().join("poe2_mixed_focus.db");
    fs::copy(default_db_path(&paths), &temp_db_path).unwrap();
    let rw_db = IndexDb::open_readwrite(&temp_db_path).unwrap();

    for (mod_id, new_level) in [
        ("GlobalSpellGemsLevel1", 10),
        ("GlobalSpellGemsLevel2", 41),
        ("GlobalSpellGemsLevelFociPrefix1", 60),
    ] {
        let row = rw_db
            .get_entity("mod", mod_id, "Item")
            .unwrap()
            .unwrap_or_else(|| panic!("missing {mod_id}"));
        let mut json = row.json;
        json["weight_key"] = serde_json::json!(["focus", "amulet", "default"]);
        json["weight_val"] = serde_json::json!([1, 1, 0]);
        json["level"] = serde_json::json!(new_level);
        rw_db
            .connection()
            .execute(
                "UPDATE entities SET json = ?1 WHERE kind = 'mod' AND id = ?2 AND scope = 'Item'",
                rusqlite::params![json.to_string(), mod_id],
            )
            .unwrap();
    }

    let rw_mod_types = load_mod_types_map(&rw_db);

    // 2A. 3 Prefixes filled (`LocalEnergyShield`, `LocalEnergyShieldPercent`, `FocusMoreSpellDamage`)
    // before `GlobalIncreaseSpellSkillGemLevel` at endgame: must select Suffix tier, NEVER 4th Prefix!
    let mut spec_3p = load_shadow_fixture();
    spec_3p.meta.milestone = "endgame".to_string();
    spec_3p.starter_gear.priorities = vec![
        "maximum energy shield".to_string(),
        "spell damage".to_string(),
        "elemental resistances".to_string(),
    ];
    let gen_3p = generate_starter_build(
        &spec_3p,
        milestones.get("endgame").unwrap(),
        guardrails.get("balanced").unwrap(),
        starter,
        &rw_db,
    )
    .unwrap();
    let focus_3p = gen_3p
        .generated_items
        .iter()
        .find(|it| it.slot.as_deref() == Some("Weapon 2"))
        .unwrap();
    let p_count = focus_3p
        .mod_ids
        .iter()
        .filter(|id| rw_mod_types.get(*id).is_some_and(|t| t == "Prefix"))
        .count();
    let s_count = focus_3p
        .mod_ids
        .iter()
        .filter(|id| rw_mod_types.get(*id).is_some_and(|t| t == "Suffix"))
        .count();
    assert!(
        p_count <= 3 && s_count <= 3,
        "Focus must NEVER exceed 3 Prefixes or 3 Suffixes on mixed-type GlobalIncreaseSpellSkillGemLevel; got P={p_count}, S={s_count}, mods={:?}",
        focus_3p.mod_ids
    );
    assert!(
        focus_3p
            .mod_ids
            .iter()
            .any(|id| id == "GlobalSpellGemsLevel1" || id == "GlobalSpellGemsLevel2"),
        "when Prefixes are full, mixed-type GlobalIncreaseSpellSkillGemLevel must fall back to Suffix tier, got {:?}",
        focus_3p.mod_ids
    );

    // 2B. 2 Suffixes filled (`elemental resistances` first) at early-maps (max_prefixes=2, max_suffixes=2):
    // must filter out Suffix tiers and select `GlobalSpellGemsLevelFociPrefix1`!
    let mut spec_2s = load_shadow_fixture();
    spec_2s.meta.milestone = "early-maps".to_string();
    spec_2s.starter_gear.priorities = vec![
        "elemental resistances".to_string(),
        "spell damage".to_string(),
    ];
    let gen_2s = generate_starter_build(
        &spec_2s,
        milestones.get("early-maps").unwrap(),
        guardrails.get("balanced").unwrap(),
        starter,
        &rw_db,
    )
    .unwrap();
    let focus_2s = gen_2s
        .generated_items
        .iter()
        .find(|it| it.slot.as_deref() == Some("Weapon 2"))
        .unwrap();
    let p_count_2s = focus_2s
        .mod_ids
        .iter()
        .filter(|id| rw_mod_types.get(*id).is_some_and(|t| t == "Prefix"))
        .count();
    let s_count_2s = focus_2s
        .mod_ids
        .iter()
        .filter(|id| rw_mod_types.get(*id).is_some_and(|t| t == "Suffix"))
        .count();
    assert_eq!(
        p_count_2s, 2,
        "early-maps Focus P={p_count_2s}: {:?}",
        focus_2s.mod_ids
    );
    assert_eq!(
        s_count_2s, 2,
        "early-maps Focus S={s_count_2s}: {:?}",
        focus_2s.mod_ids
    );
    assert!(
        focus_2s
            .mod_ids
            .iter()
            .any(|id| id == "GlobalSpellGemsLevelFociPrefix1"),
        "when Suffixes are full, mixed-type GlobalIncreaseSpellSkillGemLevel must pick Prefix tier, got {:?}",
        focus_2s.mod_ids
    );
}

// ============================================================================
// M11: Fixed-1-Charm Belts must NEVER be rewritten to 2/3 Charm Slots
// ============================================================================

#[test]
fn m11_fixed_one_charm_belts_keep_single_charm_slot_while_ranged_belts_scale() {
    let db = open_db();
    let milestones = shared_milestones();
    let guardrails = shared_guardrails();
    let starter = shared_starter_profiles();

    // Fixed-1-charm clean belts: Invoking Belt, Sinew Belt, Forking Belt (all req_level 32).
    for fixed_belt in ["Invoking Belt", "Sinew Belt", "Forking Belt"] {
        let mut spec = load_shadow_fixture();
        let belt = spec
            .items
            .iter_mut()
            .find(|it| it.slot.as_deref() == Some("Belt"))
            .unwrap();
        belt.raw = format!(
            "Rarity: RARE\nFixed Charm Sash\n{fixed_belt}\nImplicits: 1\nHas 1 Charm Slot\n"
        );

        for mname in ["early-maps", "endgame"] {
            let generated = generate_starter_build(
                &spec,
                milestones.get(mname).unwrap(),
                guardrails.get("balanced").unwrap(),
                starter,
                &db,
            )
            .unwrap();
            let gen_belt = generated
                .starter_spec
                .items
                .iter()
                .find(|it| it.slot.as_deref() == Some("Belt"))
                .unwrap();
            assert!(
                gen_belt.raw.contains("Has 1 Charm Slot"),
                "{fixed_belt} at {mname} must preserve 'Has 1 Charm Slot', got:\n{}",
                gen_belt.raw
            );
            assert!(
                !gen_belt.raw.contains("Charm Slots"),
                "{fixed_belt} at {mname} must NEVER be rewritten to plural Charm Slots:\n{}",
                gen_belt.raw
            );
        }
    }

    // Ranged `(1-3) Charm Slot` belt (`Heavy Belt`) still scales with milestone `max_charms`.
    let spec_ranged = load_shadow_fixture();
    for (mname, expected_line) in [
        ("act1", "Has 1 Charm Slot"),
        ("early-maps", "Has 2 Charm Slots"),
        ("endgame", "Has 3 Charm Slots"),
    ] {
        let generated = generate_starter_build(
            &spec_ranged,
            milestones.get(mname).unwrap(),
            guardrails.get("balanced").unwrap(),
            starter,
            &db,
        )
        .unwrap();
        let gen_belt = generated
            .starter_spec
            .items
            .iter()
            .find(|it| it.slot.as_deref() == Some("Belt"))
            .unwrap();
        assert!(
            gen_belt.raw.contains(expected_line),
            "ranged belt at {mname} must contain '{expected_line}', got:\n{}",
            gen_belt.raw
        );
    }
}

// ============================================================================
// H16: Non-enabler Unique Charms normalized to NORMAL & dropped claim config vars stripped
// ============================================================================

#[test]
fn h16_normalizes_non_enabler_unique_charms_and_strips_dropped_claim_config_vars() {
    let db = open_db();
    let milestones = shared_milestones();
    let guardrails = shared_guardrails();
    let starter = shared_starter_profiles();

    let mut spec = load_shadow_fixture();
    spec.meta.milestone = "early-maps".to_string(); // max_charms = 2

    let helm = spec.items.iter_mut().find(|i| i.key == "helm").unwrap();
    helm.build_enabler = true;
    helm.raw = r#"Rarity: UNIQUE
Atziri's Disdain
Gold Circlet
Implicits: 0
+80 to maximum Mana
15% increased Rarity of Items found
Gain 12% of maximum Life as Extra maximum Energy Shield
10% of Damage taken bypasses Energy Shield
"#
    .to_string();

    // Non-enabler Unique Charms in Charm 1 & Charm 2, plus a 3rd Charm exceeding max_charms=2.
    let c1 = spec.items.iter_mut().find(|i| i.key == "charm-1").unwrap();
    c1.active = true;
    c1.variant = Some(1);
    c1.raw = r#"Rarity: UNIQUE
Beira's Anguish
Dousing Charm
League: Dawn of the Hunt
Implicits: 1
Used when you become Ignited
(20-25)% Chance to gain a charge when you kill an enemy
Creates Ignited Ground for 4 seconds when used, Igniting enemies as though dealing Fire damage equal to 500% of your maximum Life
"#
    .to_string();

    let c2 = spec.items.iter_mut().find(|i| i.key == "charm-2").unwrap();
    c2.active = true;
    c2.raw = r#"Rarity: UNIQUE
For Utopia
Stone Charm
Implicits: 1
Used when you become Stunned
Defend with 200% of Armour during effect
"#
    .to_string();

    spec.items.push(ItemSpec {
        key: "charm-3".to_string(),
        slot: Some("Charm 3".to_string()),
        raw: "Rarity: NORMAL\nThawing Charm\nImplicits: 1\nUsed when you become Frozen\n"
            .to_string(),
        active: true,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
        mod_ranges: Default::default(),
    });

    // Unique Flask in Flask 1 (should normalize to NORMAL with active=false).
    let f1 = spec
        .items
        .iter_mut()
        .find(|i| i.key == "flask-life")
        .unwrap();
    f1.active = true;
    f1.raw = r#"Rarity: UNIQUE
Olroth's Resolve
Ultimate Life Flask
Quality: 20
Implicits: 0
Excess Life Recovery added as Guard for 10 seconds
"#
    .to_string();

    // Claims + config vars backed by replaced items/jewels/charms/flasks vs kept gem/enabler.
    spec.uptime_claims = vec![
        UptimeClaim {
            var: "conditionEnemyShocked".to_string(),
            value: SpecConfigValue::Bool(true),
            source: ClaimSource {
                kind: "item".to_string(),
                id: "ring-1".to_string(),
            },
            uptime: 0.9,
        },
        UptimeClaim {
            var: "conditionLeeching".to_string(),
            value: SpecConfigValue::Bool(true),
            source: ClaimSource {
                kind: "jewel".to_string(),
                id: "jewel-sapphire-1".to_string(),
            },
            uptime: 0.9,
        },
        UptimeClaim {
            var: "conditionEnemyIgnited".to_string(),
            value: SpecConfigValue::Bool(true),
            source: ClaimSource {
                kind: "charm".to_string(),
                id: "Beira's Anguish".to_string(),
            },
            uptime: 0.9,
        },
        UptimeClaim {
            var: "conditionEnemyFrozen".to_string(),
            value: SpecConfigValue::Bool(true),
            source: ClaimSource {
                kind: "charm".to_string(),
                id: "charm-3".to_string(),
            },
            uptime: 0.9,
        },
        UptimeClaim {
            var: "conditionUsingFlask".to_string(),
            value: SpecConfigValue::Bool(true),
            source: ClaimSource {
                kind: "flask".to_string(),
                id: "Olroth's Resolve".to_string(),
            },
            uptime: 0.9,
        },
        UptimeClaim {
            var: "conditionEnemyChilled".to_string(),
            value: SpecConfigValue::Bool(true),
            source: ClaimSource {
                kind: "gem".to_string(),
                id: "Metadata/Items/Gems/SkillGemIceNova".to_string(),
            },
            uptime: 0.9,
        },
        UptimeClaim {
            var: "conditionEnemyExitedPresenceRecently".to_string(),
            value: SpecConfigValue::Bool(true),
            source: ClaimSource {
                kind: "unique".to_string(),
                id: "Atziri's Disdain".to_string(),
            },
            uptime: 1.0,
        },
    ];
    for claim in &spec.uptime_claims {
        spec.config.insert(claim.var.clone(), claim.value.clone());
    }

    let generated = generate_starter_build(
        &spec,
        milestones.get("early-maps").unwrap(),
        guardrails.get("balanced").unwrap(),
        starter,
        &db,
    )
    .expect("generate starter build with unique charms & config claims");

    // 1. Non-enabler Unique Charms normalized to Rarity: NORMAL, active=false, variant=None.
    let gen_c1 = generated
        .starter_spec
        .items
        .iter()
        .find(|i| i.key == "charm-1")
        .expect("charm-1 kept within max_charms=2");
    assert!(
        gen_c1.raw.starts_with("Rarity: NORMAL\nDousing Charm\n"),
        "got:\n{}",
        gen_c1.raw
    );
    assert!(!gen_c1.raw.contains("Beira's Anguish"));
    assert!(!gen_c1.raw.contains("Ignited Ground"));
    assert!(gen_c1.raw.contains("Used when you become Ignited"));
    assert!(
        !gen_c1.active,
        "normalized unique charm must have active=false"
    );
    assert!(gen_c1.variant.is_none());

    let gen_c2 = generated
        .starter_spec
        .items
        .iter()
        .find(|i| i.key == "charm-2")
        .expect("charm-2 kept within max_charms=2");
    assert!(
        gen_c2.raw.starts_with("Rarity: NORMAL\nStone Charm\n"),
        "got:\n{}",
        gen_c2.raw
    );
    assert!(!gen_c2.raw.contains("For Utopia"));
    assert!(!gen_c2.raw.contains("200% of Armour"));
    assert!(
        !gen_c2.active,
        "normalized unique charm must have active=false"
    );

    assert!(
        !generated
            .starter_spec
            .items
            .iter()
            .any(|i| i.key == "charm-3"),
        "charm-3 beyond early-maps max_charms=2 must be omitted"
    );

    // 2. Non-enabler Unique Flask normalized to Rarity: NORMAL, active=false.
    let gen_f1 = generated
        .starter_spec
        .items
        .iter()
        .find(|i| i.key == "flask-life")
        .unwrap();
    assert!(
        gen_f1
            .raw
            .starts_with("Rarity: NORMAL\nUltimate Life Flask\n")
    );
    assert!(!gen_f1.raw.contains("Olroth's Resolve"));
    assert!(!gen_f1.active);

    // 3. Dropped claims & their config vars removed; gem & build_enabler claims/vars kept.
    let remaining_vars: BTreeSet<&str> = generated
        .starter_spec
        .uptime_claims
        .iter()
        .map(|c| c.var.as_str())
        .collect();
    for dropped in [
        "conditionEnemyShocked",
        "conditionLeeching",
        "conditionEnemyIgnited",
        "conditionEnemyFrozen",
        "conditionUsingFlask",
    ] {
        assert!(
            !remaining_vars.contains(dropped),
            "dropped claim '{dropped}' leaked into starter_spec.uptime_claims"
        );
        assert!(
            !generated.starter_spec.config.contains_key(dropped),
            "dropped claim config var '{dropped}' leaked into starter_spec.config"
        );
    }
    for kept in [
        "conditionEnemyChilled",
        "conditionEnemyExitedPresenceRecently",
    ] {
        assert!(
            remaining_vars.contains(kept),
            "valid claim '{kept}' should be retained in starter_spec.uptime_claims"
        );
        assert!(
            generated.starter_spec.config.contains_key(kept),
            "valid claim config var '{kept}' should be retained in starter_spec.config"
        );
    }

    // 4. Live PoB2 check: starter DPS with stripped ring-1 Shock claim equals clean baseline without it.
    let mut clean_baseline = spec.clone();
    clean_baseline
        .uptime_claims
        .retain(|c| matches!(c.source.kind.as_str(), "gem" | "unique"));
    clean_baseline
        .config
        .retain(|k, _| k == "conditionEnemyChilled" || k == "conditionEnemyExitedPresenceRecently");

    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let rep_leaked = run_pass3_starter_gear(
        &spec,
        milestones.get("early-maps").unwrap(),
        guardrails.get("balanced").unwrap(),
        starter,
        shared_keys(),
        shared_graph(),
        &db,
        &mut sup,
    )
    .unwrap();
    let rep_clean = run_pass3_starter_gear(
        &clean_baseline,
        milestones.get("early-maps").unwrap(),
        guardrails.get("balanced").unwrap(),
        starter,
        shared_keys(),
        shared_graph(),
        &db,
        &mut sup,
    )
    .unwrap();

    let metrics_leaked = rep_leaked.metrics.unwrap_or_else(|| {
        panic!(
            "expected metrics on leaked spec; findings={:?}",
            rep_leaked.findings
        )
    });
    let metrics_clean = rep_clean.metrics.unwrap_or_else(|| {
        panic!(
            "expected metrics on clean spec; findings={:?}",
            rep_clean.findings
        )
    });
    let dps_leaked = metrics_leaked.full_dps;
    let dps_clean = metrics_clean.full_dps;
    assert!(
        (dps_leaked - dps_clean).abs() < 1e-6,
        "dropped target claims/unique charms must not inflate starter FullDPS (got {dps_leaked} vs clean {dps_clean})"
    );
}

// ============================================================================
// H16: Runtime UNPARSED_BUILD_ENABLER_UNIQUE rejection ("Title, Base")
// ============================================================================

#[test]
fn h16_runtime_unparsed_build_enabler_unique_rejects_title_base_coverage_name() {
    let db = open_db();
    let milestones = shared_milestones();
    let guardrails = shared_guardrails();
    let starter = shared_starter_profiles();

    // Alpha's Howl passes DB `verify_build_enabler_unique` (full coverage in poe2.db),
    // but PoB2 reports `ic.name = "Alpha's Howl, Plumed Cap"` at runtime. Injecting an
    // unparsed explicit line must trigger Error `UNPARSED_BUILD_ENABLER_UNIQUE` (not just a warning).
    let mut spec = load_shadow_fixture();
    let helm = spec.items.iter_mut().find(|i| i.key == "helm").unwrap();
    helm.build_enabler = true;
    helm.raw = r#"Rarity: UNIQUE
Alpha's Howl
Plumed Cap
Implicits: 0
90% increased Evasion Rating
+60 to Spirit
+60% to Cold Resistance
Presence Radius is doubled
Nearby enemies explode into celebratory confetti dealing 999% damage
"#
    .to_string();

    let mut sup = shared_supervisor()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let report = run_pass3_starter_gear(
        &spec,
        milestones.get("endgame").unwrap(),
        guardrails.get("balanced").unwrap(),
        starter,
        shared_keys(),
        shared_graph(),
        &db,
        &mut sup,
    )
    .expect("run_pass3_starter_gear with runtime-unparsed build_enabler");

    assert!(
        !report.passed,
        "runtime unparsed build_enabler unique must fail Pass 3"
    );
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.code == "UNPARSED_BUILD_ENABLER_UNIQUE"
                && f.severity == FindingSeverity::Error),
        "expected Error UNPARSED_BUILD_ENABLER_UNIQUE when PoB2 returns 'Alpha's Howl, Plumed Cap', got findings: {:?}",
        report.findings
    );
    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.code == "STARTER_ITEM_UNPARSED_LINE" && f.message.contains("Alpha's Howl")),
        "build_enabler must NOT be downgraded to STARTER_ITEM_UNPARSED_LINE warning: {:?}",
        report.findings
    );
}

#[test]
fn verify_build_enabler_unique_checks_selected_variant_coverage_only() {
    let paths = workspace_paths();
    let dir = tempdir().unwrap();
    let temp_db_path = dir.path().join("poe2_variant_enabler.db");
    fs::copy(default_db_path(&paths), &temp_db_path).unwrap();
    let rw_db = IndexDb::open_readwrite(&temp_db_path).unwrap();

    let (uid, uname, uscope): (String, String, String) = rw_db
        .connection()
        .query_row(
            "SELECT id, name, scope FROM entities WHERE kind = 'unique' LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    rw_db
        .connection()
        .execute(
            "DELETE FROM coverage WHERE kind = 'unique' AND id = ?1 AND scope = ?2",
            rusqlite::params![uid, uscope],
        )
        .unwrap();
    rw_db
        .connection()
        .execute(
            "INSERT INTO coverage (kind, id, scope, line, status) VALUES ('unique', ?1, ?2, '{variant:1}Unparsed Variant One Line', 'none')",
            rusqlite::params![uid, uscope],
        )
        .unwrap();
    rw_db
        .connection()
        .execute(
            "INSERT INTO coverage (kind, id, scope, line, status) VALUES ('unique', ?1, ?2, '{variant:2}+20 to maximum Life', 'full')",
            rusqlite::params![uid, uscope],
        )
        .unwrap();

    let milestones = shared_milestones();
    let guardrails = shared_guardrails();
    let starter = shared_starter_profiles();
    let endgame = milestones.get("endgame").unwrap();
    let balanced = guardrails.get("balanced").unwrap();

    let mut spec = load_shadow_fixture();
    let target = spec
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Ring 1"))
        .unwrap();
    target.build_enabler = true;
    target.variant = Some(1);
    target.raw = format!(
        "Rarity: UNIQUE\n{uname}\nEmerald Ring\nVariant: One\nVariant: Two\nSelected Variant: 1\n"
    );

    let gen_v1 = generate_starter_build(&spec, endgame, balanced, starter, &rw_db).unwrap();
    assert!(
        gen_v1
            .findings
            .iter()
            .any(|f| f.code == "UNPARSED_BUILD_ENABLER_UNIQUE"),
        "selected variant 1 unparsed line must fail: {:?}",
        gen_v1.findings
    );

    let target = spec
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Ring 1"))
        .unwrap();
    target.variant = Some(2);
    target.raw = format!(
        "Rarity: UNIQUE\n{uname}\nEmerald Ring\nVariant: One\nVariant: Two\nSelected Variant: 2\n"
    );

    let gen_v2 = generate_starter_build(&spec, endgame, balanced, starter, &rw_db).unwrap();
    assert!(
        !gen_v2
            .findings
            .iter()
            .any(|f| f.code == "UNPARSED_BUILD_ENABLER_UNIQUE"),
        "inactive variant 1 unparsed line must be ignored when variant 2 is selected: {:?}",
        gen_v2.findings
    );
}
