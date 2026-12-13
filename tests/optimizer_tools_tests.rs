use std::collections::BTreeSet;
use std::path::PathBuf;

use poe2lab::buildspec::{BuildSpec, GemSpec, ItemSpec, MilestoneContext, SkillGroup};
use poe2lab::config::WorkspacePaths;
use poe2lab::db::{CoverageOverallStatus, IndexDb, SCHEMA_VERSION, default_db_path};
use poe2lab::guardrails::{GuardrailsFile, MilestonesFile, OutputKeyRegistry};
use poe2lab::optimizer::{
    AnointMetric, AnointOptions, ProbeCategory, SensitivityOptions, SensitivityProbe,
    SupportRankMetric, SupportRankOptions, apply_anoint_line_to_item_raw, can_support_skill_types,
    compatible_supports_for_group, default_sensitivity_probes, does_type_expression_match,
    load_anointable_notables, propose_anoints, rank_supports, run_sensitivity_report,
};
use poe2lab::pob::PobSupervisor;
use poe2lab::tree::{
    EngineTreeGrants, PassiveGraph, WeaponSetSplitOptions, enumerate_set0_leaf_branches,
    optimize_weapon_set_split, validate_tree,
};

fn workspace_paths() -> WorkspacePaths {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    WorkspacePaths::discover(Some(&root)).expect("discover workspace paths")
}

fn fixture_spec(name: &str) -> BuildSpec {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("regress")
        .join(name);
    BuildSpec::from_file(&path).expect("load fixture BuildSpec")
}

// ---------------------------------------------------------------------------
// 1. Fast unit & DB ground-truth tests (no worker boot required)
// ---------------------------------------------------------------------------

#[test]
fn anoint_db_loads_all_recipe_notables_and_excludes_non_notables() {
    let paths = workspace_paths();
    let db = IndexDb::open_readonly(&default_db_path(&paths)).expect("open data/poe2.db");

    let anointables = load_anointable_notables(&db).expect("load anointable notables");
    assert_eq!(
        anointables.len(),
        958,
        "expected exactly 958 anointable notables in 1.0 poe2.db"
    );

    for cand in &anointables {
        assert!(
            !cand.recipe.is_empty(),
            "notable {} ({}) must carry non-empty emotion recipe",
            cand.node_id,
            cand.name
        );
        assert_eq!(
            cand.recipe.len(),
            3,
            "notable {} ({}) recipe should have 3 distilled emotions, got {:?}",
            cand.node_id,
            cand.name,
            cand.recipe
        );
    }

    // Blighted anoint-only notable (Kaom's Blessing, 3663) must be present.
    let kaoms = anointables
        .iter()
        .find(|c| c.node_id == 3663)
        .expect("Kaom's Blessing (3663) must be in anointable notables");
    assert!(kaoms.is_blighted);
    assert_eq!(kaoms.name, "Kaom's Blessing");

    // Non-notables carrying recipes (Zarokh's Gift socket 11184, small passive 57617) must be excluded.
    assert!(
        anointables.iter().all(|c| c.node_id != 11184),
        "Zarokh's Gift (jewel socket) must not be proposed as an anointable notable"
    );
    assert!(
        anointables.iter().all(|c| c.node_id != 57617),
        "small passive 57617 must not be proposed as an anointable notable"
    );

    // Full-coverage count matches §2.5 / poe2.db ground truth.
    let full_count = anointables
        .iter()
        .filter(|c| c.coverage_status == CoverageOverallStatus::Full)
        .count();
    assert!(
        full_count >= 600,
        "expected >=600 full-coverage anointable notables, got {full_count}"
    );
}

