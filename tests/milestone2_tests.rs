use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use poe2lab::buildspec::{
    AttributeOverrides, BuildSpec, CharacterSpec, MetaSpec, MilestoneContext, ObjectiveSpec,
    StarterGearSpec, TreeSpec, buildspec_to_xml,
};
use poe2lab::config::WorkspacePaths;
use poe2lab::db::{
    CoverageOverallStatus, IndexDb, NodeInspection, QueryOptions, QueryResponse, summarize_coverage,
};
use poe2lab::ingest::{IngestOptions, IngestReport, run_ingest};
use poe2lab::pob::{AppliedStateReport, PassiveCoverage, PobSupervisor};
use serde_json::Value as JsonValue;
use tempfile::{TempDir, tempdir};

struct SharedTestIndex {
    _dir: TempDir,
    db_path: PathBuf,
    report: IngestReport,
}

static SHARED_INDEX: OnceLock<SharedTestIndex> = OnceLock::new();

fn workspace_paths() -> WorkspacePaths {
    WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("discover workspace root")
}

fn poe2lab_bin() -> &'static str {
    env!("CARGO_BIN_EXE_poe2lab")
}

fn shared_index() -> &'static SharedTestIndex {
    SHARED_INDEX.get_or_init(|| {
        let paths = workspace_paths();
        let dir = tempdir().expect("create shared temp dir");
        let db_path = dir.path().join("poe2_m2_shared.db");
        let report = run_ingest(
            &paths,
            &IngestOptions {
                db_path: Some(db_path.clone()),
                overlay_path: None,
            },
        )
        .expect("build shared M2 test index");
        SharedTestIndex {
            _dir: dir,
            db_path,
            report,
        }
    })
}

fn open_shared_db() -> IndexDb {
    IndexDb::open_readonly(&shared_index().db_path).expect("open shared M2 index readonly")
}

// ---------------------------------------------------------------------------
// 1. Exact §2.3 counts, cleaned graph invariants, and ingest reproducibility
// ---------------------------------------------------------------------------

