use std::collections::BTreeSet;

use anyhow::Result;

use crate::buildspec::BuildSpec;
use crate::guardrails::BenchmarkJewelTemplate;
use crate::pob::PobSupervisor;
use crate::tree::validate_tree_inferred;

use super::greedy::{
    GreedyFillConfig, GreedyFillEnv, GreedyLoopState, compute_set0_budget_cap, finite_delta,
    load_and_eval_boss_view, run_greedy_fill_loop,
};
use super::greedy_anchors::try_keystone_anchor_escape;
use super::greedy_fast::InertTargetTracker;
use super::greedy_search::{cmp_f64_desc_safe, is_better_objective};
use super::greedy_support::{
    RemovableBranch, apply_branch_removal, enumerate_removable_set0_branches, eval_branch_removals,
};
use super::objective::{ObjectiveMetrics, PRUNE_DPS_LOSS_TOL};

fn sync_boss_view(
    env: &GreedyFillEnv<'_>,
    sup: &mut PobSupervisor,
    state: &mut GreedyLoopState,
) -> Result<()> {
    state.pending_adds.clear();
    let (m, raw, min) = load_and_eval_boss_view(
        sup,
        &state.spec,
        env.boss_ctx,
        &mut state.tier_c_verifications,
    )?;
    state.base_metrics = m;
    state.base_raw = raw;
    state.include_minion = min;
    Ok(())
}

pub(crate) fn prune_barrier_deadweight(
    env: &GreedyFillEnv<'_>,
    sup: &mut PobSupervisor,
    state: &mut GreedyLoopState,
) -> Result<()> {
    if !state.base_metrics.feasible {
        return Ok(());
    }
    sync_boss_view(env, sup, state)?;
    if !state.base_metrics.feasible {
        return Ok(());
    }
    let mut protected: BTreeSet<u32> = state.spec.tree.required.iter().copied().collect();
    protected.extend(env.initial_user_jewels.iter().copied());

    for _ in 0..8 {
        let branches = enumerate_removable_set0_branches(
            env.graph,
            &state.spec,
            &state.engine_grants,
            &protected,
            14,
        );
        if branches.is_empty() {
            break;
        }
        let (metrics_list, evals) = eval_branch_removals(
            sup,
            &state.spec,
            env.boss_ctx,
            state.include_minion,
            &state.base_metrics,
            &branches,
        )?;
        state.tier_a_evaluations += evals;

        let dps_tol = state.base_metrics.boss_full_dps * PRUNE_DPS_LOSS_TOL + 1e-6;
        let best_idx = branches
            .iter()
            .zip(metrics_list.iter())
            .enumerate()
            .filter_map(|(i, (b, m))| {
                if !m.feasible {
                    return None;
                }
                let loss = finite_delta(state.base_metrics.boss_full_dps, m.boss_full_dps);
                (loss <= dps_tol).then_some((i, loss / (b.point_cost.max(1) as f64), b.point_cost))
            })
            .min_by(|a, b| {
                cmp_f64_desc_safe(a.1, b.1)
                    .then_with(|| b.2.cmp(&a.2))
                    .then_with(|| branches[a.0].node_ids.cmp(&branches[b.0].node_ids))
            })
            .map(|(i, _, _)| i);

        let Some(idx) = best_idx else {
            break;
        };
        let mut cand_spec = state.spec.clone();
        let mut cand_sockets = state.benchmark_jewel_sockets.clone();
        apply_branch_removal(
            env.graph,
            &mut cand_spec,
            &branches[idx].node_ids,
            env.initial_user_jewels,
            &mut cand_sockets,
        );
        let (cand_grants, cand_val) = validate_tree_inferred(
            env.graph,
            &cand_spec,
            env.boss_ctx.milestone_ctx,
            env.config.strict_ws_pool,
        );
        if !cand_val.legal {
            break;
        }
        let (cand_m, cand_raw, cand_min) = load_and_eval_boss_view(
            sup,
            &cand_spec,
            env.boss_ctx,
            &mut state.tier_c_verifications,
        )?;
        if !cand_m.feasible {
            sync_boss_view(env, sup, state)?;
            break;
        }
        let rem_set: BTreeSet<u32> = branches[idx].node_ids.iter().copied().collect();
        state.spec = cand_spec;
        state.engine_grants = cand_grants;
        state.validation = cand_val;
        state.base_metrics = cand_m;
        state.base_raw = cand_raw;
        state.include_minion = cand_min;
        state.benchmark_jewel_sockets = cand_sockets;
        state.allocation_order.retain(|id| !rem_set.contains(id));
        state.inert_tracker.clear();
        state.zero_score_targets.clear();
    }
    Ok(())
}