#[test]
fn support_type_expression_and_compatibility_match_pob2_rules() {
    let spell_hit: BTreeSet<String> = ["Spell", "Hit", "Fire", "Projectile", "Area"]
        .into_iter()
        .map(ToString::to_string)
        .collect();
    assert!(does_type_expression_match(
        &["Hit".into(), "Spell".into(), "AND".into()],
        &spell_hit,
        None
    ));
    assert!(!does_type_expression_match(
        &["Attack".into(), "Bow".into(), "AND".into()],
        &spell_hit,
        None
    ));
    assert!(does_type_expression_match(
        &["Melee".into(), "Spell".into(), "OR".into()],
        &spell_hit,
        None
    ));
    assert!(does_type_expression_match(
        &["Channel".into(), "NOT".into()],
        &spell_hit,
        None
    ));
    assert!(!does_type_expression_match(
        &["Fire".into(), "NOT".into()],
        &spell_hit,
        None
    ));

    let paths = workspace_paths();
    let db = IndexDb::open_readonly(&default_db_path(&paths)).expect("open data/poe2.db");

    // Fireball group (WS1) on Shadow fixture.
    let shadow = fixture_spec("shadow_infiltrator_endgame.toml");
    let fb_scan =
        compatible_supports_for_group(&db, &shadow.skills[0], None, true).expect("scan Fireball");
    assert_eq!(fb_scan.total_supports_in_db, 658);
    assert!(
        fb_scan.compatible.len() >= 30 && fb_scan.compatible.len() < 300,
        "expected reasonable compatible subset for Fireball, got {}",
        fb_scan.compatible.len()
    );

    let fb_ids: BTreeSet<&str> = fb_scan
        .compatible
        .iter()
        .map(|s| s.gem_id.as_str())
        .collect();
    // Elemental Focus and Considered Casting can support Fireball and are not yet socketed in group 1.
    assert!(fb_ids.contains("Metadata/Items/Gems/SupportGemElementalFocus"));
    assert!(fb_ids.contains("Metadata/Items/Gem/SupportGemConsideredCasting"));
    // Already-socketed Controlled Destruction must be skipped.
    assert!(!fb_ids.contains("Metadata/Items/Gems/SupportGemControlledDestruction"));
    // Melee/Bow/Curse-only supports must be rejected.
    assert!(!fb_ids.contains("Metadata/Items/Gems/SupportGemHeavySwing"));
    assert!(!fb_ids.contains("Metadata/Items/Gem/SupportGemAlignment"));
    assert!(!fb_ids.contains("Metadata/Items/Gem/SupportGemAbidingHex"));
    // Conditional supports should be flagged via index.
    assert!(
        fb_scan
            .compatible
            .iter()
            .any(|s| s.conditional_padding && !s.conditional_lines.is_empty()),
        "expected at least one conditional-padding support flagged in Fireball scan"
    );

    // Cyclone group (WS2) on Duelist fixture: accepts Melee supports, rejects Spell-only supports.
    let duelist = fixture_spec("duelist_maa_triset.toml");
    let cyc_scan =
        compatible_supports_for_group(&db, &duelist.skills[1], None, true).expect("scan Cyclone");
    let cyc_ids: BTreeSet<&str> = cyc_scan
        .compatible
        .iter()
        .map(|s| s.gem_id.as_str())
        .collect();
    assert!(!cyc_ids.contains("Metadata/Items/Gems/SupportGemControlledDestruction"));
    assert!(!cyc_ids.contains("Metadata/Items/Gem/SupportGemConsideredCasting"));
    assert!(!cyc_ids.contains("Metadata/Items/Gems/SupportGemHeavySwing")); // already socketed

    // H18 (Minion skills): Skeletal Sniper uses `minion_skill_types` (`Attack`, `Projectile`, ...)
    // for Rapid Attacks I & Multishot I, while excluding `ignore_minion_types` supports like Close Combat I.
    let sniper_group = SkillGroup {
        role: "boss".to_string(),
        enabled: true,
        sets: vec![1],
        full_dps: true,
        gems: vec![GemSpec {
            id: "Metadata/Items/Gems/SkillGemSkeletalSniper".to_string(),
            level: 20,
            ..Default::default()
        }],
        ..Default::default()
    };
    let sniper_scan = compatible_supports_for_group(&db, &sniper_group, None, true)
        .expect("scan Skeletal Sniper");
    let sniper_ids: BTreeSet<&str> = sniper_scan
        .compatible
        .iter()
        .map(|s| s.gem_id.as_str())
        .collect();
    assert!(
        sniper_ids.contains("Metadata/Items/Gems/SupportGemMartialTempo"),
        "Rapid Attacks I must be compatible with Skeletal Sniper via minion_skill_types"
    );
    assert!(
        sniper_ids.contains("Metadata/Items/Gems/SupportGemScattershot"),
        "Multishot I must be compatible with Skeletal Sniper via minion_skill_types"
    );
    assert!(
        !sniper_ids.contains("Metadata/Items/Gems/SupportGemCloseCombat"),
        "Close Combat I has ignore_minion_types=true and must not match Skeletal Sniper"
    );
    let rapid_cand = sniper_scan
        .compatible
        .iter()
        .find(|s| s.gem_id == "Metadata/Items/Gems/SupportGemMartialTempo")
        .expect("Rapid Attacks I candidate");
    let minion_only_attack: BTreeSet<String> = ["Attack".to_string()].into_iter().collect();
    let base_minion_skill: BTreeSet<String> = ["Minion".to_string()].into_iter().collect();
    assert!(can_support_skill_types(
        rapid_cand,
        &base_minion_skill,
        Some(&minion_only_attack)
    ));
    let mut ignore_minion_cand = rapid_cand.clone();
    ignore_minion_cand.ignore_minion_types = true;
    assert!(!can_support_skill_types(
        &ignore_minion_cand,
        &base_minion_skill,
        Some(&minion_only_attack)
    ));

    // H18 (Multi-active Meta groups): [Cast on Critical, Fireball] evaluates each active effect
    // separately (and applies CoC's internal Triggered tag to Fireball, not MetaCastOnCritPlayer).
    let coc_fb_group = SkillGroup {
        role: "boss".to_string(),
        enabled: true,
        sets: vec![1],
        full_dps: true,
        gems: vec![
            GemSpec {
                id: "Metadata/Items/Gems/SkillGemCastOnCritical".to_string(),
                level: 20,
                ..Default::default()
            },
            GemSpec {
                id: "Metadata/Items/Gem/SkillGemFireball".to_string(),
                level: 20,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let coc_scan = compatible_supports_for_group(&db, &coc_fb_group, None, true)
        .expect("scan [CoC, Fireball]");
    let coc_ids: BTreeSet<&str> = coc_scan
        .compatible
        .iter()
        .map(|s| s.gem_id.as_str())
        .collect();
    for expected_id in [
        "Metadata/Items/Gems/SupportGemLifetap",
        "Metadata/Items/Gems/SupportGemIceBite",
        "Metadata/Items/Gem/SupportGemInnervate",
        "Metadata/Items/Gems/SupportGemInspiration",
        "Metadata/Items/Gems/SupportGemAtaluiBloodletting",
        "Metadata/Items/Gems/SupportGemPinpointCritical",
        "Metadata/Items/Gems/SupportGemElementalFocus",
        "Metadata/Items/Gems/SupportGemMagnifiedEffect",
    ] {
        assert!(
            coc_ids.contains(expected_id),
            "{expected_id} must be compatible with [Cast on Critical, Fireball]"
        );
    }
    assert!(
        !coc_ids.contains("Metadata/Items/Gems/SupportGemUnleash"),
        "Unleash excludes Triggered and must not support triggered Fireball in CoC"
    );
    assert!(
        !coc_ids.contains("Metadata/Items/Gem/SupportGemConsideredCasting"),
        "Considered Casting excludes Triggered and must not support triggered Fireball in CoC"
    );
    assert!(!coc_ids.contains("Metadata/Items/Gems/SupportGemHeavySwing"));

    // H18 (`cannot_be_supported`): Abyssal Apparition yields zero compatible supports.
    let un_sup_group = SkillGroup {
        role: "clear_primary".to_string(),
        enabled: true,
        sets: vec![1],
        gems: vec![GemSpec {
            id: "Metadata/Items/Gem/SkillGemTriggeredAbyssalApparition".to_string(),
            level: 20,
            ..Default::default()
        }],
        ..Default::default()
    };
    let un_sup_scan = compatible_supports_for_group(&db, &un_sup_group, None, true)
        .expect("scan cannot_be_supported skill");
    assert!(
        un_sup_scan.compatible.is_empty(),
        "cannot_be_supported gem must accept zero supports, got {}",
        un_sup_scan.compatible.len()
    );
}

#[test]
fn anoint_item_text_utf8_and_tag_handling() {
    // 1. Non-ASCII item lines spanning byte index 10 must never panic.
    let utf8_raw = "\
Rarity: RARE
aaaaaaaaaéxx Amulet
Solar Amulet
Implicits: 2
{enchant}Allocates The Mórrigan's Balance
+15 to Spirit
+85 to maximum Life
";
    let updated_utf8 = apply_anoint_line_to_item_raw(utf8_raw, "Stormcharged");
    assert!(updated_utf8.contains("aaaaaaaaaéxx Amulet"));
    assert!(updated_utf8.contains("Implicits: 2\n"));
    assert!(updated_utf8.contains("{enchant}Allocates Stormcharged\n"));
    assert!(!updated_utf8.contains("Mórrigan"));

    // 2. Replace PoB2 `{enchant}`, `{crafted}`, `{implicit}`, and clipboard `(enchant)`/`(implicit)`
    //    in-place while preserving `Implicits: N`.
    for existing_line in [
        "{enchant}Allocates Stormcharged",
        "{crafted}Allocates Stormcharged",
        "{implicit}Allocates Stormcharged",
        "Allocates Stormcharged (enchant)",
        "Allocates Stormcharged (implicit)",
    ] {
        let raw = format!(
            "Rarity: RARE\nDusk Pendant\nSolar Amulet\nImplicits: 2\n{existing_line}\n+15 to Spirit\n+85 to maximum Life\n"
        );
        let replaced = apply_anoint_line_to_item_raw(&raw, "Dimensional Weakspot");
        assert!(
            replaced.contains("Implicits: 2\n{enchant}Allocates Dimensional Weakspot\n+15 to Spirit\n+85 to maximum Life\n"),
            "unexpected replacement output for '{existing_line}':\n{replaced}"
        );
        assert_eq!(
            replaced.matches("Allocates ").count(),
            1,
            "must never leave duplicate Allocates lines:\n{replaced}"
        );
    }

    // 3. Adding a new anoint when none exists increments `Implicits: N` and places `{enchant}` inside.
    let clean_raw = "\
Rarity: RARE
Dusk Pendant
Solar Amulet
Implicits: 1
+15 to Spirit
+85 to maximum Life
";
    let added = apply_anoint_line_to_item_raw(clean_raw, "Stormcharged");
    assert_eq!(
        added,
        "Rarity: RARE\nDusk Pendant\nSolar Amulet\nImplicits: 2\n{enchant}Allocates Stormcharged\n+15 to Spirit\n+85 to maximum Life\n"
    );

    // 4. Removing duplicate anoint lines decrements `Implicits: N` accurately.
    let dup_raw = "\
Rarity: RARE
Dusk Pendant
Solar Amulet
Implicits: 3
{enchant}Allocates Stormcharged
Allocates Dimensional Weakspot (enchant)
+15 to Spirit
+85 to maximum Life
";
    let deduped = apply_anoint_line_to_item_raw(dup_raw, "Raw Power");
    assert_eq!(
        deduped,
        "Rarity: RARE\nDusk Pendant\nSolar Amulet\nImplicits: 2\n{enchant}Allocates Raw Power\n+15 to Spirit\n+85 to maximum Life\n"
    );

    // 5. Pure clipboard item without `Implicits:` header replaces `(enchant)` in-place cleanly.
    let clip_raw = "\
Item Class: Amulets
Rarity: RARE
Dusk Pendant
Solar Amulet
--------
Item Level: 75
--------
Allocates Stormcharged (enchant)
--------
+15 to Spirit (implicit)
--------
+85 to maximum Life
";
    let clip_updated = apply_anoint_line_to_item_raw(clip_raw, "Dimensional Weakspot");
    assert!(clip_updated.contains("{enchant}Allocates Dimensional Weakspot\n"));
    assert!(!clip_updated.contains("Stormcharged"));
    assert!(!clip_updated.contains("Implicits:"));
}

#[test]
fn set0_leaf_branch_enumeration_only_emits_strictly_legal_moves() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load passive graph");
    let shadow = fixture_spec("shadow_infiltrator_endgame.toml");
    let ctx = MilestoneContext::for_milestone("endgame").expect("endgame ctx");
    let grants = EngineTreeGrants::infer_from_tree(&graph, &shadow);

    let ws1_branches = enumerate_set0_leaf_branches(&graph, &shadow, &grants, 1, 6, true);
    let ws2_branches = enumerate_set0_leaf_branches(&graph, &shadow, &grants, 2, 6, true);
    assert!(
        !ws1_branches.is_empty() && !ws2_branches.is_empty(),
        "expected movable Set 0 leaf branches for both WS1 and WS2"
    );

    let required: BTreeSet<u32> = shadow.tree.required.iter().copied().collect();
    for (ws, branches) in [(1u8, ws1_branches), (2u8, ws2_branches)] {
        for branch in branches {
            assert!(!branch.node_ids.is_empty() && branch.node_ids.len() <= 6);
            for &nid in &branch.node_ids {
                let node = graph.node(nid).expect("node exists");
                assert!(
                    !node.is_global_only(),
                    "global-only node {nid} must never appear in movable leaf branch"
                );
                assert!(
                    !required.contains(&nid),
                    "protected required node {nid} must not appear in movable leaf branch"
                );
            }

            // Moving this branch from Set 0 -> ws must remain 100% legal under validate_tree.
            let mut trial = shadow.clone();
            let bset: BTreeSet<u32> = branch.node_ids.iter().copied().collect();
            trial.tree.nodes.retain(|n| !bset.contains(n));
            if ws == 1 {
                trial
                    .tree
                    .weapon_set_1
                    .extend(branch.node_ids.iter().copied());
            } else {
                trial
                    .tree
                    .weapon_set_2
                    .extend(branch.node_ids.iter().copied());
            }
            let trial_grants = EngineTreeGrants::infer_from_tree(&graph, &trial);
            let report = validate_tree(&graph, &trial, &ctx, &trial_grants);
            assert!(
                report.legal,
                "moving enumerated leaf branch {:?} to WS{ws} produced illegal tree: {:?}",
                branch.node_ids, report.violations
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Live PoB2 Worker Integration Tests
// ---------------------------------------------------------------------------

#[test]
fn weapon_set_split_respects_legality_pass5_swap_safety_and_is_deterministic() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load graph");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output keys");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails");
    let balanced = guardrails.get("balanced").expect("balanced profile");

    let mut sup = PobSupervisor::with_defaults(paths.clone()).expect("spawn worker");

    // Start from the Shadow Infiltrator fixture (WS1 Fireball + WS2 Ice Nova), fixing WS2's
    // wand Intelligence (+24 Int) so the baseline satisfies Pass 5 attribute requirements on
    // both weapon sets. Also verify that the raw fixture (with WS2 Int 137 < ReqInt 157)
    // is strictly rejected by Pass 5 guardrails!
    let raw_shadow = fixture_spec("shadow_infiltrator_endgame.toml");
    let mut shadow = raw_shadow.clone();
    let wand_ws2 = shadow
        .items
        .iter_mut()
        .find(|it| it.key == "wand-ws2")
        .expect("wand-ws2");
    wand_ws2.raw.push_str("+24 to Intelligence\n");

    let opts = WeaponSetSplitOptions {
        max_rounds: 2,
        max_branch_size: 4,
        max_expansion_candidates_per_set: 20,
        max_paired_branches: 5,
        ..Default::default()
    };

    // Guardrail check: raw fixture has WS2 Int deficit (137 < 157), so Pass 5 must block moves
    // that fail to satisfy attribute requirements on WS2.
    let blocked_rep = optimize_weapon_set_split(
        &paths,
        &mut sup,
        &graph,
        &keys,
        &milestones,
        &guardrails,
        &raw_shadow,
        &WeaponSetSplitOptions {
            max_rounds: 1,
            ..opts.clone()
        },
    )
    .expect("blocked weapon-set split");
    assert!(
        !blocked_rep.applied,
        "weapon-set split must not accept moves when WS2 attribute floor is unmet"
    );

    let report1 = optimize_weapon_set_split(
        &paths,
        &mut sup,
        &graph,
        &keys,
        &milestones,
        &guardrails,
        &shadow,
        &opts,
    )
    .expect("weapon-set split run 1");

    assert!(report1.tier_c_verified);
    assert!(
        report1.tree_legality.legal,
        "output tree must be strictly legal: {:?}",
        report1.tree_legality.violations
    );
    assert_eq!(report1.active_weapon_sets, vec![1, 2]);
    assert!(
        report1.tree_legality.budget.weapon_set_1_used
            <= report1.tree_legality.budget.weapon_set_cap,
        "WS1 points must stay within Q + C cap"
    );
    assert!(
        report1.tree_legality.budget.weapon_set_2_used
            <= report1.tree_legality.budget.weapon_set_cap,
        "WS2 points must stay within Q + C cap"
    );
    assert!(
        report1.applied && !report1.moves.is_empty(),
        "expected weapon-set split to find improving legal WS1/WS2 moves"
    );
    assert!(
        report1.total_dps_gain_pct > 0.0,
        "expected positive combat DPS gain from WS split, got {}",
        report1.total_dps_gain_pct
    );

    // Verify Pass 5 swap safety floors are strictly preserved.
    assert!(
        report1.final_pass5.max_ehp_swap_drop_pct
            <= balanced.resources.max_swap_ehp_drop_pct + 1e-6,
        "EHP swap drop {:.2}% exceeded balanced limit {:.2}%",
        report1.final_pass5.max_ehp_swap_drop_pct,
        balanced.resources.max_swap_ehp_drop_pct
    );
    assert!(
        report1.final_pass5.max_phys_max_hit_swap_drop_pct
            <= balanced.resources.max_swap_phys_max_hit_drop_pct + 1e-6,
        "PhysMaxHit swap drop {:.2}% exceeded balanced limit {:.2}%",
        report1.final_pass5.max_phys_max_hit_swap_drop_pct,
        balanced.resources.max_swap_phys_max_hit_drop_pct
    );
    for ws_rep in &report1.final_pass5.weapon_sets {
        assert!(
            ws_rep.spirit_unreserved >= -1e-6,
            "WS{} SpiritUnreserved became negative: {}",
            ws_rep.weapon_set,
            ws_rep.spirit_unreserved
        );
        assert!(
            ws_rep.mana_unreserved >= -1e-6,
            "WS{} ManaUnreserved became negative: {}",
            ws_rep.weapon_set,
            ws_rep.mana_unreserved
        );
        assert!(
            ws_rep.str_val + 1e-6 >= ws_rep.req_str
                && ws_rep.dex_val + 1e-6 >= ws_rep.req_dex
                && ws_rep.int_val + 1e-6 >= ws_rep.req_int,
            "WS{} broke attribute requirements: Str {}/{}, Dex {}/{}, Int {}/{}",
            ws_rep.weapon_set,
            ws_rep.str_val,
            ws_rep.req_str,
            ws_rep.dex_val,
            ws_rep.req_dex,
            ws_rep.int_val,
            ws_rep.req_int
        );
    }

    // Re-running with identical input & options must be bit-for-bit deterministic.
    let report2 = optimize_weapon_set_split(
        &paths,
        &mut sup,
        &graph,
        &keys,
        &milestones,
        &guardrails,
        &shadow,
        &opts,
    )
    .expect("weapon-set split run 2");
    assert_eq!(report1.spec.tree, report2.spec.tree);
    assert_eq!(report1.moves, report2.moves);
    assert_eq!(report1.final_ws_dps, report2.final_ws_dps);

    // Tight-budget check: clamp character level (with strict_ws_pool=false) so
    // total_points_used == total_points_cap (zero spare global points!), forcing any DPS
    // improvement to come strictly from splitting Set 0 leaf branches into WS1/WS2.
    let mut tight = shadow.clone();
    let base_grants = EngineTreeGrants::infer_from_tree_with_strict(&graph, &tight, false);
    let base_leg = validate_tree(
        &graph,
        &tight,
        &milestones
            .get("endgame")
            .expect("endgame")
            .to_milestone_context(),
        &base_grants,
    );
    let tight_level = (base_leg
        .budget
        .total_points_used
        .saturating_sub(base_leg.budget.quest_ws_points + base_leg.budget.extra_points)
        + 1) as u8;
    tight.character.level = tight_level;
    let tight_rep = optimize_weapon_set_split(
        &paths,
        &mut sup,
        &graph,
        &keys,
        &milestones,
        &guardrails,
        &tight,
        &WeaponSetSplitOptions {
            strict_ws_pool: false,
            max_rounds: 2,
            max_branch_size: 4,
            max_expansion_candidates_per_set: 20,
            max_paired_branches: 6,
            ..Default::default()
        },
    )
    .expect("tight-budget weapon-set split");
    assert!(tight_rep.tier_c_verified);
    assert!(
        tight_rep.tree_legality.legal,
        "tight-budget WS split must stay legal: {:?}",
        tight_rep.tree_legality.violations
    );
    assert!(
        tight_rep.final_pass5.max_ehp_swap_drop_pct
            <= balanced.resources.max_swap_ehp_drop_pct + 1e-6
            && tight_rep.final_pass5.max_phys_max_hit_swap_drop_pct
                <= balanced.resources.max_swap_phys_max_hit_drop_pct + 1e-6
    );
    assert!(
        tight_rep.tree_legality.budget.total_points_used
            <= tight_rep.tree_legality.budget.total_points_cap
    );
    assert!(
        tight_rep.applied,
        "tight-budget WS split must find and apply beneficial Set 0 -> WS1/WS2 moves"
    );
    assert!(
        tight_rep.moves.iter().any(|m| !m.moved_nodes.is_empty()),
        "tight-budget split moves must move Set 0 leaf branches into WS1/WS2: {:?}",
        tight_rep.moves
    );

    // Single-weapon-set build should cleanly skip without error or changes.
    let mut single_ws = shadow.clone();
    let removed_ws2: BTreeSet<u32> = single_ws.tree.weapon_set_2.drain(..).collect();
    single_ws
        .tree
        .attributes
        .str
        .retain(|n| !removed_ws2.contains(n));
    single_ws
        .tree
        .attributes
        .dex
        .retain(|n| !removed_ws2.contains(n));
    single_ws
        .tree
        .attributes
        .int
        .retain(|n| !removed_ws2.contains(n));
    single_ws.items.retain(|it| {
        !matches!(
            it.slot.as_deref(),
            Some("Weapon 1 Swap" | "Weapon 2 Swap" | "Weapon 1 Set 3" | "Weapon 2 Set 3")
        )
    });
    for g in &mut single_ws.skills {
        g.sets = vec![1];
    }
    let single_rep = optimize_weapon_set_split(
        &paths,
        &mut sup,
        &graph,
        &keys,
        &milestones,
        &guardrails,
        &single_ws,
        &opts,
    )
    .expect("single-WS split");
    assert!(!single_rep.applied);
    assert!(single_rep.moves.is_empty());
    assert_eq!(single_rep.spec.tree, single_ws.tree);

    sup.shutdown().expect("shutdown worker");
}

#[test]
fn weapon_set_split_pages_past_starved_window_and_rolls_back_unrefilled_dual_split() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load graph");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output keys");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails");

    let mut shadow = fixture_spec("shadow_infiltrator_endgame.toml");
    shadow
        .items
        .iter_mut()
        .find(|it| it.key == "wand-ws2")
        .expect("wand-ws2")
        .raw
        .push_str("+24 to Intelligence\n");

    let endgame_ctx = milestones
        .get("endgame")
        .expect("endgame")
        .to_milestone_context();
    let base_grants = EngineTreeGrants::infer_from_tree_with_strict(&graph, &shadow, false);
    let base_leg = validate_tree(&graph, &shadow, &endgame_ctx, &base_grants);
    let tight_level = (base_leg
        .budget
        .total_points_used
        .saturating_sub(base_leg.budget.quest_ws_points + base_leg.budget.extra_points)
        + 1) as u8;
    let mut tight = shadow.clone();
    tight.character.level = tight_level;
    let tight_leg = validate_tree(
        &graph,
        &tight,
        &endgame_ctx,
        &EngineTreeGrants::infer_from_tree_with_strict(&graph, &tight, false),
    );
    let start_total = tight_leg.budget.total_points_used;
    assert_eq!(start_total, tight_leg.budget.total_points_cap);

    let mut sup = PobSupervisor::with_defaults(paths.clone()).expect("spawn worker");

    // 1. With expansion disabled, DualBranchSplit must never shed unrefillable points.
    let no_expand_rep = optimize_weapon_set_split(
        &paths,
        &mut sup,
        &graph,
        &keys,
        &milestones,
        &guardrails,
        &tight,
        &WeaponSetSplitOptions {
            allow_ws_expansion: false,
            max_rounds: 4,
            max_branch_size: 4,
            max_paired_branches: 4,
            ..Default::default()
        },
    )
    .expect("no-expansion weapon-set split");
    assert!(no_expand_rep.tree_legality.legal);
    assert!(
        no_expand_rep.tree_legality.budget.total_points_used >= start_total,
        "allow_ws_expansion=false must never drop total_points_used below {start_total}, got {}",
        no_expand_rep.tree_legality.budget.total_points_used
    );

    // 2. Force DualBranchSplit in round 1 while making every Expand impossible (+500% DPS floor):
    //    Stage 5 must roll back unrefilled point-shedding rather than leaving unspent points.
    let unrefillable_rep = optimize_weapon_set_split(
        &paths,
        &mut sup,
        &graph,
        &keys,
        &milestones,
        &guardrails,
        &tight,
        &WeaponSetSplitOptions {
            allow_ws_expansion: true,
            max_rounds: 6,
            max_branch_size: 4,
            max_expansion_candidates_per_set: 16,
            max_paired_branches: 4,
            min_dps_gain_pct: 500.0,
            ..Default::default()
        },
    )
    .expect("unrefillable dual-split rollback check");
    assert!(unrefillable_rep.tree_legality.legal);
    assert_eq!(
        unrefillable_rep.tree_legality.budget.total_points_used, start_total,
        "unrefilled DualBranchSplit must roll back to starting {start_total} total points"
    );
    assert!(!unrefillable_rep.applied);
    assert!(unrefillable_rep.moves.is_empty());
    assert!(
        unrefillable_rep
            .notes
            .iter()
            .any(|n| n.contains("rolled back")),
        "expected rollback diagnostic note, got {:?}",
        unrefillable_rep.notes
    );

    // 3. Even with a tiny 4-candidate window size, deterministic paging discovers improving
    //    expansions without starving or dropping below starting total_points_used.
    let paged_rep = optimize_weapon_set_split(
        &paths,
        &mut sup,
        &graph,
        &keys,
        &milestones,
        &guardrails,
        &tight,
        &WeaponSetSplitOptions {
            allow_ws_expansion: true,
            max_rounds: 4,
            max_branch_size: 4,
            max_expansion_candidates_per_set: 4,
            max_paired_branches: 4,
            ..Default::default()
        },
    )
    .expect("tiny-window paged weapon-set split");
    assert!(paged_rep.tree_legality.legal);
    assert!(paged_rep.applied && paged_rep.total_dps_gain_pct > 0.0);
    assert!(
        paged_rep.tree_legality.budget.total_points_used >= start_total,
        "paged weapon-set split must retain at least {start_total} points, got {}",
        paged_rep.tree_legality.budget.total_points_used
    );
    assert!(
        paged_rep.moves.iter().any(|m| !m.added_nodes.is_empty()),
        "expected paged split to allocate WS expansion nodes: {:?}",
        paged_rep.moves
    );

    sup.shutdown().expect("shutdown worker");
}

#[test]
fn anoint_proposer_ranks_unallocated_notables_with_valid_recipes_and_tier_c_parity() {
    let paths = workspace_paths();
    let db = IndexDb::open_readonly(&default_db_path(&paths)).expect("open poe2.db");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output keys");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones");
    let shadow = fixture_spec("shadow_infiltrator_endgame.toml");

    let mut sup = PobSupervisor::with_defaults(paths.clone()).expect("spawn worker");

    // Full scan across all full-coverage unallocated notables in poe2.db!
    let opts = AnointOptions {
        top_n: 10,
        metric: AnointMetric::FullDps,
        include_unverified_coverage: false,
        verify_top_with_tier_c: true,
        ..Default::default()
    };
    let report = propose_anoints(&mut sup, &db, &keys, &milestones, &shadow, &opts)
        .expect("propose anoints");

    assert_eq!(report.total_recipe_notables_in_db, 958);
    assert!(
        report.evaluated_count >= 500,
        "expected full DB scan of >=500 unallocated full-coverage notables, got {}",
        report.evaluated_count
    );
    assert!(
        report.skipped_unverified_count > 0,
        "expected unverified/partial notables to be tracked in skipped_unverified_count"
    );
    assert_eq!(report.recommendations.len(), 10);

    let mut tree_alloc: BTreeSet<u32> = BTreeSet::new();
    tree_alloc.extend(shadow.tree.nodes.iter().copied());
    tree_alloc.extend(shadow.tree.weapon_set_1.iter().copied());
    tree_alloc.extend(shadow.tree.weapon_set_2.iter().copied());
    tree_alloc.extend(shadow.tree.weapon_set_3.iter().copied());

    for (idx, rec) in report.recommendations.iter().enumerate() {
        assert_eq!(rec.rank, idx + 1);
        assert!(
            !tree_alloc.contains(&rec.node_id),
            "already-allocated notable {} must never be proposed as anoint",
            rec.node_id
        );
        assert_eq!(
            rec.recipe.len(),
            3,
            "anoint recommendation {} ({}) must carry 3-emotion recipe",
            rec.node_id,
            rec.name
        );
        assert!(
            matches!(
                rec.coverage_status,
                CoverageOverallStatus::Full | CoverageOverallStatus::NoLines
            ),
            "default mode must only rank full-coverage notables, got {:?} for {}",
            rec.coverage_status,
            rec.name
        );
        if idx > 0 {
            assert!(
                report.recommendations[idx - 1].score >= rec.score - 1e-9,
                "anoint recommendations must be sorted descending by score"
            );
        }
    }

    let top = &report.recommendations[0];
    assert!(
        top.score > 0.0 && top.full_dps.delta > 0.0,
        "top anoint {} should provide positive DPS gain, got delta={}",
        top.name,
        top.full_dps.delta
    );

    // Tier C Amulet `Allocates <Notable>` verification must agree with Tier A!
    let tc = report
        .top_tier_c_verification
        .as_ref()
        .expect("top_tier_c_verification present");
    assert!(
        tc.verified,
        "top anoint '{}' ({}) failed Tier C Amulet verification: {:?}",
        tc.name, tc.node_id, tc.note
    );
    let tc_full = tc.tier_c_full_dps.expect("tier_c_full_dps");
    let tier_a_full = top.full_dps.candidate;
    let rel_diff = ((tc_full - tier_a_full).abs()) / tier_a_full.abs().max(1.0);
    assert!(
        rel_diff < 1e-4,
        "Tier A ({tier_a_full}) and Tier C ({tc_full}) FullDPS diverged by {rel_diff:.6} for top anoint '{}'",
        top.name
    );

    // Verify existing-anoint stripping: anointing #2 onto the Amulet still proposes #1 as best!
    let second = &report.recommendations[1];
    let mut pre_anointed = shadow.clone();
    let amulet = pre_anointed
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Amulet"))
        .expect("shadow amulet");
    amulet.raw = apply_anoint_line_to_item_raw(&amulet.raw, &second.name);

    let subset_opts = AnointOptions {
        top_n: 5,
        candidate_node_ids: Some(vec![top.node_id, second.node_id]),
        verify_top_with_tier_c: false,
        ..Default::default()
    };
    let re_report = propose_anoints(
        &mut sup,
        &db,
        &keys,
        &milestones,
        &pre_anointed,
        &subset_opts,
    )
    .expect("re-propose anoints over pre-anointed amulet");
    assert!(
        re_report.existing_anoint_node_ids.contains(&second.node_id),
        "expected existing amulet anoint {} to be detected",
        second.node_id
    );
    assert_eq!(re_report.recommendations[0].node_id, top.node_id);
    assert!(
        re_report
            .recommendations
            .iter()
            .any(|r| r.node_id == second.node_id && r.currently_anointed),
        "existing amulet anoint should be flagged currently_anointed=true"
    );

    sup.shutdown().expect("shutdown worker");
}

#[test]
fn anoint_proposer_handles_utf8_enchant_and_clipboard_anoints_without_double_anointing() {
    let paths = workspace_paths();
    let db = IndexDb::open_readonly(&default_db_path(&paths)).expect("open poe2.db");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output keys");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones");
    let shadow = fixture_spec("shadow_infiltrator_endgame.toml");

    let mut sup = PobSupervisor::with_defaults(paths.clone()).expect("spawn worker");

    // Pick a small verified subset of full-coverage spell notables and capture the clean single-anoint baseline.
    let subset_ids = vec![2344, 38535, 51184];
    let base_opts = AnointOptions {
        top_n: 5,
        candidate_node_ids: Some(subset_ids),
        verify_top_with_tier_c: true,
        ..Default::default()
    };
    let base_rep = propose_anoints(&mut sup, &db, &keys, &milestones, &shadow, &base_opts)
        .expect("baseline subset anoints");
    assert!(base_rep.recommendations.len() >= 2);
    let top = &base_rep.recommendations[0];
    let second = &base_rep.recommendations[1];
    assert!(
        top.full_dps.delta > 0.0,
        "top subset anoint should yield positive DPS gain"
    );
    assert!(
        base_rep
            .top_tier_c_verification
            .as_ref()
            .is_some_and(|v| v.verified),
        "baseline subset top anoint must Tier C verify"
    );

    // 1. PoB2 `{enchant}` amulet + non-ASCII text spanning byte 10 (`aaaaaaaaaéxx`):
    //    must not panic, must detect `second` as existing anoint (no double-anoint), and must Tier C verify.
    let mut enchant_spec = shadow.clone();
    enchant_spec
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Ring 1"))
        .expect("ring-1")
        .raw
        .push_str("aaaaaaaaaéxx\n");
    let amulet_ench = enchant_spec
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Amulet"))
        .expect("amulet");
    amulet_ench.raw = amulet_ench
        .raw
        .replace("Dusk Pendant", "aaaaaaaaaéxx Pendant");
    amulet_ench.raw = apply_anoint_line_to_item_raw(&amulet_ench.raw, &second.name);
    assert!(
        amulet_ench
            .raw
            .contains(&format!("{{enchant}}Allocates {}", second.name))
    );

    let ench_rep = propose_anoints(&mut sup, &db, &keys, &milestones, &enchant_spec, &base_opts)
        .expect("propose over {enchant} amulet with UTF-8 text");
    assert!(
        ench_rep.existing_anoint_node_ids.contains(&second.node_id),
        "must detect existing {{enchant}} anoint {}",
        second.node_id
    );
    assert_eq!(ench_rep.recommendations[0].node_id, top.node_id);
    assert!(
        (ench_rep.recommendations[0].full_dps.candidate - top.full_dps.candidate).abs() < 1e-4,
        "must not double-anoint over {{enchant}}: got {} vs single-anoint {}",
        ench_rep.recommendations[0].full_dps.candidate,
        top.full_dps.candidate
    );
    let ench_tc = ench_rep
        .top_tier_c_verification
        .as_ref()
        .expect("tier C verification present");
    assert!(
        ench_tc.verified,
        "{{enchant}} replacement Tier C failed: {:?}",
        ench_tc.note
    );

    // 2. Clipboard `(enchant)` format (with `Implicits: 2` and without `Implicits:` header):
    //    must detect existing anoint, emit `{enchant}Allocates ...`, and pass Tier C parity.
    for clip_amulet_raw in [
        format!(
            "Rarity: RARE\nDusk Pendant\nSolar Amulet\nLevelReq: 30\nImplicits: 2\nAllocates {} (enchant)\n+15 to Spirit\n+85 to maximum Life\n+25 to Spirit\n+18 to all Attributes\n+30% to Fire Resistance\n+28% to Cold Resistance\n",
            second.name
        ),
        format!(
            "Item Class: Amulets\nRarity: RARE\nDusk Pendant\nSolar Amulet\n--------\nRequirements:\nLevel: 30\n--------\nAllocates {} (enchant)\n--------\n+15 to Spirit (implicit)\n--------\n+85 to maximum Life\n+25 to Spirit\n+18 to all Attributes\n+30% to Fire Resistance\n+28% to Cold Resistance\n",
            second.name
        ),
    ] {
        let mut clip_spec = shadow.clone();
        clip_spec
            .items
            .iter_mut()
            .find(|it| it.slot.as_deref() == Some("Amulet"))
            .expect("amulet")
            .raw = clip_amulet_raw;

        let clip_rep = propose_anoints(&mut sup, &db, &keys, &milestones, &clip_spec, &base_opts)
            .expect("propose over (enchant) clipboard amulet");
        assert!(
            clip_rep.existing_anoint_node_ids.contains(&second.node_id),
            "must detect existing (enchant) anoint {}",
            second.node_id
        );
        assert_eq!(clip_rep.recommendations[0].node_id, top.node_id);
        assert!(
            (clip_rep.recommendations[0].full_dps.candidate - top.full_dps.candidate).abs() < 1e-4,
            "must not double-anoint over (enchant): got {} vs {}",
            clip_rep.recommendations[0].full_dps.candidate,
            top.full_dps.candidate
        );
        let clip_tc = clip_rep
            .top_tier_c_verification
            .as_ref()
            .expect("tier C verification present");
        assert!(
            clip_tc.verified,
            "(enchant) replacement Tier C failed: {:?}",
            clip_tc.note
        );
    }

    sup.shutdown().expect("shutdown worker");
}