#[test]
fn m2_ingest_reproducible_and_exact_spec_2_3_counts() {
    let paths = workspace_paths();
    let lock = paths.load_vendor_lock().expect("load vendor.lock");
    let first = shared_index();

    // Run a second completely independent ingest to verify reproducibility from locked pins.
    let dir2 = tempdir().expect("tempdir 2");
    let db_path_2 = dir2.path().join("poe2_repro_2.db");
    let report_2 = run_ingest(
        &paths,
        &IngestOptions {
            db_path: Some(db_path_2.clone()),
            overlay_path: None,
        },
    )
    .expect("second run_ingest");

    let db1 = IndexDb::open_readonly(&first.db_path).expect("open db1");
    let db2 = IndexDb::open_readonly(&db_path_2).expect("open db2");

    // 1. Reproducibility: meta SHAs, counts, edges, and coverage counts match identically.
    let meta1 = db1.read_meta().expect("meta1");
    let meta2 = db2.read_meta().expect("meta2");
    for key in [
        "schema_version",
        "pob2_rev",
        "skilltree_rev",
        "luajit_rev",
        "luautf8_rev",
        "tree_version",
        "pob2_version",
        "luajit_version",
        "overlay_sha256",
        "data_json_sha256",
    ] {
        assert_eq!(
            meta1.get(key),
            meta2.get(key),
            "reproducibility mismatch on meta key '{key}'"
        );
    }
    assert_eq!(meta1["pob2_rev"], lock.pob2.rev);
    assert_eq!(meta1["skilltree_rev"], lock.skilltree.rev);
    assert_eq!(meta1["luajit_rev"], lock.luajit.rev);
    assert_eq!(meta1["luautf8_rev"], lock.luautf8.rev);

    assert_eq!(first.report.counts.passives, report_2.counts.passives);
    assert_eq!(
        first.report.counts.passive_edges,
        report_2.counts.passive_edges
    );
    assert_eq!(
        db1.count_entities_by_kind().expect("kinds1"),
        db2.count_entities_by_kind().expect("kinds2")
    );
    assert_eq!(
        db1.count_coverage_by_kind().expect("cov1"),
        db2.count_coverage_by_kind().expect("cov2")
    );
    assert_eq!(
        db1.count_fts_rows().expect("fts1"),
        db2.count_fts_rows().expect("fts2")
    );

    let edges1: Vec<(u32, u32)> = db1
        .connection()
        .prepare("SELECT from_id, to_id FROM passive_edges ORDER BY from_id, to_id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let edges2: Vec<(u32, u32)> = db2
        .connection()
        .prepare("SELECT from_id, to_id FROM passive_edges ORDER BY from_id, to_id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        edges1, edges2,
        "passive_edges must be byte-for-byte reproducible"
    );

    // 2. Direct SQL verification of every §2.3 passive tree & graph count.
    let conn = db1.connection();
    let sql_count = |sql: &str| -> usize {
        conn.query_row(sql, [], |r| r.get::<_, i64>(0)).expect(sql) as usize
    };

    assert_eq!(
        sql_count("SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = ''"),
        5_422,
        "§2.3: exact real passive count"
    );
    assert_eq!(
        sql_count("SELECT COUNT(*) FROM passive_edges"),
        5_695,
        "§2.3: exact cleaned symmetric passive_edges count"
    );
    assert_eq!(
        sql_count("SELECT COUNT(*) FROM passive_edges WHERE from_id >= to_id"),
        0,
        "no self-loops or unnormalized edges"
    );
    assert_eq!(
        sql_count(
            "SELECT COUNT(*) FROM passive_edges e \
             JOIN entities a ON a.kind = 'passive' AND a.scope = '' AND a.id = CAST(e.from_id AS TEXT) \
             JOIN entities b ON b.kind = 'passive' AND b.scope = '' AND b.id = CAST(e.to_id AS TEXT) \
             WHERE json_extract(a.json, '$.isMastery') = 1 OR json_extract(b.json, '$.isMastery') = 1"
        ),
        0,
        "§2.3: zero mastery edges in passive_edges"
    );
    assert_eq!(
        sql_count(
            "SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = '' \
             AND json_extract(json, '$.isJewelSocket') = 1"
        ),
        67,
        "§2.3: 67 isJewelSocket nodes"
    );
    assert_eq!(
        sql_count(
            "SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = '' \
             AND json_extract(json, '$.isNotable') = 1"
        ),
        1_326,
        "§2.3: 1,326 notables"
    );
    assert_eq!(
        sql_count(
            "SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = '' \
             AND json_extract(json, '$.isKeystone') = 1"
        ),
        38,
        "§2.3: 38 keystones"
    );
    assert_eq!(
        sql_count(
            "SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = '' \
             AND json_extract(json, '$.isMastery') = 1"
        ),
        435,
        "§2.3: 435 mastery nodes"
    );
    assert_eq!(
        sql_count(
            "SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = '' \
             AND json_extract(json, '$.isGenericAttribute') = 1"
        ),
        305,
        "§2.3: 305 generic attribute nodes"
    );
    assert_eq!(
        sql_count(
            "SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = '' \
             AND json_extract(json, '$.unlockConstraint') IS NOT NULL"
        ),
        225,
        "§2.3: 225 unlockConstraint nodes"
    );
    assert_eq!(
        sql_count(
            "SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = '' \
             AND json_extract(json, '$.unlockConstraint.nodes[0]') = 5571"
        ),
        197,
        "§2.3: 197 unlockConstraint nodes requiring Oracle node 5571"
    );
    assert_eq!(
        sql_count(
            "SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = '' \
             AND json_extract(json, '$.isBlighted') = 1"
        ),
        23,
        "§2.3: 23 isBlighted item-granted nodes"
    );
    assert_eq!(
        sql_count(
            "SELECT COUNT(*) FROM entities e WHERE e.kind = 'passive' AND e.scope = '' \
             AND json_extract(e.json, '$.isBlighted') = 1 \
             AND EXISTS (SELECT 1 FROM passive_edges pe WHERE pe.from_id = CAST(e.id AS INTEGER) OR pe.to_id = CAST(e.id AS INTEGER))"
        ),
        0,
        "§2.3: all 23 isBlighted nodes have zero edges"
    );
    assert_eq!(
        sql_count(
            "SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = '' \
             AND json_array_length(json_extract(json, '$.recipe')) > 0"
        ),
        960,
        "§2.3: 960 nodes with anoint recipe"
    );
    assert_eq!(
        sql_count(
            "SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = '' \
             AND json_extract(json, '$.isFree') = 1"
        ),
        10,
        "§2.3: 10 isFree nodes"
    );
    assert_eq!(
        sql_count(
            "SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = '' \
             AND json_extract(json, '$.grantedPassivePoints') IS NOT NULL"
        ),
        5,
        "§2.3: 5 nodes with grantedPassivePoints"
    );
    assert_eq!(
        sql_count(
            "SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = '' \
             AND json_extract(json, '$.isMultipleChoiceVariant') = 1"
        ),
        15,
        "§2.3: 15 isMultipleChoiceVariant nodes"
    );
    assert_eq!(
        sql_count(
            "SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = '' \
             AND json_extract(json, '$.isMultipleChoice') = 1"
        ),
        1,
        "§2.3: 1 isMultipleChoice parent"
    );
    assert_eq!(
        sql_count(
            "SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = '' \
             AND json_extract(json, '$.isMultipleChoiceOption') = 1"
        ),
        3,
        "§2.3: 3 isMultipleChoiceOption nodes"
    );
    assert_eq!(
        sql_count("SELECT COUNT(*) FROM entities WHERE kind = 'ascendancy'"),
        27,
        "§2.3: 27 named ascendancies"
    );
    assert_eq!(
        sql_count("SELECT COUNT(DISTINCT scope) FROM entities WHERE kind = 'ascendancy'"),
        10,
        "§2.3: 10 playable classes (Marauder & Templar excluded)"
    );
    assert_eq!(
        sql_count("SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = 'Shadow'"),
        35,
        "§2.3: 35 Shadow overridePairs"
    );
    assert_eq!(
        sql_count("SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = 'Duelist'"),
        30,
        "§2.3: 30 Duelist overridePairs"
    );
    assert_eq!(
        sql_count("SELECT COUNT(*) FROM entities WHERE kind = 'passive' AND scope = 'Witch3b'"),
        13,
        "§2.3: 13 Witch3b (Abyssal Lich) overridePairs"
    );

    // §2.3 Quest weapon-set points cumulative after Acts 1..6: 4, 8, 12, 16, 22, 24.
    let mut act_pts: BTreeMap<u32, u32> = BTreeMap::new();
    let mut qstmt = conn
        .prepare(
            "SELECT json_extract(json, '$.act'), json_extract(json, '$.quest_points') \
             FROM entities WHERE kind = 'quest_reward'",
        )
        .unwrap();
    let qrows = qstmt
        .query_map([], |r| {
            Ok((r.get::<_, Option<u32>>(0)?, r.get::<_, u32>(1)?))
        })
        .unwrap();
    for row in qrows {
        let (act_opt, pts) = row.unwrap();
        if let Some(act) = act_opt {
            *act_pts.entry(act).or_insert(0) += pts;
        }
    }
    let mut cum = 0u32;
    let cumulative: Vec<u32> = (1..=6)
        .map(|a| {
            cum += act_pts.get(&a).copied().unwrap_or(0);
            cum
        })
        .collect();
    assert_eq!(
        cumulative,
        vec![4, 8, 12, 16, 22, 24],
        "§2.3: cumulative quest weapon-set points across Acts 1-6"
    );
}

// ---------------------------------------------------------------------------
// 2. Shadow, Duelist & Witch3b overridePairs resolution + special node fields
// ---------------------------------------------------------------------------

#[test]
fn m2_shadow_duelist_and_ascendancy_override_pairs_resolution() {
    let paths = workspace_paths();
    let db = open_shared_db();

    // Load ground-truth overridePairs directly from vendor/poe2-skilltree-export/data.json.
    let raw_tree: JsonValue = serde_json::from_slice(
        &fs::read(paths.skilltree_dir().join("data.json")).expect("read data.json"),
    )
    .expect("parse data.json");
    let skill_overrides = raw_tree["skillOverrides"]
        .as_object()
        .expect("skillOverrides object");

    let mut expected_class_overrides: BTreeMap<String, BTreeMap<u32, u32>> = BTreeMap::new();
    let mut expected_witch3b_overrides: BTreeMap<u32, u32> = BTreeMap::new();

    for cls in raw_tree["classes"].as_array().expect("classes array") {
        let cls_name = cls["name"].as_str().expect("class name");
        if matches!(cls_name, "Shadow" | "Duelist")
            && let Some(op) = cls.get("overridePairs").and_then(JsonValue::as_object)
        {
            let map = expected_class_overrides
                .entry(cls_name.to_string())
                .or_default();
            for (k, v) in op {
                let target_id: u32 = k.parse().expect("target u32");
                let ov_id = v.as_u64().expect("override u64") as u32;
                map.insert(target_id, ov_id);
            }
        }
        if let Some(ascs) = cls.get("ascendancies").and_then(JsonValue::as_array) {
            for asc in ascs {
                if asc["id"].as_str() == Some("Witch3b")
                    && let Some(op) = asc.get("overridePairs").and_then(JsonValue::as_object)
                {
                    for (k, v) in op {
                        let target_id: u32 = k.parse().expect("target u32");
                        let ov_id = v.as_u64().expect("override u64") as u32;
                        expected_witch3b_overrides.insert(target_id, ov_id);
                    }
                }
            }
        }
    }

    assert_eq!(expected_class_overrides["Shadow"].len(), 35);
    assert_eq!(expected_class_overrides["Duelist"].len(), 30);
    assert_eq!(expected_witch3b_overrides.len(), 13);

    // Exhaustively verify every Shadow and Duelist overridePair resolves cleanly,
    // replaces content per `skillOverrides`, and leaves graph edges unchanged (§2.3 / §6.4).
    for (cls_name, pairs) in &expected_class_overrides {
        for (&node_id, &ov_skill_id) in pairs {
            let expected_ov = skill_overrides[&ov_skill_id.to_string()]
                .as_object()
                .expect("override entry");
            let expected_name = expected_ov["name"].as_str().expect("override name");

            let base_insp = db
                .inspect_node(&node_id.to_string(), None)
                .expect("inspect base node");
            let cls_insp = db
                .inspect_node(&node_id.to_string(), Some(cls_name))
                .expect("inspect overridden node");

            assert!(!base_insp.override_applied);
            assert!(cls_insp.override_applied);
            assert_eq!(cls_insp.resolved_scope, *cls_name);
            assert_eq!(cls_insp.name, expected_name);
            assert_eq!(
                cls_insp
                    .base_node
                    .as_ref()
                    .expect("base_node info")
                    .override_skill,
                Some(ov_skill_id)
            );
            assert_eq!(
                cls_insp.base_node.as_ref().unwrap().base_name,
                base_insp.name
            );

            // Graph topology (neighbor node IDs) MUST remain identical under overridePairs.
            let base_nbr_ids: Vec<u32> = base_insp.neighbors.iter().map(|n| n.node_id).collect();
            let cls_nbr_ids: Vec<u32> = cls_insp.neighbors.iter().map(|n| n.node_id).collect();
            assert_eq!(
                base_nbr_ids, cls_nbr_ids,
                "{cls_name} override for node {node_id} must not alter edges"
            );
        }
    }

    // Verify Witch3b (Abyssal Lich) ascendancy overridePairs via both internal ID and display name.
    for (&node_id, &ov_skill_id) in &expected_witch3b_overrides {
        let expected_name = skill_overrides[&ov_skill_id.to_string()]["name"]
            .as_str()
            .expect("override name");
        let by_id = db
            .inspect_node(&node_id.to_string(), Some("Witch3b"))
            .expect("inspect Witch3b by id");
        let by_name = db
            .inspect_node(&node_id.to_string(), Some("Abyssal Lich"))
            .expect("inspect Witch3b by display name");
        assert!(by_id.override_applied);
        assert_eq!(by_id.resolved_scope, "Witch3b");
        assert_eq!(by_id.name, expected_name);
        assert_eq!(by_id.ascendancy_class.as_deref(), Some("Witch"));
        assert_eq!(by_id.name, by_name.name);
        assert_eq!(by_id.stats, by_name.stats);
    }

    // Spot-check landmark Shadow & Duelist notable overrides by ID, overridden name, and base name.
    let from_shadows = db
        .inspect_node("63064", Some("Shadow"))
        .expect("63064 Shadow");
    assert_eq!(from_shadows.name, "From the Shadows");
    assert_eq!(
        from_shadows.base_node.as_ref().unwrap().base_name,
        "Mystic Stance"
    );
    assert!(
        from_shadows
            .stats
            .iter()
            .any(|s| s.contains("Ambushing Skills"))
    );
    // Neighbors of 63064 (30634, 65437) must also show their Shadow-overridden names ("Evasion").
    assert_eq!(from_shadows.neighbors.len(), 2);
    assert!(
        from_shadows
            .neighbors
            .iter()
            .all(|n| n.name == "Evasion" && n.scope == "Shadow")
    );

    // Looking up by Shadow-only override name works both with and without `--class Shadow`.
    let by_ov_name_scoped = db
        .inspect_node("From the Shadows", Some("Shadow"))
        .expect("From the Shadows with Shadow");
    assert_eq!(by_ov_name_scoped.node_id, 63064);
    assert!(by_ov_name_scoped.override_applied);

    let by_ov_name_unscoped = db
        .inspect_node("From the Shadows", None)
        .expect("From the Shadows without class");
    assert_eq!(by_ov_name_unscoped.node_id, 63064);
    assert_eq!(by_ov_name_unscoped.resolved_scope, "Shadow");

    // Looking up by base name "Mystic Stance" with `--class Shadow` resolves the Shadow override.
    let by_base_with_shadow = db
        .inspect_node("Mystic Stance", Some("Shadow"))
        .expect("Mystic Stance with Shadow");
    assert_eq!(by_base_with_shadow.node_id, 63064);
    assert_eq!(by_base_with_shadow.name, "From the Shadows");
    assert!(by_base_with_shadow.override_applied);

    // Duelist landmark override: 11037 (Volatile Catalyst -> Combatant).
    let combatant = db
        .inspect_node("Combatant", Some("Duelist"))
        .expect("Combatant Duelist");
    assert_eq!(combatant.node_id, 11037);
    assert!(combatant.override_applied);
    assert_eq!(
        combatant.base_node.as_ref().unwrap().base_name,
        "Volatile Catalyst"
    );
    assert!(combatant.stats.iter().any(|s| s.contains("Shield")));
    assert_eq!(combatant.neighbors.len(), 2);
    assert!(
        combatant
            .neighbors
            .iter()
            .all(|n| n.name == "Block and Parry Debuff Magnitude" && n.scope == "Duelist")
    );

    // Special passive fields: anoint recipe, unlockConstraint, variants, weapon-set grant.
    let fast_toxins = db
        .inspect_node("Fast Acting Toxins", None)
        .expect("node 55");
    assert_eq!(fast_toxins.node_id, 55);
    assert_eq!(
        fast_toxins.anoint_recipe,
        vec![
            "LiquidParanoia",
            "DilutedLiquidGreed",
            "ConcentratedLiquidIsolation"
        ]
    );
    assert_eq!(fast_toxins.coverage_status, CoverageOverallStatus::Full);

    let hidden_forms = db.inspect_node("479", None).expect("node 479");
    let uc = hidden_forms
        .unlock_constraint
        .as_ref()
        .expect("unlockConstraint");
    assert_eq!(uc.ascendancy.as_deref(), Some("Druid1"));
    assert_eq!(uc.required_nodes.len(), 1);
    assert_eq!(uc.required_nodes[0].id, 5571);
    assert_eq!(
        uc.required_nodes[0].name.as_deref(),
        Some("The Unseen Path")
    );

    let grand_heist = db.inspect_node("42151", None).expect("node 42151");
    assert!(grand_heist.flags.is_multiple_choice_variant);
    assert_eq!(grand_heist.variants.len(), 3);
    assert!(
        grand_heist
            .variants
            .iter()
            .any(|v| v.effect_id == 15108 && v.coverage_status == CoverageOverallStatus::None)
    );
    assert!(
        grand_heist
            .variants
            .iter()
            .any(|v| v.effect_id == 42117 && v.coverage_status == CoverageOverallStatus::Full)
    );

    let manifold = db
        .inspect_node("Manifold Master", Some("Duelist"))
        .expect("50042");
    assert_eq!(manifold.node_id, 50042);
    assert_eq!(manifold.weapon_passive_points_granted, Some(6));
    assert_eq!(manifold.passive_points_granted, Some(-6));
    assert_eq!(manifold.coverage_status, CoverageOverallStatus::Partial);

    // Error handling: unknown class, unknown ID, typo name suggests close matches.
    assert!(db.inspect_node("50042", Some("InvalidClass")).is_err());
    assert!(db.inspect_node("9999999", None).is_err());
    let typo_err = db
        .inspect_node("Manifold Mastr", None)
        .unwrap_err()
        .to_string();
    assert!(
        typo_err.contains("not found"),
        "expected helpful not-found error, got: {typo_err}"
    );
}

// ---------------------------------------------------------------------------
// 3. Cross-check: `coverage` table in `poe2.db` vs `pob2_worker.lua` runtime flags
// ---------------------------------------------------------------------------

/// Shortest-path BFS over `passive_edges` staying inside either the main tree (`asc_filter = None`)
/// or a single ascendancy (`asc_filter = Some("Shadow1")`), skipping gated/variant/choice nodes
/// unless explicitly targeted.
fn bfs_path_in_db(db: &IndexDb, start: u32, target: u32, asc_filter: Option<&str>) -> Vec<u32> {
    if start == target {
        return vec![start];
    }
    let mut parent: HashMap<u32, u32> = HashMap::new();
    let mut queue = VecDeque::new();
    parent.insert(start, start);
    queue.push_back(start);

    while let Some(u) = queue.pop_front() {
        for v in db.passive_neighbors(u).expect("neighbors") {
            if parent.contains_key(&v) {
                continue;
            }
            let ent = db
                .get_entity("passive", &v.to_string(), "")
                .expect("get entity")
                .expect("neighbor exists");
            let obj = ent.json.as_object().expect("passive object");
            let node_asc = obj.get("ascendancyId").and_then(JsonValue::as_str);
            if node_asc != asc_filter {
                continue;
            }
            if v != target
                && (obj.get("unlockConstraint").is_some_and(|x| !x.is_null())
                    || obj
                        .get("isMultipleChoiceVariant")
                        .and_then(JsonValue::as_bool)
                        .unwrap_or(false)
                    || obj
                        .get("isMultipleChoice")
                        .and_then(JsonValue::as_bool)
                        .unwrap_or(false))
            {
                continue;
            }
            parent.insert(v, u);
            if v == target {
                let mut path = vec![target];
                let mut cur = target;
                while cur != start {
                    cur = parent[&cur];
                    path.push(cur);
                }
                path.reverse();
                return path;
            }
            queue.push_back(v);
        }
    }
    panic!("no BFS path from {start} to {target} (asc_filter={asc_filter:?})");
}

fn build_connected_spec(
    db: &IndexDb,
    class_name: &str,
    class_start: u32,
    asc_id: &str,
    asc_start: u32,
    main_targets: &[u32],
    asc_targets: &[u32],
) -> BuildSpec {
    let mut nodes: BTreeSet<u32> = BTreeSet::new();
    for &t in main_targets {
        for nid in bfs_path_in_db(db, class_start, t, None) {
            if nid != class_start {
                nodes.insert(nid);
            }
        }
    }
    for &t in asc_targets {
        for nid in bfs_path_in_db(db, asc_start, t, Some(asc_id)) {
            if nid != asc_start {
                nodes.insert(nid);
            }
        }
    }

    // Assign every allocated generic attribute node so PoB2 has 0 unassigned-attribute mismatches.
    let mut dex_attrs = Vec::new();
    for &nid in &nodes {
        let ent = db
            .get_entity("passive", &nid.to_string(), "")
            .expect("get passive")
            .expect("passive exists");
        if ent
            .json
            .get("isGenericAttribute")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false)
        {
            dex_attrs.push(nid);
        }
    }

    BuildSpec {
        meta: MetaSpec {
            slug: format!(
                "m2-cov-{}-{}",
                class_name.to_lowercase(),
                asc_id.to_lowercase()
            ),
            milestone: "endgame".to_string(),
            profile: "balanced".to_string(),
            ..Default::default()
        },
        character: CharacterSpec {
            class: class_name.to_string(),
            ascendancy: asc_id.to_string(),
            level: 100,
            main_socket_group: 1,
            weapon_set: 1,
        },
        tree: TreeSpec {
            nodes: nodes.into_iter().collect(),
            attributes: AttributeOverrides {
                dex: dex_attrs,
                ..Default::default()
            },
            ..Default::default()
        },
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

#[derive(Default, Debug)]
struct CrossCheckTally {
    total_nodes_checked: usize,
    main_notables: usize,
    keystones: usize,
    shadow_overrides: usize,
    duelist_overrides: usize,
    asc_nodes_by_id: BTreeMap<String, usize>,
    status_full: usize,
    status_partial_only: usize,
    status_unknown_only: usize,
    status_both_unknown_and_extra: usize,
    variants_checked: usize,
}

fn verify_applied_coverage_against_db(
    db: &IndexDb,
    label: &str,
    class_name: &str,
    applied: &AppliedStateReport,
    tally: &mut CrossCheckTally,
) {
    assert!(
        !applied.has_mismatches(),
        "{label}: expected 0 APPLIED_STATE_MISMATCH, got {}",
        applied.mismatch_summary()
    );

    let worker_cov_map: HashMap<u32, &PassiveCoverage> = applied
        .coverage
        .passives
        .iter()
        .map(|pc| (pc.node_id, pc))
        .collect();

    for kept in &applied.kept_passives {
        let nid = kept.node_id;
        let id_str = nid.to_string();
        let insp = db
            .inspect_node(&id_str, Some(class_name))
            .unwrap_or_else(|e| panic!("{label}: inspect_node({nid}, {class_name}) failed: {e}"));

        // Determine the exact coverage rows in `data/poe2.db` for this allocated node:
        // - If a variant effect is active on this node, combine base coverage + `variant:<effectId>`.
        // - Otherwise use the effective scope's coverage rows (`class_name` override if present, else `""`).
        let mut cov_rows = db
            .entity_coverage("passive", &id_str, &insp.resolved_scope)
            .expect("query base/override coverage");
        let mut is_variant = false;
        if let Some(&effect_id) = applied.variant_choices.get(&nid) {
            is_variant = true;
            let vscope = format!("variant:{effect_id}");
            cov_rows.extend(
                db.entity_coverage("passive", &id_str, &vscope)
                    .expect("query variant coverage"),
            );
        }

        let (_status, db_counts) = summarize_coverage(&cov_rows);
        let db_has_unknown = db_counts.none > 0;
        let db_has_extra = db_counts.partial > 0;

        let worker_entry = worker_cov_map.get(&nid).copied();
        let worker_unknown = worker_entry.is_some_and(|w| w.unknown);
        let worker_extra = worker_entry.is_some_and(|w| w.extra);
        let worker_unparsed: Vec<&str> = worker_entry
            .map(|w| w.unparsed_lines.iter().map(String::as_str).collect())
            .unwrap_or_default();
        let worker_partial: Vec<&str> = worker_entry
            .map(|w| w.partial_lines.iter().map(|p| p.line.as_str()).collect())
            .unwrap_or_default();

        let db_unparsed: Vec<&str> = cov_rows
            .iter()
            .filter(|r| r.status == "none")
            .map(|r| r.line.as_str())
            .collect();
        let db_partial: Vec<&str> = cov_rows
            .iter()
            .filter(|r| r.status == "partial")
            .map(|r| r.line.as_str())
            .collect();

        // Exact line-by-line agreement between `coverage` table and PoB2 worker's runtime
        // `node.sd` / `node.mods` inspection holds for EVERY allocated passive — including
        // main-tree notables, keystones, ascendancy nodes, class overrides, and variants.
        assert_eq!(
            db_unparsed, worker_unparsed,
            "{label}: node {nid} ({}, scope={:?}) DB unparsed lines != worker unparsed_lines",
            insp.name, insp.resolved_scope
        );
        assert_eq!(
            db_partial, worker_partial,
            "{label}: node {nid} ({}, scope={:?}) DB partial lines != worker partial_lines",
            insp.name, insp.resolved_scope
        );

        // Upstream PoB2 `PassiveSpec:ReplaceNode` (PassiveSpec.lua:2237-2253) copies `sd`/`mods`
        // from switchable/variant options but omits copying `unknown`/`extra` flags onto the spec
        // node. Thus:
        // - For all non-replaced nodes (main-tree notables, keystones, regular ascendancy nodes),
        //   both `node.unknown`/`node.extra` AND `NodeInspection.coverage_flags` match `coverage`.
        // - For replaced nodes (class overrides & variants), runtime `node.mods` (verified above)
        //   and `NodeInspection.coverage_flags` (from `tree.nodes[id].options`) match `coverage`.
        if !insp.override_applied && !is_variant {
            assert_eq!(
                db_has_unknown, worker_unknown,
                "{label}: node {nid} ({}) DB none={} vs worker node.unknown={worker_unknown}",
                insp.name, db_counts.none
            );
            assert_eq!(
                db_has_extra, worker_extra,
                "{label}: node {nid} ({}) DB partial={} vs worker node.extra={worker_extra}",
                insp.name, db_counts.partial
            );
            assert_eq!(
                insp.coverage_flags.unknown, worker_unknown,
                "{label}: node {nid} ({}) inspect_node coverage_flags.unknown mismatch",
                insp.name
            );
            assert_eq!(
                insp.coverage_flags.extra, worker_extra,
                "{label}: node {nid} ({}) inspect_node coverage_flags.extra mismatch",
                insp.name
            );
        } else if !is_variant {
            assert_eq!(
                insp.coverage_flags.unknown, db_has_unknown,
                "{label}: overridden node {nid} ({}) coverage_flags.unknown mismatch",
                insp.name
            );
            assert_eq!(
                insp.coverage_flags.extra, db_has_extra,
                "{label}: overridden node {nid} ({}) coverage_flags.extra mismatch",
                insp.name
            );
        } else {
            tally.variants_checked += 1;
        }

        tally.total_nodes_checked += 1;
        if insp.flags.is_keystone {
            tally.keystones += 1;
        } else if insp.flags.is_notable && insp.ascendancy_id.is_none() {
            tally.main_notables += 1;
        }
        if insp.override_applied {
            match insp.resolved_scope.as_str() {
                "Shadow" => tally.shadow_overrides += 1,
                "Duelist" => tally.duelist_overrides += 1,
                _ => {}
            }
        }
        if let Some(ref aid) = insp.ascendancy_id
            && !insp.flags.is_ascendancy_start
        {
            *tally.asc_nodes_by_id.entry(aid.clone()).or_insert(0) += 1;
        }

        match (db_has_unknown, db_has_extra) {
            (false, false) => {
                if db_counts.full > 0 {
                    tally.status_full += 1;
                }
            }
            (false, true) => tally.status_partial_only += 1,
            (true, false) => tally.status_unknown_only += 1,
            (true, true) => tally.status_both_unknown_and_extra += 1,
        }
    }
}

#[test]
fn m2_coverage_table_agrees_with_pob2_worker_runtime_flags() {
    let paths = workspace_paths();
    let db = open_shared_db();
    let mut sup = PobSupervisor::with_defaults(paths.clone()).expect("spawn PobSupervisor");
    let ctx_endgame = MilestoneContext::for_milestone("endgame").expect("endgame ctx");
    let ctx_maps = MilestoneContext::for_milestone("early-maps").expect("early-maps ctx");

    let mut tally = CrossCheckTally::default();

    // 1. Shadow / Assassin (`Shadow1`):
    //    - Keystones: 55208 Arcane Archery (full), 56349 Chaos Inoculation (full),
    //      34497 Heartstopper (partial/extra), 25520 Resonance (none/unknown),
    //      14793 Embrace the Night (unknown + extra).
    //    - Main-tree notables: 44914 Eye for Trouble (partial), 62431 Anticipation (none),
    //      56893 Thicket Warding (unknown + extra), plus Shadow overrides 63064/34168/36479/7344.
    //    - Assassin (`Shadow1`) ascendancy nodes: 19530 First Blood (full), 12799 Reaper's Touch
    //      (partial), 1053 Prospero's Blade (none), 63282 Dark Fortune (unknown + extra).
    let shadow_assassin = build_connected_spec(
        &db,
        "Shadow",
        44683,
        "Shadow1",
        5162,
        &[
            55208, 56349, 34497, 25520, 14793, 44914, 62431, 56893, 63064, 34168, 36479, 7344,
        ],
        &[19530, 12799, 1053, 63282],
    );
    let xml1 = buildspec_to_xml(&shadow_assassin, &ctx_endgame).expect("render shadow1 xml");
    let loaded1 = sup.load_xml(&xml1).expect("load shadow1");
    verify_applied_coverage_against_db(
        &db,
        "Shadow/Assassin",
        "Shadow",
        &loaded1.applied_state,
        &mut tally,
    );

    // 2. Shadow / Infiltrator (`Shadow2`) — real full-gear fixture with variant node 42151 (15108).
    let shadow2_spec = BuildSpec::from_file(
        &paths
            .root
            .join("tests/fixtures/regress/shadow_infiltrator_endgame.toml"),
    )
    .expect("load shadow_infiltrator_endgame.toml");
    let xml2 = buildspec_to_xml(&shadow2_spec, &ctx_endgame).expect("render shadow2 xml");
    let loaded2 = sup.load_xml(&xml2).expect("load shadow2");
    verify_applied_coverage_against_db(
        &db,
        "Shadow/Infiltrator",
        "Shadow",
        &loaded2.applied_state,
        &mut tally,
    );

    // 3. Duelist / Master at Arms (`Duelist1`) — real 3-WS fixture including 50042 Manifold Master.
    let duelist1_spec = BuildSpec::from_file(
        &paths
            .root
            .join("tests/fixtures/regress/duelist_maa_triset.toml"),
    )
    .expect("load duelist_maa_triset.toml");
    let xml3 = buildspec_to_xml(&duelist1_spec, &ctx_maps).expect("render duelist1 xml");
    let loaded3 = sup.load_xml(&xml3).expect("load duelist1");
    verify_applied_coverage_against_db(
        &db,
        "Duelist/MasterAtArms",
        "Duelist",
        &loaded3.applied_state,
        &mut tally,
    );

    // 4. Duelist / Knight (`Duelist2`):
    //    - Keystones: 9085 Crimson Assault (full), 28492 Iron Reflexes (full),
    //      33420 Trarthan Ingenuity (none/unknown), 14540 Unwavering Stance (none/unknown).
    //    - Main-tree notables: 20827 Full Counter (partial), 64327 Defender's Resolve (none),
    //      plus Duelist overrides 11037 Combatant (full), 41210 Armed to the Teeth, 44605, 44836, 56910.
    //    - Knight (`Duelist2`) ascendancy nodes: 7040 Glorious Entrance (full),
    //      39210 Honourbound (partial/extra), 14460 Oathsworn (none/unknown),
    //      60095 Righteous Bastion (none/unknown).
    let duelist_knight = build_connected_spec(
        &db,
        "Duelist",
        50986,
        "Duelist2",
        39383,
        &[
            9085, 28492, 33420, 14540, 20827, 64327, 11037, 41210, 44605, 44836, 56910,
        ],
        &[7040, 39210, 14460, 60095],
    );
    let xml4 = buildspec_to_xml(&duelist_knight, &ctx_endgame).expect("render duelist2 xml");
    let loaded4 = sup.load_xml(&xml4).expect("load duelist2");
    verify_applied_coverage_against_db(
        &db,
        "Duelist/Knight",
        "Duelist",
        &loaded4.applied_state,
        &mut tally,
    );

    sup.shutdown().expect("clean worker shutdown");

    // Ensure the cross-check exercised every required category & every coverage status.
    assert!(
        tally.total_nodes_checked >= 200,
        "expected >=200 total checked passives, got {:?}",
        tally
    );
    assert!(tally.main_notables >= 15, "tally={tally:?}");
    assert!(tally.keystones >= 9, "tally={tally:?}");
    assert!(tally.shadow_overrides >= 10, "tally={tally:?}");
    assert!(tally.duelist_overrides >= 10, "tally={tally:?}");
    for asc in ["Shadow1", "Shadow2", "Duelist1", "Duelist2"] {
        assert!(
            tally.asc_nodes_by_id.get(asc).copied().unwrap_or(0) >= 4,
            "expected >=4 checked ascendancy nodes for {asc}, tally={tally:?}"
        );
    }
    assert!(tally.status_full >= 50, "tally={tally:?}");
    assert!(tally.status_partial_only >= 5, "tally={tally:?}");
    assert!(tally.status_unknown_only >= 10, "tally={tally:?}");
    assert!(tally.status_both_unknown_and_extra >= 3, "tally={tally:?}");
    assert!(tally.variants_checked >= 1, "tally={tally:?}");
}

// ---------------------------------------------------------------------------
// 4. Fixed FTS5 query assertions across all major entity kinds & scopes
// ---------------------------------------------------------------------------

#[test]
fn m2_fixed_fts5_query_assertions() {
    let db = open_shared_db();

    struct ExpectedQuery<'a> {
        text: &'a str,
        kind: Option<&'a str>,
        scope: Option<&'a str>,
        expected_top_id: &'a str,
        expected_top_name: &'a str,
        expected_coverage: CoverageOverallStatus,
    }

    let cases = [
        ExpectedQuery {
            text: "Fireball",
            kind: Some("gem"),
            scope: None,
            expected_top_id: "Metadata/Items/Gem/SkillGemFireball",
            expected_top_name: "Fireball",
            expected_coverage: CoverageOverallStatus::Full,
        },
        ExpectedQuery {
            text: "Controlled Destruction",
            kind: Some("support"),
            scope: None,
            expected_top_id: "Metadata/Items/Gems/SupportGemControlledDestruction",
            expected_top_name: "Controlled Destruction",
            expected_coverage: CoverageOverallStatus::Full,
        },
        ExpectedQuery {
            text: "Astramentis",
            kind: Some("unique"),
            scope: None,
            expected_top_id: "Astramentis, Stellar Amulet",
            expected_top_name: "Astramentis",
            expected_coverage: CoverageOverallStatus::Full,
        },
        ExpectedQuery {
            text: "Solar Amulet",
            kind: Some("base"),
            scope: None,
            expected_top_id: "Metadata/Items/Amulets/FourAmulet9",
            expected_top_name: "Solar Amulet",
            expected_coverage: CoverageOverallStatus::Full,
        },
        ExpectedQuery {
            text: "additional Weapon Set",
            kind: Some("passive"),
            scope: None,
            expected_top_id: "50042",
            expected_top_name: "Manifold Master",
            expected_coverage: CoverageOverallStatus::Partial,
        },
        ExpectedQuery {
            text: "Chaos Inoculation",
            kind: Some("passive"),
            scope: None,
            expected_top_id: "56349",
            expected_top_name: "Chaos Inoculation",
            expected_coverage: CoverageOverallStatus::Full,
        },
        ExpectedQuery {
            text: "From the Shadows",
            kind: Some("passive"),
            scope: Some("Shadow"),
            expected_top_id: "63064",
            expected_top_name: "From the Shadows",
            expected_coverage: CoverageOverallStatus::Partial,
        },
        ExpectedQuery {
            text: "Combatant",
            kind: Some("passive"),
            scope: Some("Duelist"),
            expected_top_id: "11037",
            expected_top_name: "Combatant",
            expected_coverage: CoverageOverallStatus::Full,
        },
        // Punctuation (`:`, `'`) must not break FTS5 MATCH syntax.
        ExpectedQuery {
            text: "Target: Cadigan's Forge",
            kind: Some("passive"),
            scope: None,
            expected_top_id: "15622",
            expected_top_name: "Target: Cadigan's Forge",
            expected_coverage: CoverageOverallStatus::Partial,
        },
        // Hyphen (`-`) must not be misread as FTS5 NOT operator.
        ExpectedQuery {
            text: "Battle-hardened",
            kind: Some("passive"),
            scope: Some(""),
            expected_top_id: "56910",
            expected_top_name: "Battle-hardened",
            expected_coverage: CoverageOverallStatus::Full,
        },
        ExpectedQuery {
            text: "Infiltrator",
            kind: Some("ascendancy"),
            scope: Some("Shadow"),
            expected_top_id: "Shadow2",
            expected_top_name: "Infiltrator",
            expected_coverage: CoverageOverallStatus::NoLines,
        },
        ExpectedQuery {
            text: "Master at Arms",
            kind: Some("ascendancy"),
            scope: Some("Duelist"),
            expected_top_id: "Duelist1",
            expected_top_name: "Master at Arms",
            expected_coverage: CoverageOverallStatus::NoLines,
        },
        ExpectedQuery {
            text: "Abyssal Lich",
            kind: Some("ascendancy"),
            scope: Some("Witch"),
            expected_top_id: "Witch3b",
            expected_top_name: "Abyssal Lich",
            expected_coverage: CoverageOverallStatus::NoLines,
        },
    ];

    for case in &cases {
        let resp = db
            .query(
                case.text,
                &QueryOptions {
                    kind: case.kind.map(ToString::to_string),
                    scope: case.scope.map(ToString::to_string),
                    limit: 10,
                },
            )
            .unwrap_or_else(|e| panic!("query {:?} failed: {e}", case.text));
        assert!(
            !resp.hits.is_empty(),
            "expected hits for query {:?} (kind={:?}, scope={:?})",
            case.text,
            case.kind,
            case.scope
        );
        let top = &resp.hits[0];
        assert_eq!(
            top.id, case.expected_top_id,
            "top id mismatch for {:?}: got {} ({})",
            case.text, top.id, top.name
        );
        assert_eq!(
            top.name, case.expected_top_name,
            "top name mismatch for {:?}",
            case.text
        );
        assert_eq!(
            top.coverage_status, case.expected_coverage,
            "coverage status mismatch for {:?} ({})",
            case.text, top.id
        );
        if let Some(expected_kind) = case.kind {
            assert!(resp.hits.iter().all(|h| h.kind == expected_kind));
        }
        if let Some(expected_scope) = case.scope {
            assert!(
                resp.hits
                    .iter()
                    .all(|h| h.scope.eq_ignore_ascii_case(expected_scope))
            );
        }
    }

    // Scoped mod search (`--kind mod --scope Item`).
    let mod_resp = db
        .query(
            "Cold damage to Attacks",
            &QueryOptions {
                kind: Some("mod".to_string()),
                scope: Some("Item".to_string()),
                limit: 5,
            },
        )
        .expect("mod query");
    assert_eq!(mod_resp.hits.len(), 5);
    assert!(
        mod_resp
            .hits
            .iter()
            .all(|h| h.kind == "mod" && h.scope == "Item")
    );
    assert!(
        mod_resp
            .hits
            .iter()
            .any(|h| h.stats.iter().any(|s| s.contains("Cold")))
    );

    // Exact ID lookup via `query` works for both numeric passive IDs and gem metadata IDs.
    let by_gem_id = db
        .query(
            "Metadata/Items/Gem/SkillGemFireball",
            &QueryOptions::default(),
        )
        .expect("exact gem id query");
    assert_eq!(by_gem_id.hits[0].id, "Metadata/Items/Gem/SkillGemFireball");
    assert_eq!(by_gem_id.hits[0].kind, "gem");

    let by_node_id = db
        .query(
            "50042",
            &QueryOptions {
                kind: Some("passive".to_string()),
                scope: None,
                limit: 5,
            },
        )
        .expect("exact passive id query");
    assert_eq!(by_node_id.hits[0].id, "50042");
    assert_eq!(by_node_id.hits[0].name, "Manifold Master");

    // Prefix search + boolean OR + `--limit`.
    let or_resp = db
        .query(
            "Fireball OR Spark",
            &QueryOptions {
                kind: Some("gem".to_string()),
                scope: None,
                limit: 5,
            },
        )
        .expect("OR query");
    let names: Vec<&str> = or_resp.hits.iter().map(|h| h.name.as_str()).collect();
    assert!(names.contains(&"Fireball"), "names={names:?}");
    assert!(names.contains(&"Spark"), "names={names:?}");

    let prefix_resp = db
        .query(
            "infiltrat*",
            &QueryOptions {
                kind: Some("passive".to_string()),
                scope: None,
                limit: 3,
            },
        )
        .expect("prefix query");
    assert_eq!(prefix_resp.hits.len(), 3);

    // Invalid `--kind` must fail loudly.
    assert!(
        db.query(
            "Fireball",
            &QueryOptions {
                kind: Some("nonexistent_kind".to_string()),
                scope: None,
                limit: 5,
            },
        )
        .is_err()
    );
}

// ---------------------------------------------------------------------------
// 5. CLI end-to-end tests (`poe2lab query` & `poe2lab node`, `--json` & pretty)
// ---------------------------------------------------------------------------

#[test]
fn m2_cli_query_and_node_json_and_pretty_outputs() {
    let paths = workspace_paths();
    let db_arg = shared_index().db_path.to_str().expect("utf8 db path");

    // 1. `poe2lab query ... --json`
    let q_out = Command::new(poe2lab_bin())
        .args([
            "--root",
            paths.root.to_str().unwrap(),
            "query",
            "additional Weapon Set",
            "--kind",
            "passive",
            "--limit",
            "5",
            "--db",
            db_arg,
            "--json",
        ])
        .output()
        .expect("run poe2lab query --json");
    assert!(
        q_out.status.success(),
        "query --json failed: {}",
        String::from_utf8_lossy(&q_out.stderr)
    );
    let q_resp: QueryResponse =
        serde_json::from_slice(&q_out.stdout).expect("parse QueryResponse JSON");
    assert_eq!(q_resp.hits.len(), 1);
    assert_eq!(q_resp.hits[0].id, "50042");
    assert_eq!(q_resp.hits[0].name, "Manifold Master");
    assert_eq!(q_resp.hits[0].coverage_counts.full, 2);
    assert_eq!(q_resp.hits[0].coverage_counts.none, 2);

    // 2. `poe2lab query ... --scope Shadow --json`
    let q_shadow = Command::new(poe2lab_bin())
        .args([
            "--root",
            paths.root.to_str().unwrap(),
            "query",
            "From the Shadows",
            "--kind",
            "passive",
            "--scope",
            "Shadow",
            "--db",
            db_arg,
            "--json",
        ])
        .output()
        .expect("run poe2lab query --scope Shadow");
    assert!(q_shadow.status.success());
    let q_shadow_resp: QueryResponse =
        serde_json::from_slice(&q_shadow.stdout).expect("parse Shadow query JSON");
    assert_eq!(q_shadow_resp.hits[0].id, "63064");
    assert_eq!(q_shadow_resp.hits[0].scope, "Shadow");

    // 3. `poe2lab node 63064 --class Shadow --json`
    let n_shadow = Command::new(poe2lab_bin())
        .args([
            "--root",
            paths.root.to_str().unwrap(),
            "node",
            "63064",
            "--class",
            "Shadow",
            "--db",
            db_arg,
            "--json",
        ])
        .output()
        .expect("run poe2lab node 63064 --class Shadow --json");
    assert!(
        n_shadow.status.success(),
        "node --json failed: {}",
        String::from_utf8_lossy(&n_shadow.stderr)
    );
    let insp_shadow: NodeInspection =
        serde_json::from_slice(&n_shadow.stdout).expect("parse NodeInspection JSON");
    assert_eq!(insp_shadow.node_id, 63064);
    assert_eq!(insp_shadow.name, "From the Shadows");
    assert!(insp_shadow.override_applied);
    assert_eq!(insp_shadow.resolved_scope, "Shadow");
    assert_eq!(insp_shadow.neighbors.len(), 2);
    assert_eq!(insp_shadow.coverage_lines.len(), 3);
    assert!(insp_shadow.coverage_flags.extra);

    // 4. `poe2lab node "Combatant" --class Duelist --json`
    let n_duelist = Command::new(poe2lab_bin())
        .args([
            "--root",
            paths.root.to_str().unwrap(),
            "node",
            "Combatant",
            "--class",
            "Duelist",
            "--db",
            db_arg,
            "--json",
        ])
        .output()
        .expect("run poe2lab node Combatant --class Duelist --json");
    assert!(n_duelist.status.success());
    let insp_duelist: NodeInspection =
        serde_json::from_slice(&n_duelist.stdout).expect("parse Duelist NodeInspection");
    assert_eq!(insp_duelist.node_id, 11037);
    assert!(insp_duelist.override_applied);
    assert_eq!(insp_duelist.coverage_status, CoverageOverallStatus::Full);

    // 5. Pretty (non-JSON) output smoke checks for both commands.
    let q_pretty = Command::new(poe2lab_bin())
        .args([
            "--root",
            paths.root.to_str().unwrap(),
            "query",
            "Fireball",
            "--kind",
            "gem",
            "--limit",
            "3",
            "--db",
            db_arg,
        ])
        .output()
        .expect("run pretty query");
    assert!(q_pretty.status.success());
    let q_pretty_str = String::from_utf8_lossy(&q_pretty.stdout);
    assert!(q_pretty_str.contains("Fireball"));
    assert!(q_pretty_str.contains("coverage=full"));

    let n_pretty = Command::new(poe2lab_bin())
        .args([
            "--root",
            paths.root.to_str().unwrap(),
            "node",
            "55",
            "--db",
            db_arg,
        ])
        .output()
        .expect("run pretty node");
    assert!(n_pretty.status.success());
    let n_pretty_str = String::from_utf8_lossy(&n_pretty.stdout);
    assert!(n_pretty_str.contains("Fast Acting Toxins"));
    assert!(n_pretty_str.contains("anoint:"));
    assert!(n_pretty_str.contains("LiquidParanoia"));

    // 6. Missing database file produces a clear error instructing `poe2lab ingest`.
    let missing_out = Command::new(poe2lab_bin())
        .args([
            "--root",
            paths.root.to_str().unwrap(),
            "query",
            "Fireball",
            "--db",
            "/tmp/poe2lab_definitely_missing_db_12345.db",
        ])
        .output()
        .expect("run query missing db");
    assert!(!missing_out.status.success());
    let stderr = String::from_utf8_lossy(&missing_out.stderr);
    assert!(
        stderr.contains("poe2lab ingest"),
        "expected ingest hint in stderr, got: {stderr}"
    );
}

// ---------------------------------------------------------------------------
// 6. Audit F3 Regression Tests (C6, H8, H10, H11, H18, M6, M7, M9, L1)
// ---------------------------------------------------------------------------

#[test]
fn m2_f3_c6_m6_h18_multi_effect_gems_q20_and_minion_trigger_fields() {
    let db = open_shared_db();

    // 1. C6: Blade of Night aggregates EngulfedInDarknessPlayer (Grasp of Darkness)
    //    stat_sets, descriptions, and unsupported coverage lines.
    let blade_resp = db
        .query(
            "Blade of Night",
            &QueryOptions {
                kind: Some("gem".to_string()),
                scope: None,
                limit: 3,
            },
        )
        .expect("query Blade of Night");
    let blade = &blade_resp.hits[0];
    assert_eq!(blade.id, "Metadata/Items/Gems/SkillGemBladeOfNight");
    assert_eq!(
        blade.coverage_status,
        CoverageOverallStatus::Partial,
        "C6: Blade of Night must NOT falsely report full coverage"
    );
    assert!(
        blade.coverage_counts.none >= 1,
        "C6: Blade of Night must include unmapped line from EngulfedInDarknessPlayer: {:?}",
        blade.coverage_lines
    );
    assert!(
        blade
            .coverage_lines
            .iter()
            .any(|l| l.line.contains("Remnants last for") && l.status == "none"),
        "expected unmapped Remnants duration line on Blade of Night: {:?}",
        blade.coverage_lines
    );
    assert!(
        blade
            .stats
            .iter()
            .any(|s| s.contains("Engulfed in Darkness")),
        "expected Grasp of Darkness description/stats on Blade of Night: {:?}",
        blade.stats
    );
    let blade_row = db
        .get_entity("gem", "Metadata/Items/Gems/SkillGemBladeOfNight", "")
        .expect("get Blade of Night")
        .expect("Blade of Night exists");
    assert_eq!(
        blade_row.json["stat_sets"].as_array().map(Vec::len),
        Some(3),
        "Blade of Night should have 3 aggregated stat_sets (Normal Strikes, Ambushing, Grasp of Darkness)"
    );

    // 2. C6 + M6: Armour Piercing Rounds aggregates ArmourPiercingBoltsPlayer (Projectile)
    //    + ArmourPiercingBoltsAmmoPlayer (Ammunition) and Q20 Armour Break stat.
    let apr_resp = db
        .query(
            "Armour Piercing Rounds",
            &QueryOptions {
                kind: Some("gem".to_string()),
                scope: None,
                limit: 3,
            },
        )
        .expect("query Armour Piercing Rounds");
    let apr = &apr_resp.hits[0];
    assert_eq!(apr.id, "Metadata/Items/Gem/SkillGemArmourPiercingRounds");
    assert_eq!(
        apr.coverage_status,
        CoverageOverallStatus::Partial,
        "C6/M6: Armour Piercing Rounds must include Q20 unmapped Armour Break stat"
    );
    assert!(
        apr.stats
            .iter()
            .any(|s| s.contains("Hits Break") && s.contains("Armour")),
        "C6: Armour Piercing Rounds must surface Projectile stat_set lines: {:?}",
        apr.stats
    );
    assert!(
        apr.stats
            .iter()
            .any(|s| s.contains("Bolts loaded per clip")),
        "C6: Armour Piercing Rounds must retain Ammunition stat_set lines: {:?}",
        apr.stats
    );
    let apr_row = db
        .get_entity("gem", "Metadata/Items/Gem/SkillGemArmourPiercingRounds", "")
        .expect("get APR")
        .expect("APR exists");
    assert_eq!(apr_row.json["stat_sets"].as_array().map(Vec::len), Some(2));
    let apr_skill_types: Vec<&str> = apr_row.json["skill_types"]
        .as_array()
        .expect("skill_types")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert!(
        apr_skill_types.contains(&"Projectile") && apr_skill_types.contains(&"CrossbowSkill"),
        "C6: active multi-effect gem must expose Projectile/CrossbowSkill types: {apr_skill_types:?}"
    );

    // 3. M6: All 12 endgame gems with unmapped Q20 qualityStats must NOT report full coverage.
    let m6_gems = [
        "Comet",
        "Frostbolt",
        "Rolling Magma",
        "Falling Thunder",
        "Armour Breaker",
        "Snap",
        "Fangs of Frost",
        "Rolling Slam",
        "Seismic Cry",
        "Mortar Cannon",
        "Skeletal Cleric",
        "Scapegoat",
    ];
    for gem_name in m6_gems {
        let resp = db
            .query(
                gem_name,
                &QueryOptions {
                    kind: Some("gem".to_string()),
                    scope: None,
                    limit: 5,
                },
            )
            .unwrap_or_else(|e| panic!("query {gem_name} failed: {e}"));
        let hit = resp
            .hits
            .iter()
            .find(|h| h.name == gem_name)
            .unwrap_or_else(|| panic!("expected gem '{gem_name}' in query hits"));
        assert_ne!(
            hit.coverage_status,
            CoverageOverallStatus::Full,
            "M6: gem '{gem_name}' has unmapped Q20 qualityStats and must not report Full"
        );
        assert!(
            hit.coverage_counts.none >= 1,
            "M6: gem '{gem_name}' expected >=1 unmapped Q20 line, got {:?}",
            hit.coverage_counts
        );
    }

    // 4. H18: minion_skill_types, ignore_minion_types, support_gems_only,
    //    cannot_be_supported, and is_trigger are dumped cleanly on gems, supports, and skills.
    let sniper = db
        .get_entity("gem", "Metadata/Items/Gems/SkillGemSkeletalSniper", "")
        .expect("get Skeletal Sniper")
        .expect("Skeletal Sniper exists");
    let sniper_mst: Vec<&str> = sniper.json["minion_skill_types"]
        .as_array()
        .expect("minion_skill_types array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert!(
        sniper_mst.contains(&"Projectile") && sniper_mst.contains(&"Attack"),
        "H18: Skeletal Sniper must expose minion_skill_types: {sniper_mst:?}"
    );

    let barbs = db
        .get_entity("support", "Metadata/Items/Gem/SupportGemBarbs", "")
        .expect("get Barbs I")
        .expect("Barbs I exists");
    assert_eq!(barbs.json["ignore_minion_types"].as_bool(), Some(true));
    assert_eq!(barbs.json["cannot_be_supported"].as_bool(), Some(false));
    assert_eq!(barbs.json["support_gems_only"].as_bool(), Some(false));
    assert_eq!(barbs.json["is_trigger"].as_bool(), Some(false));
    let barbs_effects = barbs.json["granted_effects"]
        .as_array()
        .expect("Barbs I granted_effects");
    assert!(
        barbs_effects.iter().any(|e| {
            e["id"].as_str() == Some("TriggeredBarbsPlayer")
                && e["cannot_be_supported"].as_bool() == Some(true)
        }),
        "H18: Barbs I triggered sub-effect must preserve cannot_be_supported=true: {barbs_effects:?}"
    );

    let coc_sup = db
        .get_entity("skill", "SupportMetaCastOnCritPlayer", "")
        .expect("get SupportMetaCastOnCritPlayer")
        .expect("SupportMetaCastOnCritPlayer exists");
    assert_eq!(coc_sup.json["is_trigger"].as_bool(), Some(true));

    let conn = db.connection();
    let count_flag = |field: &str| -> i64 {
        conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM entities \
                 WHERE kind IN ('gem', 'support', 'skill') \
                   AND json_extract(json, '$.{field}') = 1"
            ),
            [],
            |r| r.get(0),
        )
        .expect("count flag")
    };
    assert_eq!(count_flag("ignore_minion_types"), 176);
    assert_eq!(count_flag("cannot_be_supported"), 6);
    assert_eq!(count_flag("is_trigger"), 18);
    let mst_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM entities \
             WHERE kind IN ('gem', 'support', 'skill') \
               AND json_array_length(json_extract(json, '$.minion_skill_types')) > 0",
            [],
            |r| r.get(0),
        )
        .expect("count minion_skill_types");
    assert!(
        mst_count >= 49,
        "H18: expected >= 49 entities with minion_skill_types, got {mst_count}"
    );
}

