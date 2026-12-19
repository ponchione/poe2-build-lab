use std::collections::BTreeSet;

use anyhow::{Context, Result};

use crate::buildspec::BuildSpec;
use crate::guardrails::{BenchmarkJewelTemplate, primary_skill_group_for_ws};
use crate::pob::{DeltaNodeAdd, DeltaOverride, PobSupervisor};
use crate::tree::{EngineTreeGrants, PassiveGraph, validate_tree_inferred};

use super::greedy::{
    CandidateTargetKind, GreedyFillConfig, GreedyFillEnv, GreedyLoopState, PathBundle,
    compute_set0_budget_cap, finite_delta, load_and_eval_boss_view, run_greedy_fill_loop,
};
use super::greedy_branches::apply_branch_removal;
use super::greedy_fast::InertTargetTracker;
use super::greedy_frontier::{FrontierBfs, build_frontier_context, collect_bundles_from_bfs};
use super::greedy_search::{cmp_f64_desc_safe, is_better_objective};
use super::greedy_support::{
    assign_deficit_attributes, default_attribute_for_class, normalize_generic_attributes,
    set_generic_attribute_choice,
};
use super::objective::{ObjectiveFlags, ObjectiveOutputs, evaluate_outputs_objective_fast};
use super::output_proj::objective_delta_opts;

const ANCHOR_TOKENS: &[&str] = &[
    "mana",
    "energy shield",
    "life",
    "armour",
    "evasion",
    "critical",
    "chaos",
    "fire",
    "cold",
    "lightning",
    "minion",
    "block",
];

fn keystone_tokens(graph: &PassiveGraph, nid: u32) -> BTreeSet<&'static str> {
    let mut out = BTreeSet::new();
    let Some(node) = graph.node(nid) else {
        return out;
    };
    for line in &node.clean_stats {
        let lower = line.to_ascii_lowercase();
        for &tok in ANCHOR_TOKENS {
            if lower.contains(tok) {
                out.insert(tok);
            }
        }
    }
    out
}

fn build_keystone_anchor_bundles(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    grants: &EngineTreeGrants,
    blocked: &BTreeSet<u32>,
    remaining: u32,
) -> Vec<PathBundle> {
    if remaining < 4 {
        return Vec::new();
    }
    let Some(ctx) = build_frontier_context(graph, spec, grants, blocked) else {
        return Vec::new();
    };
    let horizon = remaining.min(14);
    let mut bfs = FrontierBfs::new(&ctx);
    bfs.expand_to(graph, &ctx, horizon, true);
    let mut keystones: Vec<PathBundle> =
        collect_bundles_from_bfs(graph, spec, &ctx, &bfs, remaining, true, 0)
            .into_iter()
            .filter(|b| b.target_kind == CandidateTargetKind::Keystone && b.point_cost <= 12)
            .collect();
    if keystones.is_empty() {
        return Vec::new();
    }
    keystones.sort_by(|a, b| {
        a.point_cost
            .cmp(&b.point_cost)
            .then_with(|| a.target_node_id.cmp(&b.target_node_id))
    });

    let mut singles: Vec<PathBundle> = Vec::new();
    let mut seen: BTreeSet<Vec<u32>> = BTreeSet::new();
    for ks in &keystones {
        if ks.point_cost + 2 <= remaining && seen.insert(ks.nodes.clone()) {
            singles.push(ks.clone());
        }
    }
    singles.truncate(20);

    let tok_sets: Vec<BTreeSet<&'static str>> = keystones
        .iter()
        .map(|k| keystone_tokens(graph, k.target_node_id))
        .collect();
    let mut pairs: Vec<PathBundle> = Vec::new();
    for i in 0..keystones.len() {
        for j in (i + 1)..keystones.len() {
            if tok_sets[i].is_disjoint(&tok_sets[j]) {
                continue;
            }
            let mut merged: BTreeSet<u32> = keystones[i].nodes.iter().copied().collect();
            merged.extend(keystones[j].nodes.iter().copied());
            let nodes: Vec<u32> = merged.into_iter().collect();
            let point_cost = nodes
                .iter()
                .filter(|&&id| {
                    graph
                        .node(id)
                        .is_some_and(|n| !n.is_free && !n.is_start_node())
                })
                .count() as u32;
            if point_cost == 0 || point_cost + 4 > remaining || point_cost > 18 {
                continue;
            }
            let sockets: BTreeSet<u32> = keystones[i]
                .benchmark_socket_id
                .into_iter()
                .chain(keystones[j].benchmark_socket_id)
                .collect();
            if sockets.len() > 1 {
                continue;
            }
            if seen.insert(nodes.clone()) {
                let generic_attribute_nodes = nodes
                    .iter()
                    .copied()
                    .filter(|&id| graph.node(id).is_some_and(|n| n.is_generic_attribute))
                    .collect();
                pairs.push(PathBundle {
                    target_node_id: keystones[i].target_node_id,
                    target_name: format!(
                        "{}+{}",
                        keystones[i].target_name, keystones[j].target_name
                    ),
                    target_kind: CandidateTargetKind::Keystone,
                    nodes,
                    generic_attribute_nodes,
                    point_cost,
                    benchmark_socket_id: sockets.into_iter().next(),
                });
            }
        }
    }
    pairs.sort_by(|a, b| {
        a.point_cost
            .cmp(&b.point_cost)
            .then_with(|| a.target_node_id.cmp(&b.target_node_id))
            .then_with(|| a.nodes.cmp(&b.nodes))
    });
    pairs.truncate(24);
    singles.extend(pairs);
    singles
}