#[test]
fn support_ranker_ranks_legal_supports_via_tier_b_with_resource_and_conditional_flags() {
    let paths = workspace_paths();
    let db = IndexDb::open_readonly(&default_db_path(&paths)).expect("open poe2.db");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output keys");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones");
    let shadow = fixture_spec("shadow_infiltrator_endgame.toml");

    let mut sup = PobSupervisor::with_defaults(paths.clone()).expect("spawn worker");

    // 1. Test a rich set of legal Fireball supports (pure DPS, penetration, speed,
    //    conditional-padding) + confirm clean evaluation and descending DPS sorting.
    let fb_scan =
        compatible_supports_for_group(&db, &shadow.skills[0], None, true).expect("scan Fireball");
    let fb_compatible_ids: BTreeSet<&str> = fb_scan
        .compatible
        .iter()
        .map(|c| c.gem_id.as_str())
        .collect();
    let mut selected: Vec<String> = [
        "Metadata/Items/Gems/SupportGemElementalFocus",
        "Metadata/Items/Gem/SupportGemConsideredCasting",
        "Metadata/Items/Gems/SupportGemConcentratedEffect",
        "Metadata/Items/Gems/SupportGemFirePenetrationTwo",
        "Metadata/Items/Gems/SupportGemElementalPenetration",
        "Metadata/Items/Gems/SupportGemAcceleration",
        "Metadata/Items/Gems/SupportGemArcaneSurge",
    ]
    .into_iter()
    .filter(|id| fb_compatible_ids.contains(id))
    .map(ToString::to_string)
    .collect();
    assert!(
        selected.len() >= 6,
        "expected >=6 curated Fireball supports to be compatible, got {}",
        selected.len()
    );
    // Include at least three conditional-padding supports from the live compatibility scan.
    for cond in fb_scan
        .compatible
        .iter()
        .filter(|c| {
            c.conditional_padding && c.gem_id != "Metadata/Items/Gem/SupportGemBoneShrapnel"
        })
        .take(3)
    {
        if !selected.contains(&cond.gem_id) {
            selected.push(cond.gem_id.clone());
        }
    }

    let opts = SupportRankOptions {
        group_index: 1,
        metric: SupportRankMetric::CombinedDps,
        top_n: 0,
        candidate_support_ids: Some(selected.clone()),
        ..Default::default()
    };

    let report =
        rank_supports(&mut sup, &db, &keys, &milestones, &shadow, &opts).expect("rank supports");

    assert_eq!(report.group_index, 1);
    assert_eq!(report.weapon_set, 1);
    assert!(
        report.skipped_errors.is_empty(),
        "unexpected Tier B errors on clean Fireball supports: {:?}",
        report.skipped_errors
    );
    assert_eq!(report.evaluated_count, selected.len());
    assert_eq!(report.rankings.len(), selected.len());

    // Verify strict descending sort by score and real positive DPS gains on top supports.
    for (idx, eval) in report.rankings.iter().enumerate() {
        assert_eq!(eval.rank, idx + 1);
        assert!(eval.combined_dps.delta.is_finite());
        assert!(eval.spirit_cost_delta.is_finite());
        assert!(eval.mana_per_second_cost.delta.is_finite());
        assert!(eval.req_int.candidate.is_finite());
        if idx > 0 {
            assert!(
                report.rankings[idx - 1].score >= eval.score - 1e-9,
                "support rankings must be sorted descending by score"
            );
        }
    }

    let top = &report.rankings[0];
    assert!(
        top.combined_dps.delta > 0.0,
        "top Fireball support '{}' must yield positive real DPS delta, got {}",
        top.name,
        top.combined_dps.delta
    );
    assert!(
        report
            .rankings
            .iter()
            .any(|r| r.conditional_padding && !r.conditional_lines.is_empty()),
        "expected conditional-padding support to be flagged in SupportRankReport"
    );

    // 2. Test Spirit-reserving supports on Ghost Dance (group 4, Persistent Buff) and verify
    //    exact Spirit cost deltas (+15 / +30 Spirit)!
    let spirit_opts = SupportRankOptions {
        group_index: 4,
        weapon_set: Some(1),
        metric: SupportRankMetric::FullDps,
        top_n: 5,
        candidate_support_ids: Some(vec![
            "Metadata/Items/Gem/SupportGemCoolHeaded".to_string(),
            "Metadata/Items/Gem/SupportGemMysticismTwo".to_string(),
        ]),
        ..Default::default()
    };
    let spirit_rep = rank_supports(&mut sup, &db, &keys, &milestones, &shadow, &spirit_opts)
        .expect("rank Spirit supports on Ghost Dance");
    assert!(spirit_rep.skipped_errors.is_empty());
    let cool = spirit_rep
        .rankings
        .iter()
        .find(|r| r.gem_id == "Metadata/Items/Gem/SupportGemCoolHeaded")
        .expect("Cool Headed evaluated on Ghost Dance");
    assert!(
        (cool.spirit_cost_delta - 15.0).abs() < 1e-3,
        "expected Cool Headed to add +15 Spirit cost, got {}",
        cool.spirit_cost_delta
    );
    let myst2 = spirit_rep
        .rankings
        .iter()
        .find(|r| r.gem_id == "Metadata/Items/Gem/SupportGemMysticismTwo")
        .expect("Mysticism II evaluated on Ghost Dance");
    assert!(
        (myst2.spirit_cost_delta - 30.0).abs() < 1e-3,
        "expected Mysticism II to add +30 Spirit cost, got {}",
        myst2.spirit_cost_delta
    );

    let bone_opts = SupportRankOptions {
        group_index: 1,
        metric: SupportRankMetric::CombinedDps,
        top_n: 5,
        candidate_support_ids: Some(vec![
            "Metadata/Items/Gem/SupportGemBoneShrapnel".to_string(),
            "Metadata/Items/Gems/SupportGemElementalFocus".to_string(),
        ]),
        ..Default::default()
    };
    let bone_rep = rank_supports(&mut sup, &db, &keys, &milestones, &shadow, &bone_opts)
        .expect("rank_supports evaluates Bone Shrapnel cleanly after upstream fix");
    assert!(
        bone_rep.skipped_errors.is_empty(),
        "expected zero skipped_errors for Bone Shrapnel, got {:?}",
        bone_rep.skipped_errors
    );
    assert_eq!(bone_rep.rankings.len(), 2);

    let recovery_dir = tempfile::tempdir().expect("tempdir for recovery db");
    let recovery_db_path = recovery_dir.path().join("recovery.db");
    {
        let mut rdb = IndexDb::create_fresh_for_ingest(&recovery_db_path).expect("create temp db");
        rdb.connection()
            .execute(
                "INSERT INTO meta (key, value) VALUES ('schema_version', ?1)",
                [SCHEMA_VERSION],
            )
            .expect("insert schema_version");
        for (kind, id) in [
            ("gem", "Metadata/Items/Gem/SkillGemFireball"),
            (
                "support",
                "Metadata/Items/Gems/SupportGemControlledDestruction",
            ),
            ("support", "Metadata/Items/Gems/SupportGemElementalFocus"),
        ] {
            if let Some(row) = db.get_entity(kind, id, "").expect("fetch real entity") {
                rdb.connection_mut()
                    .execute(
                        "INSERT INTO entities (kind, id, name, scope, json) VALUES (?1, ?2, ?3, ?4, ?5)",
                        rusqlite::params![
                            row.kind,
                            row.id,
                            row.name,
                            row.scope,
                            row.json.to_string(),
                        ],
                    )
                    .expect("insert real entity");
            }
        }
        rdb.connection_mut()
            .execute(
                "INSERT INTO entities (kind, id, name, scope, json) VALUES ('support', ?1, 'Synthetic Broken Support', '', ?2)",
                rusqlite::params![
                    "Metadata/Items/Gems/SupportGemSyntheticInvalid",
                    r#"{"id":"Metadata/Items/Gems/SupportGemSyntheticInvalid","pob_id":"Metadata/Items/Gems/SupportGemSyntheticInvalid","granted_effect_id":"SupportSyntheticInvalid","name":"Synthetic Broken Support","natural_max_level":1,"require_skill_types":[],"exclude_skill_types":[],"add_skill_types":[],"description":""}"#,
                ],
            )
            .expect("insert synthetic broken support");
        rdb.finalize_for_rename().expect("finalize recovery db");
    }
    let recovery_db = IndexDb::open_readonly(&recovery_db_path).expect("open recovery db");
    let recovery_opts = SupportRankOptions {
        group_index: 1,
        metric: SupportRankMetric::CombinedDps,
        top_n: 5,
        candidate_support_ids: Some(vec![
            "Metadata/Items/Gems/SupportGemSyntheticInvalid".to_string(),
            "Metadata/Items/Gems/SupportGemElementalFocus".to_string(),
        ]),
        ..Default::default()
    };
    let rec_rep = rank_supports(
        &mut sup,
        &recovery_db,
        &keys,
        &milestones,
        &shadow,
        &recovery_opts,
    )
    .expect("rank_supports recovers from worker SwapGem error");
    assert_eq!(rec_rep.skipped_errors.len(), 1);
    assert_eq!(rec_rep.rankings.len(), 1);
    assert_eq!(
        rec_rep.rankings[0].gem_id,
        "Metadata/Items/Gems/SupportGemElementalFocus"
    );
    assert!(rec_rep.rankings[0].combined_dps.delta > 0.0);

    // 4. Test replacing an existing support slot (`replace_gem_index = Some(2)` = Controlled Destruction)
    //    and confirm determinism across identical runs.
    let rep_opts = SupportRankOptions {
        group_index: 1,
        replace_gem_index: Some(2),
        metric: SupportRankMetric::CombinedDps,
        top_n: 5,
        candidate_support_ids: Some(vec![
            "Metadata/Items/Gems/SupportGemControlledDestruction".to_string(),
            "Metadata/Items/Gems/SupportGemElementalFocus".to_string(),
            "Metadata/Items/Gem/SupportGemConsideredCasting".to_string(),
        ]),
        ..Default::default()
    };
    let rep1 = rank_supports(&mut sup, &db, &keys, &milestones, &shadow, &rep_opts)
        .expect("replace support run 1");
    let rep2 = rank_supports(&mut sup, &db, &keys, &milestones, &shadow, &rep_opts)
        .expect("replace support run 2");
    assert_eq!(rep1.rankings, rep2.rankings);
    // Replacing Controlled Destruction with itself must give ~0 DPS delta!
    let self_entry = rep1
        .rankings
        .iter()
        .find(|r| r.gem_id == "Metadata/Items/Gems/SupportGemControlledDestruction")
        .expect("Controlled Destruction present when replacing slot 2");
    assert!(
        self_entry.combined_dps.delta.abs() < 1e-3,
        "replacing slot with identical support should yield ~0 DPS delta, got {}",
        self_entry.combined_dps.delta
    );

    sup.shutdown().expect("shutdown worker");
}