#[test]
fn m2_f3_h8_passive_coverage_entropy_natural_essence_and_zero_mod_extra() {
    let db = open_shared_db();

    // 1. Clean Witch override 64046 (Entropy) must NOT leak base Principal Infusion unknown/extra flags.
    let entropy = db
        .inspect_node("64046", Some("Witch"))
        .expect("inspect 64046 Witch");
    assert_eq!(entropy.name, "Entropy");
    assert!(entropy.override_applied);
    assert_eq!(entropy.resolved_scope, "Witch");
    assert_eq!(entropy.coverage_status, CoverageOverallStatus::Full);
    assert!(
        !entropy.coverage_flags.unknown && !entropy.coverage_flags.extra,
        "H8: Entropy (Witch 64046) leaked stale flags: {:?}",
        entropy.coverage_flags
    );

    // 2. Clean Druid override 5777 (Natural Essence) must NOT leak base extra flag.
    let natural_essence = db
        .inspect_node("5777", Some("Druid"))
        .expect("inspect 5777 Druid");
    assert_eq!(natural_essence.name, "Natural Essence");
    assert!(natural_essence.override_applied);
    assert_eq!(natural_essence.resolved_scope, "Druid");
    assert_eq!(natural_essence.coverage_status, CoverageOverallStatus::Full);
    assert!(
        !natural_essence.coverage_flags.unknown && !natural_essence.coverage_flags.extra,
        "H8: Natural Essence (Druid 5777) leaked stale flags: {:?}",
        natural_essence.coverage_flags
    );

    // 3. Zero-mod `m.extra` node 31288 (Impale Magnitude) must classify as `none` (unknown=true, extra=false),
    //    matching F1's `lua/pob2_worker.lua`.
    let impale_mag = db
        .inspect_node("31288", None)
        .expect("inspect 31288 Impale Magnitude");
    assert_eq!(impale_mag.name, "Impale Magnitude");
    assert_eq!(impale_mag.coverage_status, CoverageOverallStatus::None);
    assert_eq!(impale_mag.coverage_counts.none, 1);
    assert_eq!(impale_mag.coverage_counts.partial, 0);
    assert!(impale_mag.coverage_flags.unknown);
    assert!(!impale_mag.coverage_flags.extra);

    // 4. Every single passive row in `data/poe2.db` must have coverage_summary flags matching
    //    its actual `coverage` table rows (0 metatable leaks across all 5,656 passive rows).
    let mut stmt = db
        .connection()
        .prepare("SELECT id, scope, json FROM entities WHERE kind = 'passive'")
        .expect("prepare passive scan");
    let rows: Vec<(String, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("query passives")
        .collect::<Result<_, _>>()
        .expect("collect passives");
    assert_eq!(rows.len(), 5_422 + 221 + 13);
    for (id, scope, json_str) in rows {
        let val: JsonValue = serde_json::from_str(&json_str).expect("parse passive json");
        let cs = &val["coverage_summary"];
        let cov = db.entity_coverage("passive", &id, &scope).expect("cov");
        let (_status, counts) = summarize_coverage(&cov);
        assert_eq!(
            cs["unknown"].as_bool().unwrap_or(false),
            counts.none > 0,
            "H8 mismatch on passive {id} (scope={scope:?}): summary={cs}, counts={counts:?}"
        );
        assert_eq!(
            cs["extra"].as_bool().unwrap_or(false),
            counts.partial > 0,
            "H8 mismatch on passive {id} (scope={scope:?}): summary={cs}, counts={counts:?}"
        );
    }
}

#[test]
fn m2_f3_h11_m7_unique_buff_lines_multi_variants_and_exclusive_mods() {
    let db = open_shared_db();

    // 1. H11: Unique Charms surface `buffModLines` (`buff_lines`) in FTS5 search and `stats`.
    let poison_resp = db
        .query(
            "Immune to Poison",
            &QueryOptions {
                kind: Some("unique".to_string()),
                scope: None,
                limit: 5,
            },
        )
        .expect("query Immune to Poison");
    let arakaali = poison_resp
        .hits
        .iter()
        .find(|h| h.id == "Arakaali's Gift, Antidote Charm")
        .expect("H11: Arakaali's Gift must be discoverable via 'Immune to Poison'");
    assert!(
        arakaali.stats.iter().any(|s| s == "Immune to Poison"),
        "H11: Arakaali's Gift stats must include buff_line 'Immune to Poison': {:?}",
        arakaali.stats
    );

    let stun_resp = db
        .query(
            "Cannot be Stunned",
            &QueryOptions {
                kind: Some("unique".to_string()),
                scope: None,
                limit: 5,
            },
        )
        .expect("query Cannot be Stunned");
    assert!(
        stun_resp
            .hits
            .iter()
            .any(|h| h.id == "For Utopia, Stone Charm"
                && h.stats.iter().any(|s| s == "Cannot be Stunned")),
        "H11: For Utopia must be discoverable via 'Cannot be Stunned': {:?}",
        stun_resp.hits.iter().map(|h| &h.id).collect::<Vec<_>>()
    );

    // All 12 Unique Charms must have non-empty `buff_lines`.
    let mut charm_stmt = db
        .connection()
        .prepare(
            "SELECT id, json_array_length(json_extract(json, '$.buff_lines')) \
             FROM entities WHERE kind = 'unique' AND json_extract(json, '$.item_type') = 'Charm'",
        )
        .expect("prepare charms");
    let charm_rows: Vec<(String, i64)> = charm_stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .expect("query charms")
        .collect::<Result<_, _>>()
        .expect("collect charms");
    assert_eq!(charm_rows.len(), 12, "expected 12 Unique Charms");
    assert!(
        charm_rows.iter().all(|(_, len)| *len >= 1),
        "all 12 Unique Charms must capture buff_lines: {charm_rows:?}"
    );

    // 2. H11: Non-legacy multi-option variants are preserved while legacy versions are excluded.
    let prism = db
        .get_entity("unique", "Prism of Belief, Diamond", "")
        .expect("get Prism of Belief")
        .expect("Prism of Belief exists");
    let prism_exp_len = prism.json["explicit_lines"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    assert!(
        prism_exp_len >= 400,
        "H11: Prism of Belief must preserve non-legacy variants, got {prism_exp_len}"
    );

    let atd = db
        .get_entity("unique", "Against the Darkness, Time-Lost Diamond", "")
        .expect("get Against the Darkness")
        .expect("Against the Darkness exists");
    assert_eq!(
        atd.json["explicit_lines"].as_array().map(Vec::len),
        Some(23),
        "H11: Against the Darkness must preserve all 23 non-legacy variants"
    );

    let cm = db
        .get_entity("unique", "Controlled Metamorphosis, Diamond", "")
        .expect("get Controlled Metamorphosis")
        .expect("Controlled Metamorphosis exists");
    let cm_exp: Vec<&str> = cm.json["explicit_lines"]
        .as_array()
        .expect("explicit_lines")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(
        cm_exp.len(),
        10,
        "Controlled Metamorphosis should include all 8 ring variants + 2 current lines: {cm_exp:?}"
    );
    assert!(
        !cm_exp.iter().any(|l| l.contains("Chaos Resistance")),
        "Controlled Metamorphosis must exclude legacy Pre-0.4.0 version line: {cm_exp:?}"
    );

    let mageblood = db
        .get_entity("unique", "Mageblood, Utility Belt", "")
        .expect("get Mageblood")
        .expect("Mageblood exists");
    assert!(
        mageblood.json["explicit_lines"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(0)
            >= 15,
        "Mageblood 'Legacy of ...' modifiers must NOT be mistaken for legacy patch variants"
    );

    // 3. M7: `Exclusive` item mods (6,427) are ingested and searchable under scope `Exclusive`.
    assert_eq!(
        shared_index()
            .report
            .counts
            .mods_by_category
            .get("Exclusive"),
        Some(&6_427),
        "M7: expected 6,427 Exclusive mods"
    );
    let excl_resp = db
        .query(
            "Armour also applies to Chaos Damage",
            &QueryOptions {
                kind: Some("mod".to_string()),
                scope: Some("Exclusive".to_string()),
                limit: 5,
            },
        )
        .expect("query Exclusive mod");
    assert!(
        !excl_resp.hits.is_empty() && excl_resp.hits.iter().all(|h| h.scope == "Exclusive"),
        "M7: Exclusive mod query must return Exclusive hits"
    );
}

#[test]
fn m2_f3_m9_witch3b_metadata_and_class_ranked_marked_for_death() {
    let paths = workspace_paths();
    let db = open_shared_db();
    let db_arg = shared_index().db_path.to_str().expect("utf8 db path");

    // 1. M9: Witch3b (Abyssal Lich) derives node_count=19 and start_node_id=23710 from Witch3.
    let witch3b = db
        .get_entity("ascendancy", "Witch3b", "Witch")
        .expect("get Witch3b")
        .expect("Witch3b exists");
    assert_eq!(witch3b.json["node_count"].as_u64(), Some(19));
    assert_eq!(witch3b.json["start_node_id"].as_u64(), Some(23_710));
    assert_eq!(witch3b.json["base_ascendancy_id"].as_str(), Some("Witch3"));
    assert_eq!(
        witch3b.json["override_pairs"]
            .as_object()
            .map(serde_json::Map::len),
        Some(13)
    );
    assert!(
        witch3b.json["coverage_summary"]["full"]
            .as_u64()
            .unwrap_or(0)
            > 0,
        "Witch3b coverage_summary should include shared + overridden nodes"
    );

    let asc_resp = db
        .query(
            "Abyssal Lich",
            &QueryOptions {
                kind: Some("ascendancy".to_string()),
                scope: Some("Witch".to_string()),
                limit: 1,
            },
        )
        .expect("query Abyssal Lich");
    assert_eq!(asc_resp.hits[0].metadata["node_count"].as_u64(), Some(19));
    assert_eq!(
        asc_resp.hits[0].metadata["start_node_id"].as_u64(),
        Some(23_710)
    );

    // 2. M9: `Marked for Death --class Witch` returns generic 36976 over foreign Shadow1 20159.
    let mfd_witch = db
        .inspect_node("Marked for Death", Some("Witch"))
        .expect("Marked for Death Witch");
    assert_eq!(
        mfd_witch.node_id, 36_976,
        "M9: Witch must resolve generic Marked for Death (36976), not foreign Shadow1 (20159)"
    );
    assert!(mfd_witch.ascendancy_id.is_none());
    assert!(
        mfd_witch.other_matches.iter().any(|m| m.node_id == 20_159),
        "foreign Shadow1 match should remain visible in other_matches"
    );

    // Shadow1 (Assassin) prefers its own Shadow1 ascendancy notable 20159.
    let mfd_assassin = db
        .inspect_node("Marked for Death", Some("Assassin"))
        .expect("Marked for Death Assassin");
    assert_eq!(mfd_assassin.node_id, 20_159);
    assert_eq!(mfd_assassin.ascendancy_id.as_deref(), Some("Shadow1"));

    // Shadow2 (Infiltrator) cannot take Shadow1 20159, so it prefers generic 36976.
    let mfd_infiltrator = db
        .inspect_node("Marked for Death", Some("Infiltrator"))
        .expect("Marked for Death Infiltrator");
    assert_eq!(mfd_infiltrator.node_id, 36_976);

    // CLI check: `poe2lab node "Marked for Death" --class Witch --json`
    let cli_out = Command::new(poe2lab_bin())
        .args([
            "--root",
            paths.root.to_str().unwrap(),
            "node",
            "Marked for Death",
            "--class",
            "Witch",
            "--db",
            db_arg,
            "--json",
        ])
        .output()
        .expect("run poe2lab node Marked for Death --class Witch --json");
    assert!(
        cli_out.status.success(),
        "CLI failed: {}",
        String::from_utf8_lossy(&cli_out.stderr)
    );
    let cli_insp: NodeInspection =
        serde_json::from_slice(&cli_out.stdout).expect("parse CLI NodeInspection");
    assert_eq!(cli_insp.node_id, 36_976);
}

#[test]
fn m2_f3_h10_l1_overlay_precedence_validation_stats_and_schema_version() {
    let paths = workspace_paths();
    let dir = tempdir().expect("tempdir");

    // 1. H10: Invalid calendar date (`2026-99-99`) is rejected before Lua runs.
    let bad_date_overlay = dir.path().join("bad_date.toml");
    fs::write(
        &bad_date_overlay,
        r#"
schema_version = 1
target_patch = "1.0"

[[entities]]
kind = "unique"
id = "Bad Date Dagger, Glass Shank"
name = "Bad Date Dagger"
source_url = "https://poe2db.tw/us/Bad_Date_Dagger"
verified_on = "2026-99-99"

[entities.payload]
base_name = "Glass Shank"
"#,
    )
    .expect("write bad date overlay");
    let err = run_ingest(
        &paths,
        &IngestOptions {
            db_path: Some(dir.path().join("should_not_exist_1.db")),
            overlay_path: Some(bad_date_overlay),
        },
    )
    .expect_err("invalid calendar date must be rejected")
    .to_string();
    assert!(
        err.contains("2026-99-99"),
        "expected invalid date error, got: {err}"
    );

    // 2. H10: Duplicate overlay keys are rejected before Lua runs.
    let dup_overlay = dir.path().join("dup.toml");
    fs::write(
        &dup_overlay,
        r#"
schema_version = 1
target_patch = "1.0"

[[entities]]
kind = "unique"
id = "Dup Unique, Kris"
name = "Dup Unique"
source_url = "https://poe2db.tw/us/Dup_Unique"
verified_on = "2026-12-12"

[entities.payload]
base_name = "Kris"

[[entities]]
kind = "unique"
id = "Dup Unique, Kris"
name = "Dup Unique Copy"
source_url = "https://poe2db.tw/us/Dup_Unique"
verified_on = "2026-12-12"

[entities.payload]
base_name = "Kris"
"#,
    )
    .expect("write dup overlay");
    let err = run_ingest(
        &paths,
        &IngestOptions {
            db_path: Some(dir.path().join("should_not_exist_2.db")),
            overlay_path: Some(dup_overlay),
        },
    )
    .expect_err("duplicate overlay key must be rejected")
    .to_string();
    assert!(
        err.contains("duplicate"),
        "expected duplicate key error, got: {err}"
    );

    // 3. H10: Full ingest with (a) scoped overlay Astramentis (upstream base MUST win,
    //    no duplicate row) and (b) documented-template unique using `raw` + `body` + `tags`
    //    (MUST synthesize `implicit_lines`, `explicit_lines`, `tags` for query & synergy).
    let overlay_path = dir.path().join("patch_1_0_test.toml");
    fs::write(
        &overlay_path,
        r#"
schema_version = 1
target_patch = "1.0"

[[entities]]
kind = "unique"
id = "Astramentis, Stellar Amulet"
name = "Astramentis Scoped Overlay Attempt"
scope = "custom"
source_url = "https://poe2db.tw/us/Astramentis"
verified_on = "2026-12-12"

[entities.payload]
base_name = "Stellar Amulet"
category = "amulet"
raw = """
Astramentis
Stellar Amulet
+999 to all Attributes
"""

[[entities]]
kind = "unique"
id = "Nightveil Dirk, Glass Shank"
name = "Nightveil Dirk"
source_url = "https://poe2db.tw/us/Nightveil_Dirk"
verified_on = "2026-12-12"
tags = ["dagger", "unique", "poison"]
body = "Adds 10 to 20 Chaos Damage"

[entities.payload]
base_name = "Glass Shank"
category = "dagger"
raw = """
Nightveil Dirk
Glass Shank
Implicits: 1
+10 to Dexterity
{tags:chaos}Adds 10 to 20 Chaos Damage
Hits with this Weapon inflict Poison
"""

[[entities.coverage]]
line = "Adds 10 to 20 Chaos Damage"
status = "full"
"#,
    )
    .expect("write test overlay");

    let db_path = dir.path().join("poe2_overlay_f3.db");
    let report = run_ingest(
        &paths,
        &IngestOptions {
            db_path: Some(db_path.clone()),
            overlay_path: Some(overlay_path),
        },
    )
    .expect("run_ingest with F3 test overlay");

    assert_eq!(report.overlay.total_entries, 2);
    assert_eq!(report.overlay.applied, 1);
    assert_eq!(report.overlay.superseded, 1);
    assert_eq!(
        report.overlay.superseded_ids,
        vec!["unique:Astramentis, Stellar Amulet".to_string()]
    );

    let db = IndexDb::open_readonly(&db_path).expect("open overlay test db");

    // Scoped Astramentis overlay must NOT duplicate upstream Astramentis.
    let astra_count: i64 = db
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM entities WHERE kind = 'unique' AND id = 'Astramentis, Stellar Amulet'",
            [],
            |r| r.get(0),
        )
        .expect("count Astramentis");
    assert_eq!(
        astra_count, 1,
        "H10: scoped overlay Astramentis must be superseded by upstream base Astramentis"
    );

    // Nightveil Dirk must have synthesized implicit_lines, explicit_lines, and tags in both
    // the stored JSON (for synergy) and `poe2lab query` results.
    let dirk_row = db
        .get_entity("unique", "Nightveil Dirk, Glass Shank", "")
        .expect("get Nightveil Dirk")
        .expect("Nightveil Dirk exists");
    assert_eq!(
        dirk_row.json["implicit_lines"],
        serde_json::json!(["+10 to Dexterity"])
    );
    assert_eq!(
        dirk_row.json["explicit_lines"],
        serde_json::json!([
            "Adds 10 to 20 Chaos Damage",
            "Hits with this Weapon inflict Poison"
        ])
    );

    let dirk_resp = db
        .query(
            "Nightveil Dirk",
            &QueryOptions {
                kind: Some("unique".to_string()),
                scope: None,
                limit: 3,
            },
        )
        .expect("query Nightveil Dirk");
    assert_eq!(dirk_resp.hits.len(), 1);
    let dirk_hit = &dirk_resp.hits[0];
    assert!(
        dirk_hit.stats.iter().any(|s| s == "+10 to Dexterity")
            && dirk_hit
                .stats
                .iter()
                .any(|s| s == "Adds 10 to 20 Chaos Damage")
            && dirk_hit
                .stats
                .iter()
                .any(|s| s == "Hits with this Weapon inflict Poison"),
        "H10: overlay unique must expose synthesized stats in query: {:?}",
        dirk_hit.stats
    );
    assert!(
        dirk_hit.tags.iter().any(|t| t == "poison")
            && dirk_hit.tags.iter().any(|t| t == "dagger")
            && dirk_hit.tags.iter().any(|t| t == "overlay"),
        "H10: overlay unique must expose tags in query: {:?}",
        dirk_hit.tags
    );

    // 4. L1: `IndexDb::open_readonly` rejects databases with unsupported `meta.schema_version`.
    drop(db);
    let rw = IndexDb::open_readwrite(&db_path).expect("open rw");
    rw.connection()
        .execute(
            "UPDATE meta SET value = '999' WHERE key = 'schema_version'",
            [],
        )
        .expect("tamper schema_version");
    drop(rw);

    let schema_err = IndexDb::open_readonly(&db_path)
        .err()
        .expect("L1: open_readonly must reject schema_version=999")
        .to_string();
    assert!(
        schema_err.contains("schema_version") && schema_err.contains("999"),
        "expected schema_version mismatch error, got: {schema_err}"
    );
}

#[test]
fn m2_fts5_fire_query_ranks_real_entities_ahead_of_mastery_placeholders() {
    let db = open_shared_db();

    let fire_resp = db
        .query(
            "fire",
            &QueryOptions {
                kind: None,
                scope: None,
                limit: 20,
            },
        )
        .expect("query fire without kind filter");
    assert_eq!(fire_resp.hits.len(), 20);

    let is_statless_mastery_passive = |h: &poe2lab::db::QueryHit| {
        h.kind == "passive" && h.tags.iter().any(|t| t == "mastery") && h.stats.is_empty()
    };

    assert!(
        !fire_resp.hits.iter().any(is_statless_mastery_passive),
        "unfiltered 'fire' query must not be flooded by stat-less Fire Mastery placeholders: {:?}",
        fire_resp
            .hits
            .iter()
            .map(|h| (&h.kind, &h.name, &h.tags, h.stats.len()))
            .collect::<Vec<_>>()
    );
    assert!(
        fire_resp.hits.iter().all(|h| !h.stats.is_empty()),
        "top 'fire' hits should be stat-bearing entities: {:?}",
        fire_resp
            .hits
            .iter()
            .map(|h| (&h.kind, &h.name, h.stats.len()))
            .collect::<Vec<_>>()
    );
    assert!(
        fire_resp.hits.iter().any(|h| h.kind == "gem"),
        "top 'fire' hits should include Fire gems: {:?}",
        fire_resp
            .hits
            .iter()
            .map(|h| (&h.kind, &h.name))
            .collect::<Vec<_>>()
    );
    assert!(
        fire_resp.hits.iter().any(|h| h.kind == "support"),
        "top 'fire' hits should include Fire supports: {:?}",
        fire_resp
            .hits
            .iter()
            .map(|h| (&h.kind, &h.name))
            .collect::<Vec<_>>()
    );
    assert!(
        fire_resp.hits.iter().any(|h| h.kind == "unique"),
        "top 'fire' hits should include Fire uniques: {:?}",
        fire_resp
            .hits
            .iter()
            .map(|h| (&h.kind, &h.name))
            .collect::<Vec<_>>()
    );
    assert!(
        fire_resp.hits.iter().any(|h| {
            h.kind == "passive"
                && !h.stats.is_empty()
                && h.tags.iter().any(|t| t == "notable" || t == "keystone")
        }),
        "top 'fire' hits should include stat-bearing Fire notables or keystones: {:?}",
        fire_resp
            .hits
            .iter()
            .map(|h| (&h.kind, &h.name, &h.tags))
            .collect::<Vec<_>>()
    );

    let mastery_resp = db
        .query(
            "fire mastery",
            &QueryOptions {
                kind: None,
                scope: None,
                limit: 20,
            },
        )
        .expect("explicit fire mastery query");
    assert!(!mastery_resp.hits.is_empty());
    assert_eq!(
        mastery_resp.hits[0].kind,
        "support",
        "real Fire Mastery support gem must rank ahead of stat-less mastery placeholders: {:?}",
        mastery_resp
            .hits
            .iter()
            .take(5)
            .map(|h| (&h.kind, &h.name))
            .collect::<Vec<_>>()
    );
    assert_eq!(mastery_resp.hits[0].name, "Fire Mastery");
    assert!(
        mastery_resp.hits.iter().any(is_statless_mastery_passive),
        "explicit 'fire mastery' query should still surface mastery passive nodes below real entities"
    );
}
