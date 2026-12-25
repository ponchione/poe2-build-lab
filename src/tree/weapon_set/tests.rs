use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::buildspec::BuildSpec;
use crate::config::WorkspacePaths;
use crate::tree::{EngineTreeGrants, PassiveGraph, PointBudgetSummary};

use super::branches::enumerate_set0_leaf_branches;
use super::budget::projected_total_points_after_plan;
use super::expansion::{enumerate_all_ws_expansion_bundles, order_expansion_bundles_for_ws};
use super::types::{CandidateMovePlan, PlannedExpansion, WeaponSetMoveKind, WsExpansionBundle};

fn enumerate_ws_expansion_bundles(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    grants: &EngineTreeGrants,
    target_ws: u8,
    excluded_set0: &BTreeSet<u32>,
    max_bundle_size: usize,
    max_candidates: usize,
) -> Vec<WsExpansionBundle> {
    if max_candidates == 0 {
        return Vec::new();
    }
    let mut bundles = enumerate_all_ws_expansion_bundles(
        graph,
        spec,
        grants,
        target_ws,
        excluded_set0,
        max_bundle_size,
    );
    bundles.truncate(max_candidates);
    bundles
}

#[test]
fn expansion_bundle_ordering_deprioritizes_rejected_targets_without_dropping_them() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let paths = WorkspacePaths::discover(Some(&root)).expect("discover workspace paths");
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let spec =
        BuildSpec::from_file(&root.join("tests/fixtures/regress/shadow_infiltrator_endgame.toml"))
            .expect("load shadow fixture");
    let grants = EngineTreeGrants::infer_from_tree(&graph, &spec);
    let empty_excl = BTreeSet::new();

    assert!(
        enumerate_ws_expansion_bundles(&graph, &spec, &grants, 1, &empty_excl, 4, 0).is_empty()
    );

    let all_bundles = enumerate_all_ws_expansion_bundles(&graph, &spec, &grants, 1, &empty_excl, 4);
    assert!(
        all_bundles.len() > 16,
        "expected >16 reachable expansion bundles for Shadow fixture, got {}",
        all_bundles.len()
    );

    let window0 = enumerate_ws_expansion_bundles(&graph, &spec, &grants, 1, &empty_excl, 4, 8);
    assert_eq!(window0.len(), 8);
    assert_eq!(window0, all_bundles[..8]);

    let deprioritized: BTreeSet<u32> = window0.iter().map(|b| b.target_node_id).collect();
    let mut reordered = all_bundles.clone();
    order_expansion_bundles_for_ws(&mut reordered, Some(&deprioritized));

    assert_eq!(reordered.len(), all_bundles.len());
    assert_eq!(reordered[..8], all_bundles[8..16]);
    let tail_start = reordered.len() - 8;
    assert_eq!(reordered[tail_start..], all_bundles[..8]);
}

#[test]
fn projected_total_points_after_plan_tracks_shedding_and_refill_exactly() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let paths = WorkspacePaths::discover(Some(&root)).expect("discover workspace paths");
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let spec =
        BuildSpec::from_file(&root.join("tests/fixtures/regress/shadow_infiltrator_endgame.toml"))
            .expect("load shadow fixture");
    let grants = EngineTreeGrants::infer_from_tree(&graph, &spec);
    let ws1_branches = enumerate_set0_leaf_branches(&graph, &spec, &grants, 1, 3, true);
    let ws2_branches = enumerate_set0_leaf_branches(&graph, &spec, &grants, 2, 3, true);
    let branch_a = ws1_branches.first().expect("ws1 branch").clone();
    let branch_b = ws2_branches
        .iter()
        .find(|b| b.node_ids.iter().all(|id| !branch_a.node_ids.contains(id)))
        .expect("disjoint ws2 branch")
        .clone();
    let bundle = enumerate_ws_expansion_bundles(&graph, &spec, &grants, 1, &BTreeSet::new(), 4, 1)
        .into_iter()
        .next()
        .expect("expansion bundle");

    let a_len = graph.paid_main_node_count(branch_a.node_ids.iter().copied());
    let b_len = graph.paid_main_node_count(branch_b.node_ids.iter().copied());
    let exp_len = graph.paid_main_node_count(bundle.node_ids.iter().copied());

    let expansion = PlannedExpansion {
        target_ws: 1,
        bundle,
        chosen_attributes: BTreeMap::new(),
    };

    let balanced_budget = PointBudgetSummary {
        main_set0_used: 112,
        weapon_set_1_used: 3,
        weapon_set_2_used: 3,
        max_weapon_set_used: 3,
        total_points_used: 115,
        total_points_cap: 115,
        ..Default::default()
    };

    let dual_proj = projected_total_points_after_plan(
        &graph,
        &balanced_budget,
        &CandidateMovePlan {
            kind: WeaponSetMoveKind::DualBranchSplit,
            moves: vec![
                (1, branch_a.node_ids.clone()),
                (2, branch_b.node_ids.clone()),
            ],
            expansion: None,
            priority_score: 0.0,
        },
    );
    assert_eq!(dual_proj, 115 - a_len.min(b_len));

    let expand_proj = projected_total_points_after_plan(
        &graph,
        &balanced_budget,
        &CandidateMovePlan {
            kind: WeaponSetMoveKind::ExpandWeaponSet,
            moves: Vec::new(),
            expansion: Some(expansion.clone()),
            priority_score: 1.0,
        },
    );
    assert_eq!(expand_proj, 115 + exp_len);

    let asymmetric_budget = PointBudgetSummary {
        main_set0_used: 112,
        weapon_set_1_used: 3,
        weapon_set_2_used: 0,
        max_weapon_set_used: 3,
        total_points_used: 115,
        total_points_cap: 115,
        ..Default::default()
    };
    let pure_move_proj = projected_total_points_after_plan(
        &graph,
        &asymmetric_budget,
        &CandidateMovePlan {
            kind: WeaponSetMoveKind::MoveBranchToWeaponSet,
            moves: vec![(2, branch_b.node_ids.clone())],
            expansion: None,
            priority_score: 1.0,
        },
    );
    assert_eq!(pure_move_proj, (112 - b_len) + 3u32.max(b_len));

    let paired_proj = projected_total_points_after_plan(
        &graph,
        &balanced_budget,
        &CandidateMovePlan {
            kind: WeaponSetMoveKind::SplitAndExpand,
            moves: vec![(2, branch_b.node_ids)],
            expansion: Some(expansion),
            priority_score: 1.0,
        },
    );
    assert_eq!(paired_proj, (112 - b_len) + (3 + exp_len).max(3 + b_len));
}
