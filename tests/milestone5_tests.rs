mod common;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use poe2lab::buildspec::{BuildSpec, GemSpec, SkillGroup, buildspec_to_xml};
use poe2lab::eval::InputFormat;
use poe2lab::guardrails::{
    AuditOptions, AuditResources, FindingSeverity, audit_spec_with_supervisor,
    primary_skill_group_for_ws,
};
use poe2lab::optimizer::{
    AnointOptions, AscendancyMode, AttributeBy, OptimizeOptions, ProvenanceStatus, ReasonKind,
    RunAuditError, SolveTreeOptions, StagedAudit, TreeSearchOptions, boss_scoring_spec,
    node_provenance_view, optimize_spec_with_supervisor, read_pick_provenance, run_optimize,
    run_solve_tree, solve_tree_with_supervisor, write_buildspec_file,
};
use poe2lab::tree::{
    EngineTreeGrants, PassiveGraph, ViolationCode, WeaponSetSplitOptions, validate_tree,
};
use tempfile::tempdir;

fn shared_audit_resources<'a>(
    paths: &'a poe2lab::config::WorkspacePaths,
    db: &'a poe2lab::db::IndexDb,
) -> AuditResources<'a> {
    AuditResources {
        paths,
        graph: common::shared_graph(),
        db,
        keys: common::shared_keys(),
        milestones: common::shared_milestones(),
        guardrails: common::shared_guardrails(),
        starter_profiles: common::shared_starter_profiles(),
    }
}

fn clean_act6_warrior_required_only_spec() -> BuildSpec {
    let mut spec = common::clean_act6_warrior_baseline();
    spec.meta.slug = "m5-act6-warrior".to_string();
    spec.tree.nodes.clear();
    spec.tree.attributes.str.clear();
    spec.tree.attributes.dex.clear();
    spec.tree.attributes.int.clear();
    spec.objective.clear_dps_floor = 400.0;
    spec
}