#[test]
fn support_ranker_ranks_minion_skills_using_minion_outputs() {
    let paths = workspace_paths();
    let db = IndexDb::open_readonly(&default_db_path(&paths)).expect("open poe2.db");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output keys");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones");

    let mut minion_spec = fixture_spec("shadow_infiltrator_endgame.toml");
    // Replace skills with Skeletal Sniper (`full_dps = false` so player FullDPS and CombinedDPS
    // are both 0.0, proving `rank_supports` reads `minion_outputs`).
    minion_spec.skills = vec![SkillGroup {
        role: "boss".to_string(),
        enabled: true,
        sets: vec![1],
        full_dps: false,
        label: Some("Skeletal Sniper".to_string()),
        gems: vec![GemSpec {
            id: "Metadata/Items/Gems/SkillGemSkeletalSniper".to_string(),
            level: 20,
            quality: 0,
            ..Default::default()
        }],
        ..Default::default()
    }];
    minion_spec.character.weapon_set = 1;
    minion_spec.character.main_socket_group = 1;

    let mut sup = PobSupervisor::with_defaults(paths.clone()).expect("spawn worker");

    let opts = SupportRankOptions {
        group_index: 1,
        weapon_set: Some(1),
        metric: SupportRankMetric::CombinedDps,
        top_n: 0,
        candidate_support_ids: Some(vec![
            "Metadata/Items/Gems/SupportGemMartialTempo".to_string(),
            "Metadata/Items/Gems/SupportGemScattershot".to_string(),
        ]),
        ..Default::default()
    };

    let rep = rank_supports(&mut sup, &db, &keys, &milestones, &minion_spec, &opts)
        .expect("rank supports on Skeletal Sniper");
    assert!(
        rep.skipped_errors.is_empty(),
        "unexpected errors ranking Skeletal Sniper supports: {:?}",
        rep.skipped_errors
    );
    assert!(
        rep.baseline_combined_dps > 0.0,
        "Skeletal Sniper baseline_combined_dps must fall back to minion_outputs, got {}",
        rep.baseline_combined_dps
    );
    assert_eq!(rep.rankings.len(), 2);

    let rapid = rep
        .rankings
        .iter()
        .find(|r| r.gem_id == "Metadata/Items/Gems/SupportGemMartialTempo")
        .expect("Rapid Attacks I ranked for Skeletal Sniper");
    assert_eq!(rapid.rank, 1);
    assert!(
        rapid.combined_dps.delta > 0.0,
        "Rapid Attacks I must increase Skeletal Sniper minion DPS, got delta={}",
        rapid.combined_dps.delta
    );
    let pct = rapid.combined_dps.pct.expect("rapid pct");
    assert!(
        (pct - 15.0).abs() < 1.0,
        "expected ~+15% Minion Attack Speed DPS gain from Rapid Attacks I, got {pct:.2}%"
    );

    let multi = rep
        .rankings
        .iter()
        .find(|r| r.gem_id == "Metadata/Items/Gems/SupportGemScattershot")
        .expect("Multishot I ranked for Skeletal Sniper");
    assert!(multi.combined_dps.base > 0.0 && multi.combined_dps.candidate > 0.0);

    sup.shutdown().expect("shutdown worker");
}

