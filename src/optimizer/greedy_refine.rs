use std::collections::BTreeSet;

use anyhow::Result;

use crate::buildspec::BuildSpec;
use crate::guardrails::BenchmarkJewelTemplate;
use crate::pob::PobSupervisor;
use crate::tree::validate_tree_inferred;

use super::greedy::{
    GreedyFillConfig, GreedyFillEnv, GreedyLoopState, finite_delta, run_greedy_fill_loop,
};
use super::greedy_anchors::try_keystone_anchor_escape;
use super::greedy_fast::node_requires_tier_c_flush;
use super::greedy_search::{cmp_f64_desc_safe, is_better_objective};
use super::greedy_support::{
    RemovableBranch, apply_branch_removal, enumerate_removable_set0_branches, eval_branch_removals,
};
use super::objective::{ObjectiveMetrics, PRUNE_DPS_LOSS_TOL};

/// Refills `trial` without exploration noise and moves it into `state` when it scores better.
pub(super) fn refill_trial(
    env: &GreedyFillEnv<'_>,
    sup: &mut PobSupervisor,
    bench_jewel: &BenchmarkJewelTemplate,
    state: &mut GreedyLoopState,
    mut trial: GreedyLoopState,
    first_step_block: Option<u32>,
) -> Result<bool> {
    let config = GreedyFillConfig {
        exploration_noise: 0.0,
        ..env.config.clone()
    };
    let refill_env = GreedyFillEnv {
        config: &config,
        ..*env
    };
    run_greedy_fill_loop(
        &refill_env,
        sup,
        bench_jewel,
        &mut trial,
        first_step_block,
        false,
    )?;
    if !trial.pending_adds.is_empty() {
        trial.sync_boss_view(env, sup)?;
    }
    state.tier_a_evaluations = trial.tier_a_evaluations;
    state.tier_c_verifications = trial.tier_c_verifications;
    let better = is_better_objective(&trial.base_metrics, &state.base_metrics);
    if better {
        *state = trial;
    }
    Ok(better)
}

/// Branches that pass `keep(branch, metrics, dps_loss)` as (index, DPS loss per point, point cost),
/// cheapest loss first, then larger branches, then lower node IDs.
fn rank_removals(
    base: &ObjectiveMetrics,
    branches: &[RemovableBranch],
    metrics_list: &[ObjectiveMetrics],
    keep: impl Fn(&RemovableBranch, &ObjectiveMetrics, f64) -> bool,
) -> Vec<(usize, f64, u32)> {
    let mut ranked: Vec<(usize, f64, u32)> = branches
        .iter()
        .zip(metrics_list)
        .enumerate()
        .filter_map(|(i, (b, m))| {
            let loss = finite_delta(base.boss_full_dps, m.boss_full_dps);
            keep(b, m, loss).then_some((i, loss / (b.point_cost.max(1) as f64), b.point_cost))
        })
        .collect();
    ranked.sort_by(|a, b| {
        cmp_f64_desc_safe(a.1, b.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| branches[a.0].node_ids.cmp(&branches[b.0].node_ids))
    });
    ranked
}

pub(crate) fn prune_barrier_deadweight(
    env: &GreedyFillEnv<'_>,
    sup: &mut PobSupervisor,
    state: &mut GreedyLoopState,
) -> Result<()> {
    if !state.base_metrics.feasible {
        return Ok(());
    }
    state.sync_boss_view(env, sup)?;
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
        let ranked = rank_removals(
            &state.base_metrics,
            &branches,
            &metrics_list,
            |_, m, loss| m.feasible && loss <= dps_tol,
        );
        let Some(&(idx, _, _)) = ranked.first() else {
            break;
        };
        let Some(mut trial) = state.without_nodes(env, &branches[idx].node_ids) else {
            break;
        };
        trial.sync_boss_view(env, sup)?;
        state.tier_c_verifications = trial.tier_c_verifications;
        if !trial.base_metrics.feasible {
            state.sync_boss_view(env, sup)?;
            break;
        }
        trial.inert_tracker.clear();
        *state = trial;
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
            state.sync_boss_view(env, sup)?;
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
        for (destroy_ids, first_block) in plans {
            let sig = (destroy_ids.clone(), first_block);
            if !tried_plans.insert(sig) {
                continue;
            }
            let Some(mut trial) = state.without_nodes(env, &destroy_ids) else {
                continue;
            };
            if trial.remaining_points(env.config) == 0 {
                continue;
            }
            trial.sync_boss_view(env, sup)?;
            state.tier_c_verifications = trial.tier_c_verifications;
            if state.base_metrics.feasible && trial.base_metrics.barrier_violation > 0.65 {
                continue;
            }
            if destroy_ids
                .iter()
                .any(|&nid| env.graph.node(nid).is_some_and(node_requires_tier_c_flush))
            {
                trial.inert_tracker.clear();
            }

            improved = refill_trial(env, sup, bench_jewel, state, trial, first_block)?;
            if improved {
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
            state.sync_boss_view(env, sup)?;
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
    let ranked_feas = rank_removals(base_metrics, branches, metrics_list, |_, m, _| {
        if base_metrics.feasible {
            m.feasible
        } else {
            m.barrier_violation <= base_metrics.barrier_violation + 0.05
        }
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
    let first_untried = |ranked: &[(usize, f64, u32)], min_cost: u32| {
        ranked
            .iter()
            .filter(|&&(_, _, cost)| cost >= min_cost)
            .map(|&(i, _, _)| (branches[i].node_ids.clone(), Some(branches[i].root_node_id)))
            .find(|plan| !tried_plans.contains(plan))
    };
    plans.extend(first_untried(&ranked_feas, 8));

    if base_metrics.feasible {
        let low_dps_barrier = rank_removals(base_metrics, branches, metrics_list, |b, m, loss| {
            !(m.feasible || b.point_cost < 5 || m.barrier_violation > 0.60)
                && loss <= base_metrics.boss_full_dps * 0.05
        });
        plans.extend(first_untried(&low_dps_barrier, 0));
    }
    plans
}