pub(crate) fn refine_tree_lns(
    env: &GreedyFillEnv<'_>,
    sup: &mut PobSupervisor,
    bench_jewel: &BenchmarkJewelTemplate,
    state: &mut GreedyLoopState,
) -> Result<()> {
    let max_rounds = if env.config.max_candidates_per_step.is_some() {
        1
    } else {
        5
    };
    let mut protected: BTreeSet<u32> = state.spec.tree.required.iter().copied().collect();
    protected.extend(env.initial_user_jewels.iter().copied());
    let mut tried_plans: BTreeSet<(Vec<u32>, Option<u32>)> = BTreeSet::new();
    let mut tried_keystone_escape = false;
    let mut round = 0usize;
    let mut round_limit = max_rounds;

    while round < round_limit {
        if !state.pending_adds.is_empty() {
            sync_boss_view(env, sup, state)?;
        }

        let branches = enumerate_removable_set0_branches(
            env.graph,
            &state.spec,
            &state.engine_grants,
            &protected,
            24,
        );
        if branches.is_empty() {
            break;
        }
        let (metrics_list, evals) = eval_branch_removals(
            sup,
            &state.spec,
            env.boss_ctx,
            state.include_minion,
            &state.base_metrics,
            &branches,
        )?;
        state.tier_a_evaluations += evals;

        let plans = build_lns_destroy_plans(
            env,
            &state.spec,
            &state.base_metrics,
            &branches,
            &metrics_list,
            &tried_plans,
        );
        let escape_destroy = plans
            .iter()
            .max_by_key(|(ids, _)| ids.len())
            .map(|(ids, _)| ids.clone());

        let mut improved = false;
        let refill_cfg = GreedyFillConfig {
            exploration_noise: 0.0,
            max_bundle_cost: env.config.max_bundle_cost,
            ..env.config.clone()
        };
        let refill_env = GreedyFillEnv {
            config: &refill_cfg,
            ..*env
        };

        for (destroy_ids, first_block) in plans {
            let sig = (destroy_ids.clone(), first_block);
            if !tried_plans.insert(sig) {
                continue;
            }
            let mut trial_spec = state.spec.clone();
            let mut trial_sockets = state.benchmark_jewel_sockets.clone();
            apply_branch_removal(
                env.graph,
                &mut trial_spec,
                &destroy_ids,
                env.initial_user_jewels,
                &mut trial_sockets,
            );
            let (trial_grants, trial_val) = validate_tree_inferred(
                env.graph,
                &trial_spec,
                env.boss_ctx.milestone_ctx,
                env.config.strict_ws_pool,
            );
            if !trial_val.legal {
                continue;
            }
            let cap = compute_set0_budget_cap(&trial_val, env.config.max_main_points);
            if trial_val.budget.main_set0_used >= cap {
                continue;
            }
            let (tm, traw, tmin) = load_and_eval_boss_view(
                sup,
                &trial_spec,
                env.boss_ctx,
                &mut state.tier_c_verifications,
            )?;
            if state.base_metrics.feasible && tm.barrier_violation > 0.65 {
                continue;
            }

            let rem_set: BTreeSet<u32> = destroy_ids.iter().copied().collect();
            let trial_order: Vec<u32> = state
                .allocation_order
                .iter()
                .copied()
                .filter(|id| !rem_set.contains(id))
                .collect();
            let keep_inert = !destroy_ids.iter().any(|&nid| {
                env.graph
                    .node(nid)
                    .is_some_and(super::greedy_fast::node_requires_tier_c_flush)
            });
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
                inert_tracker: if keep_inert {
                    state.inert_tracker.clone()
                } else {
                    InertTargetTracker::new()
                },
                pending_adds: Vec::new(),
            };

            run_greedy_fill_loop(
                &refill_env,
                sup,
                bench_jewel,
                &mut trial_state,
                first_block,
                false,
            )?;

            if !trial_state.pending_adds.is_empty() {
                sync_boss_view(env, sup, &mut trial_state)?;
            }
            state.tier_a_evaluations = trial_state.tier_a_evaluations;
            state.tier_c_verifications = trial_state.tier_c_verifications;

            if is_better_objective(&trial_state.base_metrics, &state.base_metrics) {
                *state = trial_state;
                improved = true;
                break;
            }
        }

        if !improved
            && !tried_keystone_escape
            && let Some(ref esc_ids) = escape_destroy
        {
            tried_keystone_escape = true;
            if try_keystone_anchor_escape(env, sup, bench_jewel, state, esc_ids)? {
                improved = true;
                round_limit = round_limit.max(round + 3).min(max_rounds + 2);
            }
        }

        if !improved {
            sync_boss_view(env, sup, state)?;
            break;
        }
        round += 1;
    }
    Ok(())
}