#[test]
fn sensitivity_report_produces_reproducible_weights_with_clean_probe_parsing() {
    let paths = workspace_paths();
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output keys");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones");
    let shadow = fixture_spec("shadow_infiltrator_endgame.toml");
    let duelist = fixture_spec("duelist_maa_triset.toml");

    let mut sup = PobSupervisor::with_defaults(paths.clone()).expect("spawn worker");
    let opts = SensitivityOptions::default();

    // 1. Run twice on Shadow Spellcaster and assert bit-for-bit reproducibility + 100% clean parsing.
    let rep1 = run_sensitivity_report(&mut sup, &keys, &milestones, &shadow, &opts)
        .expect("sensitivity report 1");
    let rep2 = run_sensitivity_report(&mut sup, &keys, &milestones, &shadow, &opts)
        .expect("sensitivity report 2");

    assert_eq!(rep1.probes.len(), default_sensitivity_probes().len());
    assert!(
        rep1.all_probes_parsed_cleanly,
        "every default sensitivity probe must parse cleanly in PoB2; failed probes: {:?}",
        rep1.probes
            .iter()
            .filter(|p| !p.probe_parsed_cleanly)
            .map(|p| (&p.probe_id, &p.probe_unparsed_lines, &p.probe_partial_lines))
            .collect::<Vec<_>>()
    );
    assert_eq!(rep1.probes, rep2.probes);
    assert_eq!(rep1.top_offence_weights, rep2.top_offence_weights);
    assert_eq!(rep1.top_defence_weights, rep2.top_defence_weights);
    assert!(!rep1.top_offence_weights.is_empty());
    assert!(!rep1.top_defence_weights.is_empty());

    // Verify Shadow spellcaster physics: +1 Skill Level, +20% Spell Damage, +10% Cast Speed gain DPS;
    // +100 Life, +50 ES, +100 Armour, +100 Evasion gain defence; +20% Attack Damage gives 0 DPS.
    fn find_probe<'a>(
        rep: &'a poe2lab::optimizer::SensitivityReport,
        id: &str,
    ) -> &'a poe2lab::optimizer::ProbeSensitivityResult {
        rep.probes
            .iter()
            .find(|p| p.probe_id == id)
            .unwrap_or_else(|| panic!("missing probe {id}"))
    }

    assert!(find_probe(&rep1, "skill_level_1").dps_gain_pct > 0.0);
    assert!(find_probe(&rep1, "spell_damage_20").dps_gain_pct > 0.0);
    assert!(find_probe(&rep1, "cast_speed_10").dps_gain_pct > 0.0);
    assert!(find_probe(&rep1, "attack_damage_20").dps_gain_pct.abs() < 1e-6);

    assert!(find_probe(&rep1, "life_100").life.delta > 0.0);
    assert!(find_probe(&rep1, "life_100").ehp_gain_pct > 0.0);
    assert!(find_probe(&rep1, "es_50").energy_shield.delta > 0.0);
    assert!(find_probe(&rep1, "armour_100").armour.delta >= 100.0 - 1e-6);
    assert!(find_probe(&rep1, "evasion_100").evasion.delta >= 100.0 - 1e-6);
    assert!(find_probe(&rep1, "spirit_30").spirit.delta >= 30.0 - 1e-6);

    // Verify top offence & defence lists are sorted descending.
    for w in rep1.top_offence_weights.windows(2) {
        assert!(w[0].gain_pct >= w[1].gain_pct - 1e-9);
    }
    for w in rep1.top_defence_weights.windows(2) {
        assert!(w[0].gain_pct >= w[1].gain_pct - 1e-9);
    }

    // 2. Run on Duelist Attacker (Armour/Evasion + Lightning Arrow/Cyclone) and verify attack + armour weights.
    let duelist_rep = run_sensitivity_report(&mut sup, &keys, &milestones, &duelist, &opts)
        .expect("duelist sensitivity report");
    assert!(duelist_rep.all_probes_parsed_cleanly);
    assert!(find_probe(&duelist_rep, "flat_phys_attacks_15").dps_gain_pct > 0.0);
    assert!(find_probe(&duelist_rep, "attack_damage_20").dps_gain_pct > 0.0);
    assert!(find_probe(&duelist_rep, "attack_speed_10").dps_gain_pct > 0.0);
    assert!(find_probe(&duelist_rep, "armour_100").armour.delta >= 100.0 - 1e-6);
    assert!(find_probe(&duelist_rep, "armour_100").phys_max_hit.delta > 0.0);
    assert!(find_probe(&duelist_rep, "life_100").ehp_gain_pct > 0.0);

    // 3. Verify empty Belt slot works cleanly via distortion-free `extra_mods` probes.
    let mut no_belt = shadow.clone();
    no_belt
        .items
        .retain(|it| it.slot.as_deref() != Some("Belt"));
    let empty_carrier_rep = run_sensitivity_report(&mut sup, &keys, &milestones, &no_belt, &opts)
        .expect("sensitivity report with empty Belt slot");
    assert_eq!(empty_carrier_rep.carrier_slot, "extra_mods");
    assert!(!empty_carrier_rep.carrier_was_empty);
    assert!(empty_carrier_rep.all_probes_parsed_cleanly);
    assert!(find_probe(&empty_carrier_rep, "life_100").life.delta > 0.0);
    assert!(find_probe(&empty_carrier_rep, "skill_level_1").dps_gain_pct > 0.0);

    sup.shutdown().expect("shutdown worker");
}