fn warrior_optimize_options(out_spec_path: Option<PathBuf>) -> OptimizeOptions {
    OptimizeOptions {
        search: TreeSearchOptions {
            seed: 20261212,
            max_bundle_cost: 6,
            max_candidates_per_step: Some(36),
            max_main_points: Some(46),
            out_spec_path,
            ..Default::default()
        },
        anoint_options: AnointOptions {
            top_n: 5,
            verify_top_with_tier_c: true,
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn test_optimize_end_to_end_seeded_reproducible_full_audit_and_beats_backbone() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let db = common::open_db();
    let keys = common::shared_keys();
    let milestones = common::shared_milestones();
    let res = shared_audit_resources(&paths, &db);

    let base_spec = clean_act6_warrior_required_only_spec();
    let mut sup = common::lock_supervisor();

    let opts = warrior_optimize_options(None);

    let run1 = optimize_spec_with_supervisor(
        &mut sup,
        res,
        "m5-act6-warrior.toml".to_string(),
        InputFormat::BuildSpecToml,
        &base_spec,
        &opts,
    )
    .expect("optimize run 1");

    let run2 = optimize_spec_with_supervisor(
        &mut sup,
        res,
        "m5-act6-warrior.toml".to_string(),
        InputFormat::BuildSpecToml,
        &base_spec,
        &opts,
    )
    .expect("optimize run 2");

    assert_eq!(run1.spec.tree, run2.spec.tree);
    assert_eq!(run1.objective, run2.objective);
    assert_eq!(
        run1.anoint.as_ref().map(|a| &a.recommendations),
        run2.anoint.as_ref().map(|a| &a.recommendations)
    );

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
    let obj = run1
        .objective
        .as_ref()
        .expect("objective comparison present");
    assert!(
        obj.passed_starter_audit,
        "Pass 3 starter gear audit must pass"
    );
    assert!(obj.passed_target_audit, "target gear audit must pass");
    assert!(obj.passed_full_audit, "full audit must pass");
    assert!(
        obj.beats_backbone,
        "optimized tree must beat raw Steiner backbone"
    );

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

    let act6_ctx = milestones
        .get("act6")
        .expect("act6 milestone")
        .to_milestone_context();
    let backbone = run1.backbone.as_ref().expect("Steiner backbone present");
    let backbone_spec = backbone.apply_to_spec(&base_spec, graph);
    let eq_points = run1.tree_legality.budget.main_set0_used;
    let equal_pt_spec = common::expand_backbone_bfs_to_points(graph, &backbone_spec, eq_points);
    let equal_pt_grants =
        EngineTreeGrants::infer_from_tree_with_strict(graph, &equal_pt_spec, true);
    let equal_pt_leg = validate_tree(graph, &equal_pt_spec, &act6_ctx, &equal_pt_grants);
    assert!(equal_pt_leg.legal);
    assert_eq!(equal_pt_leg.budget.main_set0_used, eq_points);

    let eq_boss = boss_scoring_spec(&equal_pt_spec);
    let eq_xml = buildspec_to_xml(&eq_boss, &act6_ctx).expect("render equal-point XML");
    sup.load_xml(&eq_xml).expect("load equal-point baseline");
    let primary_ws = eq_boss.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(&eq_boss, primary_ws);
    let eq_eval = sup
        .eval(Some(primary_ws), Some(primary_group))
        .expect("eval equal-point");
    let eq_boss_dps = keys.require_f64(&eq_eval, "FullDPS").expect("FullDPS");

    assert!(
        obj.final_metrics.boss_full_dps > eq_boss_dps * 1.10,
        "optimized build ({:.1} Boss FullDPS at {} pts) must handily beat equal-point BFS backbone ({:.1} Boss FullDPS at {} pts)",
        obj.final_metrics.boss_full_dps,
        eq_points,
        eq_boss_dps,
        eq_points
    );

    let tmp = tempdir().expect("tempdir");
    let out_toml = tmp.path().join("optimized.toml");
    let out_json = tmp.path().join("optimized.json");
    write_buildspec_file(&run1.spec, &out_toml).expect("write TOML");
    write_buildspec_file(&run1.spec, &out_json).expect("write JSON");
    let reloaded_toml = BuildSpec::from_file(&out_toml).expect("reload written TOML");
    let reloaded_json = BuildSpec::from_file(&out_json).expect("reload written JSON");
    assert_eq!(reloaded_toml.tree, run1.spec.tree);
    assert_eq!(reloaded_json.tree, run1.spec.tree);
}

#[test]
fn test_optimize_reports_staged_milestone_audits() {
    let paths = common::workspace_paths();
    let db = common::open_db();
    let res = shared_audit_resources(&paths, &db);
    let base_spec = clean_act6_warrior_required_only_spec();
    let mut sup = common::lock_supervisor();
    let dir = tempdir().expect("tempdir");
    let plan_path = dir.path().join("plan.toml");

    let opts = warrior_optimize_options(Some(plan_path.clone()));

    let report = optimize_spec_with_supervisor(
        &mut sup,
        res,
        "m5-act6-warrior.toml".to_string(),
        InputFormat::BuildSpecToml,
        &base_spec,
        &opts,
    )
    .expect("optimize run");

    assert!(report.passed, "expected target optimize run to pass");
    let staged: &[StagedAudit] = &report.staged_audits;
    let milestones: Vec<&str> = staged.iter().map(|s| s.milestone.as_str()).collect();
    let points: Vec<u32> = staged.iter().map(|s| s.points).collect();
    let points_cap: Vec<u32> = staged.iter().map(|s| s.points_cap).collect();
    let passed: Vec<bool> = staged.iter().map(|s| s.passed).collect();
    assert_eq!(milestones, vec!["act1", "act2", "act3", "act4", "act5"]);
    assert_eq!(points, vec![19, 39, 46, 46, 46]);
    assert_eq!(points_cap, vec![19, 39, 51, 68, 79]);
    assert_eq!(passed, vec![true, true, true, false, true]);

    let act4 = &staged[3];
    assert!(!act4.attribute_only);
    assert_eq!(
        act4.errors,
        vec![
            RunAuditError {
                pass: 3,
                code: "STARTER_GEAR_SURVIVABILITY_FAILED".to_string(),
                count: 1,
            },
            RunAuditError {
                pass: 4,
                code: "BELOW_ELEMENTAL_RESIST_FLOOR".to_string(),
                count: 1,
            },
        ]
    );

    for entry in staged {
        let audit = audit_spec_with_supervisor(
            &mut sup,
            res,
            "<test-spec>".to_string(),
            InputFormat::BuildSpecToml,
            &report.spec,
            &AuditOptions {
                milestone: Some(entry.milestone.clone()),
                ..Default::default()
            },
        )
        .expect("audit staged milestone");
        assert_eq!(entry.passed, audit.passed, "milestone {}", entry.milestone);
        let mut grouped: Vec<RunAuditError> = Vec::new();
        let mut index: std::collections::BTreeMap<(u8, String), usize> =
            std::collections::BTreeMap::new();
        for f in &audit.findings {
            if f.severity != FindingSeverity::Error {
                continue;
            }
            let key = (f.pass, f.code.clone());
            if let Some(&pos) = index.get(&key) {
                grouped[pos].count += 1;
            } else {
                index.insert(key, grouped.len());
                grouped.push(RunAuditError {
                    pass: f.pass,
                    code: f.code.clone(),
                    count: 1,
                });
            }
        }
        assert_eq!(entry.errors, grouped, "milestone {}", entry.milestone);
        let expected_dps = audit.headline_metrics.as_ref().map_or(0.0, |m| m.full_dps);
        assert!(
            (entry.full_dps - expected_dps).abs() <= 0.05,
            "milestone {}: staged {} vs audit {}",
            entry.milestone,
            entry.full_dps,
            expected_dps
        );
    }

    let written = BuildSpec::from_file(&plan_path).expect("load written plan.toml");
    let first_line = written
        .meta
        .description
        .as_deref()
        .and_then(|d| d.lines().next())
        .expect("written description first line");
    assert!(
        first_line.ends_with("Earlier milestones: act1, act2, act3, act5 pass; act4 fail."),
        "unexpected first line: {first_line:?}"
    );
    assert_eq!(
        report.provenance.as_ref().expect("provenance").run.staged,
        report.staged_audits
    );
}

#[test]
fn optimize_repairs_attribute_choices_for_earlier_acts() {
    let paths = common::workspace_paths();
    let db = common::open_db();
    let res = shared_audit_resources(&paths, &db);
    let base_toml = r#"
uptime_claims = []

[meta]
slug = "staged-attr-repair-test"
milestone = "act6"
profile = "balanced"
core_mechanics = ["gem:Metadata/Items/Gem/SkillGemPoisonBurstArrow"]

[character]
class = "Ranger"
ascendancy = "Ranger1"
level = 62
main_socket_group = 1
weapon_set = 1

[tree]
nodes = [56651, 35234, 6789, 4313, 28992, 22795, 42781, 35987, 13828, 1140, 15507, 48401, 10909, 33053, 4844, 58013, 50795, 17726, 11826, 14354, 46213, 55625]
required = [56651, 35234, 6789, 4313, 28992, 22795, 42781, 35987, 13828, 1140, 15507, 48401, 10909, 33053, 4844, 58013, 50795, 17726, 11826]

[tree.attributes]
str = [1140, 15507]
int = [48401, 10909]

[[skills]]
role = "clear_primary"
enabled = true
sets = [1]
full_dps = true
label = "Poisonburst Arrow"
main_active_skill = 1

[[skills.gems]]
id = "Metadata/Items/Gem/SkillGemPoisonBurstArrow"
level = 14
quality = 0
enabled = true

[[skills.gems]]
id = "Metadata/Items/Gem/SupportGemHeft"
level = 1
quality = 0
enabled = true

[[skills.gems]]
id = "Metadata/Items/Gems/SupportGemBrutalityTwo"
level = 1
quality = 0
enabled = true

[[skills.gems]]
id = "Metadata/Items/Gems/SupportGemMartialTempoTwo"
level = 1
quality = 0
enabled = true

[[skills]]
role = "spirit_buff"
enabled = true
sets = [1]
full_dps = false
label = "Wind Dancer"
main_active_skill = 1

[[skills.gems]]
id = "Metadata/Items/Gem/SkillGemWindDancer"
level = 14
quality = 0
enabled = true

[[items]]
key = "bow"
slot = "Weapon 1"
raw = """
Rarity: RARE
Tempest Recurve
Militant Bow
Quality: 10
LevelReq: 62
Implicits: 0
115% increased Physical Damage
Adds 16 to 29 Physical Damage
15% increased Attack Speed
+20 to Dexterity
"""

[[items]]
key = "quiver"
slot = "Weapon 2"
raw = """
Rarity: RARE
Gale Fletch
Primed Quiver
LevelReq: 51
Implicits: 1
9% increased Attack Speed
Adds 8 to 14 Physical Damage to Attacks
28% increased Damage with Bow Skills
+22 to Dexterity
+24% to Lightning Resistance
"""

[[items]]
key = "helm"
slot = "Helmet"
raw = """
Rarity: RARE
Warden Crest
Death Mask
Quality: 10
LevelReq: 61
Implicits: 0
+110 to maximum Life
+42 to maximum Energy Shield
55% increased Evasion and Energy Shield
+28% to Cold Resistance
"""

[[items]]
key = "body"
slot = "Body Armour"
raw = """
Rarity: RARE
Windrunner Coat
Hawker's Jacket
Quality: 10
LevelReq: 62
Implicits: 0
+125 to maximum Life
+65 to maximum Energy Shield
65% increased Evasion and Energy Shield
+30% to Fire Resistance
"""

[[items]]
key = "gloves"
slot = "Gloves"
raw = """
Rarity: RARE
Swift Grip
Utility Wraps
Quality: 10
LevelReq: 61
Implicits: 0
+75 to maximum Life
5% of Physical Attack Damage Leeched as Mana
11% increased Attack Speed
+26% to Cold Resistance
"""

[[items]]
key = "boots"
slot = "Boots"
raw = """
Rarity: RARE
Gale Treads
Bladed Shoes
Quality: 10
LevelReq: 61
Implicits: 0
20% increased Movement Speed
+80 to maximum Life
+28% to Fire Resistance
+28% to Lightning Resistance
"""

[[items]]
key = "amulet"
slot = "Amulet"
raw = """
Rarity: RARE
Horizon Torc
Pearlescent Amulet
LevelReq: 30
Implicits: 1
+9% to all Elemental Resistances
+85 to maximum Life
+80 to maximum Mana
+14% to all Elemental Resistances
55% increased Mana Regeneration Rate
"""

[[items]]
key = "ring1"
slot = "Ring 1"
raw = """
Rarity: RARE
Storm Band
Amethyst Ring
LevelReq: 20
Implicits: 1
+12% to Chaos Resistance
+80 to maximum Life
+75 to maximum Mana
+26% to Fire Resistance
5% of Physical Attack Damage Leeched as Mana
"""

[[items]]
key = "ring2"
slot = "Ring 2"
raw = """
Rarity: RARE
Viper Loop
Amethyst Ring
LevelReq: 20
Implicits: 1
+12% to Chaos Resistance
+80 to maximum Life
+26% to Lightning Resistance
55% increased Mana Regeneration Rate
14 Life Regeneration per second
"""

[[items]]
key = "belt"
slot = "Belt"
raw = """
Rarity: RARE
Ranger Sash
Utility Belt
LevelReq: 55
Implicits: 2
Has 2 Charm Slots
20% of Flask Recovery applied Instantly
+95 to maximum Life
+28% to Fire Resistance
+28% to Cold Resistance
+20 to Strength
"""

[[items]]
key = "flask-life"
slot = "Flask 1"
raw = """
Rarity: NORMAL
Ultimate Life Flask
"""

[[items]]
key = "flask-mana"
slot = "Flask 2"
raw = """
Rarity: NORMAL
Ultimate Mana Flask
"""

[[items]]
key = "charm-freeze"
slot = "Charm 1"
raw = """
Rarity: NORMAL
Thawing Charm
LevelReq: 12
Implicits: 1
Used when you become Frozen
"""

[starter_gear]
priorities = [
    "maximum life",
    "maximum energy shield",
    "elemental resistances",
    "chaos resistance",
    "mana regeneration",
    "mana",
    "mana leech",
    "life regeneration",
    "physical damage",
    "attack speed",
]

[objective]
clear_dps_floor = 0.0

[[answers]]
ailment = "freeze"
kind = "charm"
item = "charm-freeze"

[config]
enemyDistance = 50
"#;
    let base_spec: BuildSpec = toml::from_str(base_toml).expect("parse staged attr test spec");
    let mut sup = common::lock_supervisor();
    let dir = tempdir().expect("tempdir");
    let plan_path = dir.path().join("plan.toml");
    let prov_path = dir.path().join("plan.provenance.json");
    let opts = OptimizeOptions {
        search: TreeSearchOptions {
            seed: 0,
            out_spec_path: Some(plan_path.clone()),
            ..Default::default()
        },
        skip_weapon_set_split: true,
        skip_anoint: true,
        ..Default::default()
    };

    let report = optimize_spec_with_supervisor(
        &mut sup,
        res,
        "staged-attr-repair-test.toml".to_string(),
        InputFormat::BuildSpecToml,
        &base_spec,
        &opts,
    )
    .expect("optimize run");

    assert!(
        report.passed,
        "target act6 should pass: {:?}",
        report
            .final_audit
            .as_ref()
            .map(|a| a.error_codes())
            .unwrap_or_default()
    );
    for s in &report.staged_audits {
        assert!(
            !s.errors
                .iter()
                .any(|e| e.code == "UNMET_ATTRIBUTE_REQUIREMENT"),
            "staged act {} still reports UNMET_ATTRIBUTE_REQUIREMENT: {:?}",
            s.milestone,
            s.errors
        );
    }

    let written = BuildSpec::from_file(&plan_path).expect("load written plan.toml");
    let prov = read_pick_provenance(&plan_path)
        .expect("read provenance")
        .expect("provenance sidecar present");
    let attr_choice = |s: &BuildSpec, nid: u32| -> Option<&'static str> {
        if s.tree.attributes.str.contains(&nid) {
            Some("str")
        } else if s.tree.attributes.dex.contains(&nid) {
            Some("dex")
        } else if s.tree.attributes.int.contains(&nid) {
            Some("int")
        } else {
            None
        }
    };
    for (nid, expected) in [
        (1140u32, "str"),
        (15507, "str"),
        (48401, "int"),
        (10909, "int"),
    ] {
        assert_eq!(attr_choice(&report.spec, nid), Some(expected));
        assert_eq!(attr_choice(&written, nid), Some(expected));
    }

    assert!(
        !report.staged_attribute_flips.is_empty(),
        "expected at least one staged attribute flip"
    );
    assert_eq!(
        prov.run.staged_attribute_flips,
        report.staged_attribute_flips
    );
    let kept: BTreeSet<u32> = [1140u32, 15507, 48401, 10909].into_iter().collect();
    let flipped_ids: BTreeSet<u32> = report
        .staged_attribute_flips
        .iter()
        .map(|f| f.node)
        .collect();
    for flip in &report.staged_attribute_flips {
        assert!(
            !kept.contains(&flip.node),
            "flipped kept node {}",
            flip.node
        );
        assert_eq!(attr_choice(&report.spec, flip.node), Some(flip.to.as_str()));
        assert_eq!(attr_choice(&written, flip.node), Some(flip.to.as_str()));
        let reason = prov
            .nodes
            .get(&flip.node)
            .expect("flipped node in provenance");
        assert_eq!(
            reason.attribute_by,
            Some(AttributeBy::Staged),
            "node {} flipped by staged repair must record AttributeBy::Staged",
            flip.node
        );
        let view = node_provenance_view(
            &prov_path,
            Some(&prov),
            common::shared_graph(),
            &written,
            flip.node,
        );
        assert!(!view.tree_changed, "node {} tree_changed", flip.node);
        assert!(
            view.why.contains("requirement is met"),
            "unexpected why for {}: {}",
            flip.node,
            view.why
        );
    }

    let pre_repair = &report.attributes.as_ref().expect("attributes stage").spec;
    for (&nid, reason) in &prov.nodes {
        let before = attr_choice(pre_repair, nid);
        let after = attr_choice(&written, nid);
        if before != after && !flipped_ids.contains(&nid) {
            assert_eq!(
                reason.attribute_by,
                Some(AttributeBy::StarterReconcile),
                "node {nid} changed {before:?} -> {after:?} without Staged or StarterReconcile"
            );
        }
    }
    assert_eq!(report.spec.tree.attributes, written.tree.attributes);
    for s in &report.staged_audits {
        let audit = audit_spec_with_supervisor(
            &mut sup,
            res,
            "<written-plan>".to_string(),
            InputFormat::BuildSpecToml,
            &written,
            &AuditOptions {
                milestone: Some(s.milestone.clone()),
                ..Default::default()
            },
        )
        .expect("re-audit written plan milestone");
        assert!(
            !audit.findings.iter().any(|f| {
                f.severity == FindingSeverity::Error && f.code == "UNMET_ATTRIBUTE_REQUIREMENT"
            }),
            "written plan still fails {} attributes: {:?}",
            s.milestone,
            audit.error_codes()
        );
    }
}

#[test]
fn derived_act_plan_disables_spirit_skills_it_cannot_pay_for() {
    let paths = common::workspace_paths();
    let db = common::open_db();
    let res = shared_audit_resources(&paths, &db);
    let mut sup = common::lock_supervisor();

    let mut spec = common::clean_act6_warrior_baseline();
    for (role, label, gem_id) in [
        (
            "spirit_buff",
            "Wind Dancer",
            "Metadata/Items/Gem/SkillGemWindDancer",
        ),
        (
            "herald",
            "Herald of Plague",
            "Metadata/Items/Gem/SkillGemHeraldOfPlague",
        ),
        (
            "spirit_buff",
            "Attrition",
            "Metadata/Items/Gem/SkillGemAttrition",
        ),
        (
            "herald",
            "Herald of Ash",
            "Metadata/Items/Gems/SkillGemHeraldOfAsh",
        ),
    ] {
        spec.skills.push(SkillGroup {
            role: role.to_string(),
            sets: vec![1],
            label: Some(label.to_string()),
            gems: vec![GemSpec {
                id: gem_id.to_string(),
                level: 14,
                ..Default::default()
            }],
            ..Default::default()
        });
    }

    let act1_report = audit_spec_with_supervisor(
        &mut sup,
        res,
        "<spirit-fit-test>".to_string(),
        InputFormat::BuildSpecToml,
        &spec,
        &AuditOptions {
            milestone: Some("act1".to_string()),
            ..Default::default()
        },
    )
    .expect("audit act1");

    assert!(
        !act1_report.has_finding_code("NEGATIVE_SPIRIT"),
        "derived act1 must not report NEGATIVE_SPIRIT: {:?}",
        act1_report.findings
    );
    assert!(
        !act1_report.has_finding_code("PRIMARY_SKILL_DISABLED_OR_ZERO_DPS"),
        "main socket group must stay enabled: {:?}",
        act1_report.findings
    );
    assert!(
        act1_report
            .headline_metrics
            .as_ref()
            .is_some_and(|m| m.full_dps > 0.0),
        "main socket group must keep positive FullDPS: {:?}",
        act1_report.headline_metrics
    );
    let fit_infos: Vec<_> = act1_report
        .findings
        .iter()
        .filter(|f| f.severity == FindingSeverity::Info && f.message.starts_with("Disabled "))
        .collect();
    assert_eq!(
        fit_infos.len(),
        1,
        "expected one Spirit-fit info finding, got: {:?}",
        act1_report.findings
    );
    let msg = &fit_infos[0].message;
    let pos_ash = msg.find("Herald of Ash");
    let pos_attr = msg.find("Attrition");
    let pos_plague = msg.find("Herald of Plague");
    assert!(
        matches!((pos_ash, pos_attr, pos_plague), (Some(a), Some(b), Some(c)) if a < b && b < c),
        "expected disabled groups highest index first (Herald of Ash, Attrition, Herald of Plague), got: {msg:?}"
    );
    assert!(
        !msg.contains("Wind Dancer") && !msg.contains("Leap Slam") && !msg.contains("Mace Strike"),
        "must not disable kept Spirit buff, non-reserving group, or main group: {msg:?}"
    );

    let act6_report = audit_spec_with_supervisor(
        &mut sup,
        res,
        "<spirit-fit-test>".to_string(),
        InputFormat::BuildSpecToml,
        &spec,
        &AuditOptions {
            milestone: Some("act6".to_string()),
            ..Default::default()
        },
    )
    .expect("audit act6");
    assert!(
        act6_report.has_finding_code("NEGATIVE_SPIRIT"),
        "target act6 milestone must not be silently fitted: {:?}",
        act6_report.findings
    );
    assert!(
        act6_report
            .findings
            .iter()
            .all(|f| !(f.severity == FindingSeverity::Info && f.message.starts_with("Disabled "))),
        "target act6 milestone must not emit Spirit-fit drop info: {:?}",
        act6_report.findings
    );
}

#[test]
fn test_optimize_keeps_attribute_choice_of_required_nodes() {
    let paths = common::workspace_paths();
    let db = common::open_db();
    let res = shared_audit_resources(&paths, &db);

    let mut spec = common::clean_act6_warrior_baseline();
    spec.tree.required = vec![1207, 7721, 13397, 32416];
    spec.tree
        .attributes
        .str
        .retain(|&id| id != 1207 && id != 13397);
    spec.tree.attributes.int = vec![1207, 13397];

    let mut sup = common::lock_supervisor();
    let opts = warrior_optimize_options(None);

    let report = optimize_spec_with_supervisor(
        &mut sup,
        res,
        "keep-required-attrs.toml".to_string(),
        InputFormat::BuildSpecToml,
        &spec,
        &opts,
    )
    .expect("optimize with required attribute picks");

    let attrs = report.attributes.as_ref().expect("attributes stage ran");
    for nid in [1207u32, 13397] {
        for (label, table) in [
            ("attributes.spec", &attrs.spec.tree.attributes),
            ("report.spec", &report.spec.tree.attributes),
        ] {
            assert!(
                table.int.contains(&nid) && !table.str.contains(&nid) && !table.dex.contains(&nid),
                "expected kept required node {nid} to stay on int in {label}, got str={:?} dex={:?} int={:?}",
                table.str,
                table.dex,
                table.int
            );
        }
    }
    assert!(
        attrs.changes_made > 0,
        "attribute stage should still optimize unkept nodes"
    );
    assert!(
        report.passed,
        "optimize should pass; findings={:?}",
        report
            .final_audit
            .as_ref()
            .map(|a| a.error_codes())
            .unwrap_or_default()
    );
}

#[test]
fn test_optimize_refuses_engine_unverified_by_default() {
    let paths = common::workspace_paths();
    let db = common::open_db();
    let res = shared_audit_resources(&paths, &db);

    let shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    let mut sup = common::lock_supervisor();

    let report = optimize_spec_with_supervisor(
        &mut sup,
        res,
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
}

#[test]
fn test_ascendancy_enumeration_selects_legal_verified_allocation() {
    let paths = common::workspace_paths();
    let db = common::open_db();
    let res = shared_audit_resources(&paths, &db);

    let mut warrior = clean_act6_warrior_required_only_spec();
    warrior.character.ascendancy = "Warrior1".to_string();

    let mut sup = common::lock_supervisor();
    let opts = SolveTreeOptions {
        search: TreeSearchOptions {
            seed: 11,
            ascendancy_mode: AscendancyMode::Enumerate,
            max_bundle_cost: 5,
            max_candidates_per_step: Some(24),
            max_main_points: Some(36),
            ..Default::default()
        },
        ..Default::default()
    };

    let rep = solve_tree_with_supervisor(
        &mut sup,
        res,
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
}

#[test]
fn test_cli_solve_tree_optimize_supports_and_sensitivity_json_contracts() {
    let tmp = tempdir().expect("tempdir");
    let spec_path = tmp.path().join("warrior_req_only.toml");
    let solved_out = tmp.path().join("warrior_solved.toml");
    let warrior = clean_act6_warrior_required_only_spec();
    write_buildspec_file(&warrior, &spec_path).expect("write temp warrior spec");

    let root = common::workspace_paths().root;

    let solve_json = common::run_cli_json(
        &root,
        &[
            "solve-tree",
            spec_path.to_str().unwrap(),
            "--seed",
            "7",
            "--backbone-only",
            "--out",
            solved_out.to_str().unwrap(),
        ],
    );
    assert_eq!(solve_json["solved"], true);
    assert_eq!(solve_json["seed"], 7);
    assert_eq!(solve_json["tree_legality"]["legal"], true);
    assert!(solve_json["upstream"]["pob2_rev"].as_str().is_some());
    assert!(solved_out.is_file(), "solve-tree --out must write file");
    let written_spec = BuildSpec::from_file(&solved_out).expect("reload solved spec");
    assert!(written_spec.tree.nodes.contains(&7721));
    assert!(written_spec.tree.nodes.contains(&32416));

    let shadow_path = common::fixture_path("regress/shadow_infiltrator_endgame.toml");
    let sup_json = common::run_cli_json(
        &root,
        &[
            "supports",
            shadow_path.to_str().unwrap(),
            "--group",
            "1",
            "--support",
            "Metadata/Items/Gems/SupportGemElementalFocus",
            "--support",
            "Metadata/Items/Gem/SupportGemConsideredCasting",
        ],
    );
    assert_eq!(sup_json["group_index"], 1);
    assert_eq!(sup_json["rankings"].as_array().map(Vec::len), Some(2));
    assert!(
        sup_json["rankings"][0]["combined_dps"]["delta"]
            .as_f64()
            .unwrap_or(0.0)
            > 0.0
    );
    assert!(sup_json["upstream"]["pob2_rev"].as_str().is_some());
}

#[test]
fn test_solve_tree_backbone_only_and_dual_ws_optimize_pipeline() {
    let paths = common::workspace_paths();
    let db = common::open_db();
    let res = shared_audit_resources(&paths, &db);

    let mut sup = common::lock_supervisor();

    let warrior = clean_act6_warrior_required_only_spec();
    let bb_rep = solve_tree_with_supervisor(
        &mut sup,
        res,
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

    let mut shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    if let Some(wand2) = shadow.items.iter_mut().find(|it| it.key == "wand-ws2") {
        wand2.raw.push_str("+24 to Intelligence\n");
    }
    let dual_rep = optimize_spec_with_supervisor(
        &mut sup,
        res,
        "shadow_infiltrator_endgame.toml".to_string(),
        InputFormat::BuildSpecToml,
        &shadow,
        &OptimizeOptions {
            search: TreeSearchOptions {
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
                ..Default::default()
            },
            anoint_options: AnointOptions {
                top_n: 3,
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
                && graph.node(id).is_some_and(|n| {
                    n.ascendancy_id.is_none() && !n.is_start_node() && !n.is_blighted
                })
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
            graph
                .neighbors(nid)
                .iter()
                .any(|nbr| frontier.contains(nbr)),
            "M15: prefix ending at allocation_order[{idx}]={nid} is disconnected from frontier"
        );
        frontier.insert(nid);
    }
}

#[test]
fn test_f10_c13_duelist1_ascendancy_enumeration_and_rule5b() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let db = common::open_db();

    let mut duelist = common::load_fixture_spec("regress/duelist_maa_triset.toml");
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
    duelist
        .tree
        .attributes
        .int
        .retain(|id| duelist.tree.nodes.contains(id));
    duelist
        .tree
        .attributes
        .str
        .retain(|id| duelist.tree.nodes.contains(id));
    duelist
        .tree
        .attributes
        .dex
        .retain(|id| duelist.tree.nodes.contains(id));

    let mut sup = common::lock_supervisor();

    let res = shared_audit_resources(&paths, &db);
    let rep_full = solve_tree_with_supervisor(
        &mut sup,
        res,
        "duelist_maa_triset.toml".to_string(),
        InputFormat::BuildSpecToml,
        &duelist,
        &SolveTreeOptions {
            search: TreeSearchOptions {
                ascendancy_mode: AscendancyMode::Enumerate,
                include_unverified_ascendancy: true,
                allow_unverified: true,
                ..Default::default()
            },
            backbone_only: true,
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
    assert!(
        !rep_full
            .tree_legality
            .has_code(ViolationCode::WeaponMasteryLimitExceeded)
    );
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

    let mut duelist_req50042 = duelist;
    duelist_req50042.tree.required = vec![11753, 50042];
    let rep_verified = solve_tree_with_supervisor(
        &mut sup,
        res,
        "duelist_maa_triset.toml".to_string(),
        InputFormat::BuildSpecToml,
        &duelist_req50042,
        &SolveTreeOptions {
            search: TreeSearchOptions {
                ascendancy_mode: AscendancyMode::Enumerate,
                include_unverified_ascendancy: false,
                allow_unverified: true,
                ..Default::default()
            },
            backbone_only: true,
            ..Default::default()
        },
    )
    .expect("C13: Duelist1 verified-only enumeration must also complete cleanly");
    assert!(rep_verified.solved);
    assert!(rep_verified.tree_legality.legal);
}

#[test]
fn test_f10_h14_lv92_full_115pt_1ws_2ws_and_witchhunter_weapon_master_and_m15_alloc_order() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let db = common::open_db();
    let res = shared_audit_resources(&paths, &db);

    let mut sup = common::lock_supervisor();
    let tmp = tempdir().expect("tempdir");

    let mut lv92_1ws = clean_act6_warrior_required_only_spec();
    lv92_1ws.meta.milestone = "endgame".to_string();
    lv92_1ws.character.level = 92;
    let out_1ws = tmp.path().join("lv92_1ws_solved.toml");
    let rep_1ws = solve_tree_with_supervisor(
        &mut sup,
        res,
        "lv92_1ws.toml".to_string(),
        InputFormat::BuildSpecToml,
        &lv92_1ws,
        &SolveTreeOptions {
            search: TreeSearchOptions {
                seed: 1,
                max_bundle_cost: 6,
                max_candidates_per_step: Some(8),
                out_spec_path: Some(out_1ws.clone()),
                ..Default::default()
            },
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
    assert_connected_allocation_order(graph, &rep_1ws.spec, false);
    let reloaded_1ws = BuildSpec::from_file(&out_1ws).expect("reload M15 output spec");
    assert_eq!(
        reloaded_1ws.tree.allocation_order, rep_1ws.spec.tree.allocation_order,
        "M15: allocation_order must be persisted verbatim to --out file"
    );

    let mut lv92_2ws = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    if let Some(wand2) = lv92_2ws.items.iter_mut().find(|it| it.key == "wand-ws2") {
        wand2.raw.push_str("+24 to Intelligence\n");
    }
    lv92_2ws.tree.nodes.clear();
    lv92_2ws.tree.weapon_set_1.clear();
    lv92_2ws.tree.weapon_set_2.clear();
    lv92_2ws.tree.required = vec![34300, 42151];

    let rep_2ws = solve_tree_with_supervisor(
        &mut sup,
        res,
        "lv92_2ws.toml".to_string(),
        InputFormat::BuildSpecToml,
        &lv92_2ws,
        &SolveTreeOptions {
            search: TreeSearchOptions {
                seed: 2,
                max_bundle_cost: 6,
                max_candidates_per_step: Some(8),
                allow_unverified: true,
                weapon_set_split_options: WeaponSetSplitOptions {
                    max_rounds: 2,
                    max_branch_size: 4,
                    max_expansion_candidates_per_set: 12,
                    max_paired_branches: 4,
                    ..Default::default()
                },
                ..Default::default()
            },
            run_weapon_set_split: true,
            ..Default::default()
        },
    )
    .expect("H14 Lv92 2-WS solve_tree");

    assert!(rep_2ws.solved);
    assert!(rep_2ws.tree_legality.legal);
    assert_eq!(
        rep_2ws.tree_legality.budget.total_points_used,
        115,
        "H14: Lv92 2-WS must spend full 115 passive points (`main_set0={} + max_ws={}`)",
        rep_2ws.tree_legality.budget.main_set0_used,
        rep_2ws.tree_legality.budget.max_weapon_set_used
    );
    assert_connected_allocation_order(graph, &rep_2ws.spec, false);

    let mut wh = lv92_1ws;
    wh.character.class = "Mercenary".to_string();
    wh.character.ascendancy = "Mercenary2".to_string();
    wh.meta.core_mechanics = vec!["passive:8272".to_string()];
    wh.tree.required = vec![8272];
    wh.items.push(common::make_item(
        "mace-ws2",
        Some("Weapon 1 Swap"),
        "Rarity: RARE\nDoom Breaker\nTorment Club\nQuality: 10\nImplicits: 0\n95% increased Physical Damage\nAdds 16 to 28 Physical Damage\n14% increased Attack Speed\n",
    ));
    if let Some(amulet) = wh.items.iter_mut().find(|it| it.key == "amulet") {
        amulet
            .raw
            .push_str("\n+35 to all Attributes\n+25% to all Elemental Resistances\n");
    }

    let rep_wh = solve_tree_with_supervisor(
        &mut sup,
        res,
        "witchhunter_wm.toml".to_string(),
        InputFormat::BuildSpecToml,
        &wh,
        &SolveTreeOptions {
            search: TreeSearchOptions {
                seed: 3,
                max_bundle_cost: 6,
                max_candidates_per_step: Some(8),
                ..Default::default()
            },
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
}

#[test]
fn test_f10_h20_pre_stage1_engine_unverified_refusal() {
    let paths = common::workspace_paths();
    let db = common::open_db();
    let res = shared_audit_resources(&paths, &db);

    let mut shadow = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    shadow.tree.nodes.clear();
    shadow.tree.weapon_set_1.clear();
    shadow.tree.weapon_set_2.clear();
    shadow.tree.required = vec![34300, 42151];

    let mut sup = common::lock_supervisor();

    let solve_rep = solve_tree_with_supervisor(
        &mut sup,
        res,
        "shadow_unverified.toml".to_string(),
        InputFormat::BuildSpecToml,
        &shadow,
        &SolveTreeOptions {
            search: TreeSearchOptions {
                ascendancy_mode: AscendancyMode::Enumerate,
                allow_unverified: false,
                ..Default::default()
            },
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
}

#[test]
fn test_f10_m17_exploration_noise_validation_cli_and_lib() {
    let tmp = tempdir().expect("tempdir");
    let spec_path = tmp.path().join("warrior_req_only.toml");
    let warrior = clean_act6_warrior_required_only_spec();
    write_buildspec_file(&warrior, &spec_path).expect("write temp warrior spec");

    let paths = common::workspace_paths();
    let root = &paths.root;

    for (subcmd, bad) in [("solve-tree", "-0.05"), ("optimize", "0.26")] {
        let out = common::poe2lab_cmd()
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

    for bad in [-0.01_f64, 0.2501_f64, f64::NAN, f64::INFINITY] {
        let solve_err = run_solve_tree(
            &paths,
            spec_path.to_str().unwrap(),
            &SolveTreeOptions {
                search: TreeSearchOptions {
                    exploration_noise: bad,
                    ..Default::default()
                },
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
                search: TreeSearchOptions {
                    exploration_noise: bad,
                    ..Default::default()
                },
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

#[test]
fn test_optimize_records_pick_provenance_and_flags_later_edits() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let db = common::open_db();
    let res = shared_audit_resources(&paths, &db);
    let base_spec = clean_act6_warrior_required_only_spec();
    let mut sup = common::lock_supervisor();
    let dir = tempdir().expect("tempdir");
    let plan_path = dir.path().join("plan.toml");

    let opts = warrior_optimize_options(Some(plan_path.clone()));

    let report = optimize_spec_with_supervisor(
        &mut sup,
        res,
        "m5-act6-warrior.toml".to_string(),
        InputFormat::BuildSpecToml,
        &base_spec,
        &opts,
    )
    .expect("optimize run");

    let prov = read_pick_provenance(&plan_path)
        .expect("read plan.provenance.json")
        .expect("sidecar file must exist");
    assert_eq!(report.provenance.as_ref(), Some(&prov));

    assert_eq!(prov.run.seed, 20261212);
    assert_eq!(prov.run.upstream, report.upstream);
    assert!(!prov.run.poe2lab_rev.is_empty());
    assert_eq!(
        prov.run.audit.as_ref().expect("run.audit present").passed,
        report.passed
    );
    assert_eq!(prov.run.profile, "balanced");
    assert_eq!(prov.run.milestone, "act6");

    let allocated: BTreeSet<u32> = report
        .spec
        .tree
        .nodes
        .iter()
        .chain(report.spec.tree.weapon_set_1.iter())
        .chain(report.spec.tree.weapon_set_2.iter())
        .chain(report.spec.tree.weapon_set_3.iter())
        .copied()
        .collect();
    let prov_keys: BTreeSet<u32> = prov.nodes.keys().copied().collect();
    assert_eq!(prov_keys, allocated);
    assert!(
        prov.nodes
            .values()
            .all(|r| r.kind != ReasonKind::Unexplained),
        "no node may be unexplained: {:?}",
        prov.nodes
            .iter()
            .filter(|(_, r)| r.kind == ReasonKind::Unexplained)
            .collect::<Vec<_>>()
    );
    for req in [7721u32, 32416] {
        let entry = prov.nodes.get(&req).expect("required node in provenance");
        assert_eq!(entry.kind, ReasonKind::Required);
        assert_eq!(entry.source.as_deref(), Some("spec"));
    }

    let steps = &report
        .greedy_fill
        .as_ref()
        .expect("greedy_fill present")
        .steps;
    for s in steps {
        if !allocated.contains(&s.target_node_id) {
            continue;
        }
        let last_step = steps
            .iter()
            .filter(|cand| cand.added_nodes.contains(&s.target_node_id))
            .map(|cand| cand.step)
            .max()
            .expect("target appears in at least one step");
        let entry = &prov.nodes[&s.target_node_id];
        assert_eq!(entry.kind, ReasonKind::Greedy);
        assert_eq!(entry.step, Some(last_step));
    }
    for (&nid, entry) in &prov.nodes {
        if entry.kind == ReasonKind::Travel {
            let step_no = entry.step.expect("travel step");
            let target = entry.target.expect("travel target");
            let step_rec = steps
                .iter()
                .find(|s| s.step == step_no)
                .expect("travel step exists");
            assert!(step_rec.added_nodes.contains(&nid));
            assert_eq!(step_rec.target_node_id, target);
        }
    }

    assert!(serde_json::to_vec(&prov).expect("serialize").len() < 8192);

    let mut edited = BuildSpec::from_file(&plan_path).expect("load written plan.toml");
    let removed_id = prov
        .nodes
        .iter()
        .filter(|(id, r)| r.kind == ReasonKind::Greedy && allocated.contains(id))
        .max_by_key(|(_, r)| r.step.unwrap_or(0))
        .map(|(&id, _)| id)
        .expect("at least one greedy node");
    edited.tree.nodes.retain(|&id| id != removed_id);
    let class_start = graph
        .class(&edited.character.class)
        .expect("warrior class")
        .start_node_id;
    let added_id = graph
        .neighbors(class_start)
        .iter()
        .copied()
        .find(|id| !allocated.contains(id))
        .expect("unallocated neighbor of class start");
    edited.tree.nodes.push(added_id);
    let edited_path = dir.path().join("edited.toml");
    write_buildspec_file(&edited, &edited_path).expect("write edited.toml");
    let edited_prov_path = dir.path().join("edited.provenance.json");
    std::fs::copy(dir.path().join("plan.provenance.json"), &edited_prov_path)
        .expect("copy sidecar");

    let removed_view =
        node_provenance_view(&edited_prov_path, Some(&prov), graph, &edited, removed_id);
    assert_eq!(removed_view.status, ProvenanceStatus::RemovedAfterRun);
    assert!(
        removed_view.why.starts_with("Removed after the run"),
        "unexpected removed why: {}",
        removed_view.why
    );
    assert!(removed_view.tree_changed);

    let added_view = node_provenance_view(&edited_prov_path, Some(&prov), graph, &edited, added_id);
    assert_eq!(added_view.status, ProvenanceStatus::AddedAfterRun);
    assert!(added_view.tree_changed);

    let req_view = node_provenance_view(&edited_prov_path, Some(&prov), graph, &edited, 7721);
    assert_eq!(req_view.status, ProvenanceStatus::Recorded);
    assert_eq!(req_view.why, "Required by the plan (tree.required)");
    assert!(req_view.tree_changed);
}

#[test]
fn test_optimize_out_description_states_failed_run_and_replaces_old_status() {
    let paths = common::workspace_paths();
    let db = common::open_db();
    let res = shared_audit_resources(&paths, &db);
    let mut base = clean_act6_warrior_required_only_spec();
    base.objective.clear_dps_floor = 1e9;
    base.meta.description = Some(
        "poe2lab optimize (act6 balanced, seed 1): PASS. FullDPS 1, TotalEHP 1, 46/85 points.\nWarrior mace and shield test plan"
            .to_string(),
    );
    let mut sup = common::lock_supervisor();
    let dir = tempdir().expect("tempdir");
    let plan_path = dir.path().join("plan.toml");

    let opts = warrior_optimize_options(Some(plan_path.clone()));

    let report = optimize_spec_with_supervisor(
        &mut sup,
        res,
        "m5-act6-warrior.toml".to_string(),
        InputFormat::BuildSpecToml,
        &base,
        &opts,
    )
    .expect("optimize run");

    assert!(!report.passed && report.audit_passed);

    let written = BuildSpec::from_file(&plan_path).expect("load written plan.toml");
    let desc = written
        .meta
        .description
        .as_deref()
        .expect("written description present");
    let lines: Vec<&str> = desc.lines().collect();
    assert_eq!(lines.len(), 2, "expected 2 lines, got: {desc:?}");
    assert!(
        lines[0].starts_with("poe2lab optimize (act6 balanced, seed 20261212): FAIL, clear DPS ")
            && lines[0].contains("below floor 1000000000"),
        "unexpected status line: {:?}",
        lines[0]
    );
    assert_eq!(lines[1], "Warrior mace and shield test plan");
    assert!(
        !desc.contains("PASS"),
        "unexpected PASS in description: {desc:?}"
    );
    assert_eq!(report.spec.meta.description, written.meta.description);
}

#[test]
fn test_greedy_attribute_target_keeps_tree_unchanged() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let db = common::open_db();
    let res = shared_audit_resources(&paths, &db);
    let base_spec = clean_act6_warrior_required_only_spec();
    let mut sup = common::lock_supervisor();
    let dir = tempdir().expect("tempdir");
    let plan_path = dir.path().join("plan.toml");
    let prov_path = dir.path().join("plan.provenance.json");

    let opts = OptimizeOptions {
        search: TreeSearchOptions {
            seed: 1,
            exploration_noise: 0.25,
            max_bundle_cost: 6,
            max_candidates_per_step: Some(36),
            max_main_points: Some(24),
            out_spec_path: Some(plan_path.clone()),
            ..Default::default()
        },
        anoint_options: AnointOptions {
            top_n: 1,
            verify_top_with_tier_c: false,
            ..Default::default()
        },
        skip_weapon_set_split: true,
        ..Default::default()
    };

    optimize_spec_with_supervisor(
        &mut sup,
        res,
        "m5-act6-warrior.toml".to_string(),
        InputFormat::BuildSpecToml,
        &base_spec,
        &opts,
    )
    .expect("optimize run");

    let written = BuildSpec::from_file(&plan_path).expect("load written plan.toml");
    let prov = read_pick_provenance(&plan_path)
        .expect("read plan.provenance.json")
        .expect("sidecar file must exist");

    let (&attr_nid, attr_reason) = prov
        .nodes
        .iter()
        .find(|(nid, r)| {
            r.kind == ReasonKind::Greedy
                && graph
                    .resolve_node_ref(**nid, Some("Warrior"), None)
                    .is_some_and(|n| n.is_generic_attribute)
        })
        .expect("expected a greedy-targeted generic attribute node");

    let written_attr = if written.tree.attributes.str.contains(&attr_nid) {
        "str"
    } else if written.tree.attributes.dex.contains(&attr_nid) {
        "dex"
    } else if written.tree.attributes.int.contains(&attr_nid) {
        "int"
    } else {
        panic!("written spec has no attribute override for node {attr_nid}");
    };

    assert_eq!(
        attr_reason.attribute.as_deref(),
        Some(written_attr),
        "greedy attribute node {attr_nid} must record written spec's attribute choice"
    );
    assert!(attr_reason.attribute_by.is_some());

    let attr_view = node_provenance_view(&prov_path, Some(&prov), graph, &written, attr_nid);
    assert!(
        !attr_view.tree_changed,
        "freshly written plan must report tree_changed=false for greedy attribute node {attr_nid}: {attr_view:?}"
    );
    assert!(
        !attr_view.why.contains("changed"),
        "greedy attribute node why must not contain a changed suffix: {}",
        attr_view.why
    );

    let req_view = node_provenance_view(&prov_path, Some(&prov), graph, &written, 7721);
    assert!(
        !req_view.tree_changed,
        "freshly written plan must report tree_changed=false for required node 7721: {req_view:?}"
    );
}