fn build_lns_destroy_plans(
    env: &GreedyFillEnv<'_>,
    spec: &BuildSpec,
    base_metrics: &ObjectiveMetrics,
    branches: &[RemovableBranch],
    metrics_list: &[ObjectiveMetrics],
    tried_plans: &BTreeSet<(Vec<u32>, Option<u32>)>,
) -> Vec<(Vec<u32>, Option<u32>)> {
    let mut ranked_feas: Vec<(usize, f64, u32)> = branches
        .iter()
        .zip(metrics_list.iter())
        .enumerate()
        .filter_map(|(i, (b, m))| {
            let ok = if base_metrics.feasible {
                m.feasible
            } else {
                m.barrier_violation <= base_metrics.barrier_violation + 0.05
            };
            if !ok {
                return None;
            }
            let loss_pp = finite_delta(base_metrics.boss_full_dps, m.boss_full_dps)
                / (b.point_cost.max(1) as f64);
            Some((i, loss_pp, b.point_cost))
        })
        .collect();
    ranked_feas.sort_by(|a, b| {
        cmp_f64_desc_safe(a.1, b.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| branches[a.0].node_ids.cmp(&branches[b.0].node_ids))
    });

    let mut plans: Vec<(Vec<u32>, Option<u32>)> = Vec::new();
    let accum_disjoint = |target_pts: u32| -> Option<Vec<u32>> {
        let mut chosen_ids: BTreeSet<u32> = BTreeSet::new();
        let mut freed = 0u32;
        for &(idx, _, cost) in &ranked_feas {
            let b = &branches[idx];
            if b.node_ids.iter().any(|id| chosen_ids.contains(id)) {
                continue;
            }
            if freed > 0 && freed + cost > target_pts + 6 {
                continue;
            }
            let mut test_ids: Vec<u32> = chosen_ids.iter().copied().collect();
            test_ids.extend(b.node_ids.iter().copied());
            let mut probe = spec.clone();
            let mut dummy_sock = Vec::new();
            apply_branch_removal(
                env.graph,
                &mut probe,
                &test_ids,
                env.initial_user_jewels,
                &mut dummy_sock,
            );
            if !validate_tree_inferred(
                env.graph,
                &probe,
                env.boss_ctx.milestone_ctx,
                env.config.strict_ws_pool,
            )
            .1
            .legal
            {
                continue;
            }
            chosen_ids.extend(b.node_ids.iter().copied());
            freed += cost;
            if freed >= target_pts {
                break;
            }
        }
        (!chosen_ids.is_empty()).then(|| chosen_ids.into_iter().collect())
    };

    if let Some(p1) = accum_disjoint(10) {
        plans.push((p1, None));
    }
    if let Some(p2) = accum_disjoint(22)
        && plans.first().is_none_or(|(prev, _)| *prev != p2)
    {
        plans.push((p2, None));
    }
    let push_untried = |plans: &mut Vec<(Vec<u32>, Option<u32>)>, idx: usize| {
        let sig = (
            branches[idx].node_ids.clone(),
            Some(branches[idx].root_node_id),
        );
        if !tried_plans.contains(&sig) {
            plans.push(sig);
        }
    };
    if let Some(&(wing_idx, _, _)) = ranked_feas.iter().find(|&&(i, _, c)| {
        c >= 8
            && !tried_plans
                .contains(&(branches[i].node_ids.clone(), Some(branches[i].root_node_id)))
    }) {
        push_untried(&mut plans, wing_idx);
    }

    if base_metrics.feasible {
        let mut low_dps_barrier: Vec<(usize, f64, u32)> = branches
            .iter()
            .zip(metrics_list.iter())
            .enumerate()
            .filter_map(|(i, (b, m))| {
                if m.feasible || b.point_cost < 5 || m.barrier_violation > 0.60 {
                    return None;
                }
                let loss = finite_delta(base_metrics.boss_full_dps, m.boss_full_dps);
                (loss <= base_metrics.boss_full_dps * 0.05).then_some((
                    i,
                    loss / (b.point_cost.max(1) as f64),
                    b.point_cost,
                ))
            })
            .collect();
        low_dps_barrier.sort_by(|a, b| {
            cmp_f64_desc_safe(a.1, b.1)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| branches[a.0].node_ids.cmp(&branches[b.0].node_ids))
        });
        if let Some(&(b_idx, _, _)) = low_dps_barrier.iter().find(|&&(i, _, _)| {
            !tried_plans.contains(&(branches[i].node_ids.clone(), Some(branches[i].root_node_id)))
        }) {
            push_untried(&mut plans, b_idx);
        }
    }
    plans
}