pub(crate) fn try_keystone_anchor_escape(
    env: &GreedyFillEnv<'_>,
    sup: &mut PobSupervisor,
    bench_jewel: &BenchmarkJewelTemplate,
    state: &mut GreedyLoopState,
    destroy_ids: &[u32],
) -> Result<bool> {
    if !env.config.allow_keystones || env.config.max_candidates_per_step.is_some() {
        return Ok(false);
    }
    let mut base_spec = state.spec.clone();
    let mut base_sockets = state.benchmark_jewel_sockets.clone();
    apply_branch_removal(
        env.graph,
        &mut base_spec,
        destroy_ids,
        env.initial_user_jewels,
        &mut base_sockets,
    );
    let (base_grants, base_val) = validate_tree_inferred(
        env.graph,
        &base_spec,
        env.boss_ctx.milestone_ctx,
        env.config.strict_ws_pool,
    );
    if !base_val.legal {
        return Ok(false);
    }
    let cap = compute_set0_budget_cap(&base_val, env.config.max_main_points);
    let remaining = cap.saturating_sub(base_val.budget.main_set0_used);
    let anchors = build_keystone_anchor_bundles(
        env.graph,
        &base_spec,
        &base_grants,
        &env.config.blocked_nodes,
        remaining,
    );
    if anchors.is_empty() {
        return Ok(false);
    }

    let (pm, _, pmin) = load_and_eval_boss_view(
        sup,
        &base_spec,
        env.boss_ctx,
        &mut state.tier_c_verifications,
    )?;
    let fallback_attr = default_attribute_for_class(env.graph, &base_spec.character.class);
    let primary_ws = base_spec.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(&base_spec, primary_ws);

    let mut overrides = Vec::with_capacity(anchors.len());
    let mut attr_maps = Vec::with_capacity(anchors.len());
    for a in &anchors {
        let chosen = assign_deficit_attributes(
            &a.generic_attribute_nodes,
            pm.str_deficit,
            pm.dex_deficit,
            pm.int_deficit,
            fallback_attr,
        );
        let add_nodes: Vec<DeltaNodeAdd> = a
            .nodes
            .iter()
            .copied()
            .map(|nid| match chosen.get(&nid) {
                Some(&c) => DeltaNodeAdd::with_attribute(nid, 0, c.as_str()),
                None => DeltaNodeAdd::global(nid),
            })
            .collect();
        attr_maps.push(chosen);
        overrides.push(DeltaOverride {
            add_nodes: Some(add_nodes),
            weapon_set: Some(primary_ws),
            main_socket_group: Some(primary_group),
            use_full_dps: Some(true),
            ..Default::default()
        });
    }

    state.tier_a_evaluations += overrides.len();
    let results = sup
        .delta_with_options(&overrides, &objective_delta_opts(pmin, false))
        .context("Tier A delta batch failed during keystone anchor probe")?;

    let mut ranked: Vec<(usize, bool, f64)> = Vec::new();
    for (idx, res) in results.iter().enumerate() {
        let m = evaluate_outputs_objective_fast(
            &base_spec,
            env.boss_ctx.profile,
            env.boss_ctx.floors,
            env.boss_ctx.keys,
            ObjectiveOutputs {
                outputs: &res.outputs,
                non_finite: &res.non_finite_outputs,
                minion_outputs: res.minion_outputs.as_ref(),
            },
            ObjectiveFlags {
                clear_primary_dps_none: (base_spec.objective.clear_dps_floor > 0.0)
                    .then_some(pm.clear_primary_dps),
                has_claimed_mana_sustain: env.boss_ctx.has_claimed_mana,
                has_claimed_life_sustain: env.boss_ctx.has_claimed_life,
                keys_validated: true,
            },
        )?;
        if state.base_metrics.feasible && m.barrier_violation > 0.50 {
            continue;
        }
        let dps_ratio = finite_delta(m.boss_full_dps, pm.boss_full_dps) / pm.boss_full_dps.max(1.0);
        let mana_ratio = (m.mana_unreserved - pm.mana_unreserved) / pm.mana_unreserved.max(100.0);
        let es_ratio = (m.energy_shield - pm.energy_shield) / pm.energy_shield.max(100.0);
        let ehp_ratio = finite_delta(m.total_ehp, pm.total_ehp) / pm.total_ehp.max(100.0);
        let score = dps_ratio * 4.0
            + (if mana_ratio > 0.35 { mana_ratio } else { 0.0 })
            + (if es_ratio > 0.25 { es_ratio } else { 0.0 })
            + (if ehp_ratio > 0.15 {
                ehp_ratio * 0.5
            } else {
                0.0
            })
            - m.barrier_violation * 2.0;
        if score > 0.05 {
            ranked.push((idx, m.feasible, score));
        }
    }
    ranked.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| cmp_f64_desc_safe(b.2, a.2))
            .then_with(|| anchors[a.0].nodes.cmp(&anchors[b.0].nodes))
    });
    ranked.truncate(2);

    let refill_cfg = GreedyFillConfig {
        exploration_noise: 0.0,
        max_bundle_cost: env.config.max_bundle_cost,
        ..env.config.clone()
    };
    let refill_env = GreedyFillEnv {
        config: &refill_cfg,
        ..*env
    };
    let rem_set: BTreeSet<u32> = destroy_ids.iter().copied().collect();
    let base_order: Vec<u32> = state
        .allocation_order
        .iter()
        .copied()
        .filter(|id| !rem_set.contains(id))
        .collect();

    for (idx, _, _) in ranked {
        let anchor = &anchors[idx];
        let mut trial_spec = base_spec.clone();
        let mut trial_sockets = base_sockets.clone();
        let mut node_set: BTreeSet<u32> = trial_spec.tree.nodes.iter().copied().collect();
        let mut trial_order = base_order.clone();
        for &nid in &anchor.nodes {
            if node_set.insert(nid) {
                trial_order.push(nid);
            }
        }
        trial_spec.tree.nodes = node_set.into_iter().collect();
        for (&nid, &choice) in &attr_maps[idx] {
            set_generic_attribute_choice(&mut trial_spec.tree.attributes, nid, choice);
        }
        if let Some(sid) = anchor.benchmark_socket_id
            && !trial_spec.tree.jewels.contains_key(&sid)
        {
            trial_spec.tree.jewels.insert(sid, bench_jewel.raw.clone());
            trial_sockets.push(sid);
        }
        normalize_generic_attributes(env.graph, &mut trial_spec);
        let (trial_grants, trial_val) = validate_tree_inferred(
            env.graph,
            &trial_spec,
            env.boss_ctx.milestone_ctx,
            env.config.strict_ws_pool,
        );
        if !trial_val.legal {
            continue;
        }
        let (tm, traw, tmin) = load_and_eval_boss_view(
            sup,
            &trial_spec,
            env.boss_ctx,
            &mut state.tier_c_verifications,
        )?;
        let mut trial_state = GreedyLoopState {
            spec: trial_spec,
            engine_grants: trial_grants,
            validation: trial_val,
            base_metrics: tm,
            base_raw: traw,
            include_minion: tmin,
            benchmark_jewel_sockets: trial_sockets,
            steps: state.steps.clone(),
            allocation_order: trial_order,
            tier_a_evaluations: state.tier_a_evaluations,
            tier_c_verifications: state.tier_c_verifications,
            zero_score_targets: BTreeSet::new(),
            inert_tracker: InertTargetTracker::new(),
            pending_adds: Vec::new(),
        };

        run_greedy_fill_loop(&refill_env, sup, bench_jewel, &mut trial_state, None, false)?;
        if !trial_state.pending_adds.is_empty() {
            trial_state.pending_adds.clear();
            let (fm, fraw, fmin) = load_and_eval_boss_view(
                sup,
                &trial_state.spec,
                env.boss_ctx,
                &mut trial_state.tier_c_verifications,
            )?;
            trial_state.base_metrics = fm;
            trial_state.base_raw = fraw;
            trial_state.include_minion = fmin;
        }
        state.tier_a_evaluations = trial_state.tier_a_evaluations;
        state.tier_c_verifications = trial_state.tier_c_verifications;

        if is_better_objective(&trial_state.base_metrics, &state.base_metrics) {
            *state = trial_state;
            return Ok(true);
        }
    }
    Ok(false)
}