#[test]
fn sensitivity_report_is_exact_under_ingenuity_kalandras_touch_and_necromantic_talisman() {
    let paths = workspace_paths();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load graph");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output keys");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones");
    let shadow = fixture_spec("shadow_infiltrator_endgame.toml");

    // Find a connected path from `shadow.tree.nodes` to Keystone 39935 ("Necromantic Talisman")
    // so PoB2 actually keeps 39935 allocated (`CalcSetup.lua:1601`).
    let mut path_to_necro = Vec::new();
    {
        use std::collections::{BTreeMap, VecDeque};
        let existing: BTreeSet<u32> = shadow.tree.nodes.iter().copied().collect();
        let mut parent: BTreeMap<u32, u32> = BTreeMap::new();
        let mut q = VecDeque::new();
        for &n in &existing {
            q.push_back(n);
            parent.insert(n, n);
        }
        while let Some(cur) = q.pop_front() {
            if cur == 39935 {
                let mut p = cur;
                while !existing.contains(&p) {
                    path_to_necro.push(p);
                    p = parent[&p];
                }
                break;
            }
            for &nxt in graph.neighbors(cur) {
                if let std::collections::btree_map::Entry::Vacant(e) = parent.entry(nxt) {
                    e.insert(cur);
                    q.push_back(nxt);
                }
            }
        }
    }
    assert!(
        !path_to_necro.is_empty(),
        "expected shortest path to Necromantic Talisman (39935)"
    );

    let ingenuity_raw = "\
Rarity: UNIQUE
Ingenuity
Utility Belt
Variant: Current
Selected Variant: 3
Implicits: 2
Has 2 Charm Slot
20% of Flask Recovery applied Instantly
{variant:2,3}30% increased bonuses gained from left Equipped Ring
{variant:2,3}30% increased bonuses gained from right Equipped Ring
";
    let kalandra_raw = "\
Rarity: UNIQUE
Kalandra's Touch
Ring
Implicits: 0
Reflects opposite Ring
Mirrored
";

    let armour_probe = vec![SensitivityProbe {
        id: "armour_100".to_string(),
        label: "+100 Armour".to_string(),
        category: ProbeCategory::Defence,
        mod_line: "+100 to Armour".to_string(),
        unit_magnitude: 100.0,
    }];
    let probe_opts = SensitivityOptions {
        probes: Some(armour_probe),
        ..Default::default()
    };

    let mut sup = PobSupervisor::with_defaults(paths.clone()).expect("spawn worker");

    // Case 1: Ingenuity in Belt (must not scale +100 Armour to +130/+160).
    let mut ing_spec = shadow.clone();
    ing_spec
        .items
        .retain(|it| it.slot.as_deref() != Some("Belt"));
    ing_spec.items.push(ItemSpec {
        key: "ingenuity-belt".to_string(),
        slot: Some("Belt".to_string()),
        raw: ingenuity_raw.to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
    });
    let ing_rep = run_sensitivity_report(&mut sup, &keys, &milestones, &ing_spec, &probe_opts)
        .expect("Ingenuity sensitivity");
    assert!(ing_rep.all_probes_parsed_cleanly);
    assert!(
        (ing_rep.probes[0].armour.delta - 100.0).abs() < 1e-6,
        "Ingenuity distorted +100 Armour probe: delta={}",
        ing_rep.probes[0].armour.delta
    );

    // Case 2: Kalandra's Touch in Ring 2 (must not double +100 Armour to +200).
    let mut kal_spec = shadow.clone();
    kal_spec
        .items
        .retain(|it| it.slot.as_deref() != Some("Ring 2"));
    kal_spec.items.push(ItemSpec {
        key: "kalandra-ring".to_string(),
        slot: Some("Ring 2".to_string()),
        raw: kalandra_raw.to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
    });
    let kal_rep = run_sensitivity_report(&mut sup, &keys, &milestones, &kal_spec, &probe_opts)
        .expect("Kalandra's Touch sensitivity");
    assert!(kal_rep.all_probes_parsed_cleanly);
    assert!(
        (kal_rep.probes[0].armour.delta - 100.0).abs() < 1e-6,
        "Kalandra's Touch distorted +100 Armour probe: delta={}",
        kal_rep.probes[0].armour.delta
    );

    // Case 3: Necromantic Talisman allocated + Amulet equipped (must not zero +100 Armour).
    let mut necro_spec = shadow.clone();
    for &nid in &path_to_necro {
        if !necro_spec.tree.nodes.contains(&nid) {
            necro_spec.tree.nodes.push(nid);
        }
        if graph.node(nid).is_some_and(|n| n.is_generic_attribute)
            && !necro_spec.tree.attributes.int.contains(&nid)
        {
            necro_spec.tree.attributes.int.push(nid);
        }
    }
    let necro_rep = run_sensitivity_report(&mut sup, &keys, &milestones, &necro_spec, &probe_opts)
        .expect("Necromantic Talisman sensitivity");
    assert!(necro_rep.all_probes_parsed_cleanly);
    assert!(
        (necro_rep.probes[0].armour.delta - 100.0).abs() < 1e-6,
        "Necromantic Talisman distorted +100 Armour probe: delta={}",
        necro_rep.probes[0].armour.delta
    );

    // Case 4: All three active simultaneously + verify unparsed `extra_mods` probe reporting.
    let mut all_three = necro_spec;
    all_three
        .items
        .retain(|it| !matches!(it.slot.as_deref(), Some("Belt" | "Ring 2")));
    all_three.items.push(ItemSpec {
        key: "ingenuity-belt".to_string(),
        slot: Some("Belt".to_string()),
        raw: ingenuity_raw.to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
    });
    all_three.items.push(ItemSpec {
        key: "kalandra-ring".to_string(),
        slot: Some("Ring 2".to_string()),
        raw: kalandra_raw.to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
    });
    let combined_opts = SensitivityOptions {
        probes: Some(vec![
            SensitivityProbe {
                id: "armour_100".to_string(),
                label: "+100 Armour".to_string(),
                category: ProbeCategory::Defence,
                mod_line: "+100 to Armour".to_string(),
                unit_magnitude: 100.0,
            },
            SensitivityProbe {
                id: "bad_probe".to_string(),
                label: "Unparsed Probe".to_string(),
                category: ProbeCategory::Offence,
                mod_line: "+42 to Nonexistent Probe Stat".to_string(),
                unit_magnitude: 42.0,
            },
        ]),
        ..Default::default()
    };
    let all_rep = run_sensitivity_report(&mut sup, &keys, &milestones, &all_three, &combined_opts)
        .expect("Combined Ingenuity + Kalandra + Necromantic Talisman sensitivity");
    assert!(!all_rep.all_probes_parsed_cleanly);
    let armour_res = all_rep
        .probes
        .iter()
        .find(|p| p.probe_id == "armour_100")
        .expect("armour_100");
    assert!(armour_res.probe_parsed_cleanly);
    assert!(
        (armour_res.armour.delta - 100.0).abs() < 1e-6,
        "Combined unique/keystone combo distorted +100 Armour probe: delta={}",
        armour_res.armour.delta
    );
    let bad_res = all_rep
        .probes
        .iter()
        .find(|p| p.probe_id == "bad_probe")
        .expect("bad_probe");
    assert!(!bad_res.probe_parsed_cleanly);
    assert!(
        bad_res
            .probe_unparsed_lines
            .iter()
            .any(|l| l.contains("Nonexistent Probe Stat"))
    );

    sup.shutdown().expect("shutdown worker");
}
