use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;

use crate::buildspec::{AttributeOverrides, BuildSpec, MilestoneContext};
use crate::guardrails::{StarterGearProfileFile, SurvivabilityFloors};
use crate::pob::PobSupervisor;
use crate::tree::{PassiveGraph, validate_tree_inferred};

use super::attr_prune_types::{
    AttrPruneCandidate, AttrPruneConfig, AttrPruneOutcome, AttrPruneReport, AttrPruneScreen,
    AttrPruneScreened, AttrPruneTrial, AttrPruneVerdict, MAX_ATTR_PRUNE_TRIALS, TrialOutcome,
    pct_delta,
};
use super::attrs::{AttributeSolverResult, solve_attributes};
use super::greedy::{
    BossViewContext, CandidateTargetKind, boss_scoring_spec, finite_delta, greedy_fill,
    load_and_eval_boss_view, spec_has_claimed_life_sustain, spec_has_claimed_mana_sustain,
};
use super::greedy_report::GreedyStepRecord;
use super::greedy_search::{cmp_f64_desc_safe, is_better_objective};
use super::greedy_support::{
    RemovableBranch, apply_branch_removal, enumerate_removable_set0_branches, eval_branch_removals,
};
use super::objective::{ObjectiveMetrics, PRUNE_DPS_LOSS_TOL, SCORE_EPS};
use super::output_proj::validate_objective_keys;
use super::types::StageEvalEnv;

const ATTR_PRUNE_MAX_BRANCH: usize = 14;

/// Collects allocated non-required notable and keystone greedy targets whose last pick step closed an attribute shortfall.
pub fn attribute_pick_candidates(
    graph: &PassiveGraph,
    steps: &[GreedyStepRecord],
    spec: &BuildSpec,
) -> Vec<AttrPruneCandidate> {
    let allocated: BTreeSet<u32> = spec.tree.nodes.iter().copied().collect();
    let required: BTreeSet<u32> = spec.tree.required.iter().copied().collect();
    let mut last_step: BTreeMap<u32, &GreedyStepRecord> = BTreeMap::new();
    for step in steps {
        for &nid in &step.added_nodes {
            if last_step
                .get(&nid)
                .is_none_or(|prev| step.step >= prev.step)
            {
                last_step.insert(nid, step);
            }
        }
    }
    let mut out = Vec::new();
    for (&nid, &step) in &last_step {
        if step.target_node_id != nid
            || !matches!(
                step.target_kind,
                CandidateTargetKind::Notable | CandidateTargetKind::Keystone
            )
            || !allocated.contains(&nid)
            || required.contains(&nid)
        {
            continue;
        }
        let closed_attr = ["str", "dex", "int"]
            .iter()
            .any(|k| step.terms.get(*k).is_some_and(|&v| v < 0.0));
        if !closed_attr {
            continue;
        }
        let name = graph
            .node(nid)
            .map(|n| n.name.clone())
            .unwrap_or_else(|| step.target_name.clone());
        out.push(AttrPruneCandidate {
            node_id: nid,
            name,
            step: step.step,
            dps_gain_per_point: step.dps_gain_per_point,
            terms: step.terms.clone(),
        });
    }
    out.sort_by(|a, b| {
        cmp_f64_desc_safe(a.dps_gain_per_point, b.dps_gain_per_point)
            .then_with(|| a.step.cmp(&b.step))
            .then_with(|| a.node_id.cmp(&b.node_id))
    });
    out
}

fn screen_removal(base: &ObjectiveMetrics, m: &ObjectiveMetrics) -> AttrPruneScreen {
    let loss = finite_delta(base.boss_full_dps, m.boss_full_dps);
    if loss > base.boss_full_dps * PRUNE_DPS_LOSS_TOL + 1e-6 {
        return AttrPruneScreen::DpsLoss {
            pct: pct_delta(m.boss_full_dps, base.boss_full_dps),
        };
    }
    if m.resist_deficit > SCORE_EPS || m.clear_dps_deficit > SCORE_EPS {
        return AttrPruneScreen::Guardrail {
            terms: base.barrier_term_changes(m),
        };
    }
    AttrPruneScreen::Passed
}

fn is_clean_candidate_branch(
    graph: &PassiveGraph,
    branch: &RemovableBranch,
    cand_id: u32,
    protected: &BTreeSet<u32>,
) -> bool {
    branch.node_ids.contains(&cand_id)
        && branch.node_ids.iter().all(|&id| {
            id == cand_id
                || (!protected.contains(&id)
                    && graph
                        .node(id)
                        .is_none_or(|n| !n.is_notable && !n.is_keystone && !n.is_jewel_socket))
        })
}

fn extract_refill_attributes(
    graph: &PassiveGraph,
    refill_spec: &BuildSpec,
    refill_steps: &[GreedyStepRecord],
) -> AttributeOverrides {
    let added: BTreeSet<u32> = refill_steps
        .iter()
        .flat_map(|s| s.added_nodes.iter().copied())
        .filter(|&id| graph.node(id).is_some_and(|n| n.is_generic_attribute))
        .collect();
    let keep = |ids: &[u32]| -> Vec<u32> {
        ids.iter()
            .copied()
            .filter(|id| added.contains(id))
            .collect()
    };
    AttributeOverrides {
        str: keep(&refill_spec.tree.attributes.str),
        dex: keep(&refill_spec.tree.attributes.dex),
        int: keep(&refill_spec.tree.attributes.int),
        other: BTreeMap::new(),
    }
}

struct TrialCtx<'a> {
    stage: &'a StageEvalEnv<'a>,
    milestone_ctx: &'a MilestoneContext,
    starter_profiles: &'a StarterGearProfileFile,
    config: &'a AttrPruneConfig,
}

fn run_trial(
    ctx: &TrialCtx<'_>,
    best: &AttributeSolverResult,
    cand_id: u32,
    opt: &RemovableBranch,
    removed_metrics: &ObjectiveMetrics,
    sup: &mut PobSupervisor,
    report: &mut AttrPruneReport,
) -> Result<(AttrPruneTrial, Option<AttributeSolverResult>)> {
    let mut spec = best.spec.clone();
    apply_branch_removal(
        ctx.stage.graph,
        &mut spec,
        &opt.node_ids,
        &ctx.config.user_jewel_sockets,
        &mut Vec::new(),
    );
    let (_, val) = validate_tree_inferred(
        ctx.stage.graph,
        &spec,
        ctx.milestone_ctx,
        ctx.config.greedy.strict_ws_pool,
    );
    let freed_points = best
        .tree_validation
        .budget
        .main_set0_used
        .saturating_sub(val.budget.main_set0_used);
    let inc = &best.final_metrics;
    let make_trial = |resolved_before, refill_steps, refill_attributes, metrics, verdict| {
        AttrPruneTrial::build(
            cand_id,
            &opt.node_ids,
            freed_points,
            inc,
            TrialOutcome {
                resolved_before,
                refill_steps,
                refill_attributes,
                metrics,
                verdict,
            },
        )
    };

    if !val.legal {
        return Ok((
            make_trial(
                false,
                Vec::new(),
                AttributeOverrides::default(),
                removed_metrics,
                AttrPruneVerdict::Illegal,
            ),
            None,
        ));
    }

    let mut resolved_before = false;
    if !removed_metrics.feasible {
        let pre = solve_attributes(
            ctx.stage.graph,
            &spec,
            ctx.stage.milestone,
            ctx.stage.profile,
            ctx.stage.keys,
            sup,
            &ctx.config.attributes,
        )?;
        spec = pre.spec;
        resolved_before = true;
    }

    let mut refill_cfg = ctx.config.greedy.clone();
    refill_cfg.blocked_nodes.insert(cand_id);
    let fill = greedy_fill(ctx.stage, &spec, ctx.starter_profiles, sup, &refill_cfg)?;
    report.tier_a_evaluations += fill.tier_a_evaluations;
    report.tier_c_verifications += fill.tier_c_verifications;
    let refill_attrs = extract_refill_attributes(ctx.stage.graph, &fill.spec, &fill.steps);

    if fill.final_points_used < best.tree_validation.budget.main_set0_used {
        return Ok((
            make_trial(
                resolved_before,
                fill.steps,
                refill_attrs,
                &fill.final_metrics,
                AttrPruneVerdict::PointsLeft,
            ),
            None,
        ));
    }

    let post = solve_attributes(
        ctx.stage.graph,
        &fill.spec,
        ctx.stage.milestone,
        ctx.stage.profile,
        ctx.stage.keys,
        sup,
        &ctx.config.attributes,
    )?;
    if !post.final_metrics.feasible {
        return Ok((
            make_trial(
                resolved_before,
                fill.steps,
                refill_attrs,
                &post.final_metrics,
                AttrPruneVerdict::Infeasible,
            ),
            None,
        ));
    }

    let trial = make_trial(
        resolved_before,
        fill.steps,
        refill_attrs,
        &post.final_metrics,
        AttrPruneVerdict::NotBetter,
    );
    Ok((trial, Some(post)))
}

fn boss_ctx_for_spec<'a>(
    stage: &'a StageEvalEnv<'a>,
    milestone_ctx: &'a MilestoneContext,
    floors: &'a SurvivabilityFloors,
    boss_spec: &BuildSpec,
) -> BossViewContext<'a> {
    BossViewContext {
        milestone_ctx,
        profile: stage.profile,
        floors,
        keys: stage.keys,
        has_claimed_mana: spec_has_claimed_mana_sustain(boss_spec, stage.profile),
        has_claimed_life: spec_has_claimed_life_sustain(boss_spec, stage.profile),
    }
}

/// Drops attribute-only notables whose removal, attribute repair, and refill strictly improve the objective while staying feasible.
pub fn prune_attribute_only_picks(
    stage: &StageEvalEnv<'_>,
    incumbent: &AttributeSolverResult,
    candidates: &[AttrPruneCandidate],
    starter_profiles: &StarterGearProfileFile,
    sup: &mut PobSupervisor,
    config: &AttrPruneConfig,
) -> Result<AttrPruneOutcome> {
    let mut report = AttrPruneReport::new(candidates, &incumbent.final_metrics);
    if candidates.is_empty() {
        return Ok(AttrPruneOutcome {
            report,
            attributes: None,
        });
    }
    if !incumbent.final_metrics.feasible {
        report.skipped = Some("not feasible after the attribute stage".to_string());
        return Ok(AttrPruneOutcome {
            report,
            attributes: None,
        });
    }

    validate_objective_keys(stage.keys)?;
    let milestone_ctx = stage.milestone.to_milestone_context();
    let floors = stage
        .profile
        .survivability_for_milestone(&stage.milestone.name)?;
    let tctx = TrialCtx {
        stage,
        milestone_ctx: &milestone_ctx,
        starter_profiles,
        config,
    };

    let mut best = incumbent.clone();
    let mut trials = 0usize;
    for (idx, cand) in candidates.iter().enumerate() {
        if trials == MAX_ATTR_PRUNE_TRIALS {
            report
                .skipped_candidates
                .extend(candidates[idx..].iter().map(|c| c.node_id));
            break;
        }
        if !best.spec.tree.nodes.contains(&cand.node_id) {
            continue;
        }
        let (grants, _) = validate_tree_inferred(
            stage.graph,
            &best.spec,
            &milestone_ctx,
            config.greedy.strict_ws_pool,
        );
        let protected: BTreeSet<u32> = best
            .spec
            .tree
            .required
            .iter()
            .copied()
            .chain(config.user_jewel_sockets.iter().copied())
            .collect();
        let options: Vec<RemovableBranch> = enumerate_removable_set0_branches(
            stage.graph,
            &best.spec,
            &grants,
            &protected,
            ATTR_PRUNE_MAX_BRANCH,
        )
        .into_iter()
        .filter(|b| is_clean_candidate_branch(stage.graph, b, cand.node_id, &protected))
        .collect();
        if options.is_empty() {
            report.screened.push(AttrPruneScreened {
                node_id: cand.node_id,
                options: 0,
                screen: AttrPruneScreen::NoBranch,
            });
            continue;
        }

        let boss_spec = boss_scoring_spec(&best.spec);
        let boss_ctx = boss_ctx_for_spec(stage, &milestone_ctx, floors, &boss_spec);
        let (base, _, include_minion) =
            load_and_eval_boss_view(sup, &best.spec, &boss_ctx, &mut report.tier_c_verifications)?;
        let (removed_metrics, evals) =
            eval_branch_removals(sup, &best.spec, &boss_ctx, include_minion, &base, &options)?;
        report.tier_a_evaluations += evals;

        let mut passing: Vec<(usize, &RemovableBranch, &ObjectiveMetrics)> = Vec::new();
        let mut first_fail: Option<AttrPruneScreen> = None;
        for (i, (b, m)) in options.iter().zip(removed_metrics.iter()).enumerate() {
            let scr = screen_removal(&base, m);
            if scr == AttrPruneScreen::Passed {
                passing.push((i, b, m));
            } else if first_fail.is_none() {
                first_fail = Some(scr);
            }
        }
        if passing.is_empty() {
            report.screened.push(AttrPruneScreened {
                node_id: cand.node_id,
                options: options.len(),
                screen: first_fail.unwrap_or(AttrPruneScreen::NoBranch),
            });
            continue;
        }
        report.screened.push(AttrPruneScreened {
            node_id: cand.node_id,
            options: options.len(),
            screen: AttrPruneScreen::Passed,
        });

        let mut tries = vec![passing[0]];
        if let Some(&last) = passing.last()
            && last.0 != passing[0].0
        {
            tries.push(last);
        }

        let mut cand_best: Option<(usize, AttributeSolverResult)> = None;
        for &(_, opt, rem_m) in &tries {
            if trials >= MAX_ATTR_PRUNE_TRIALS {
                break;
            }
            trials += 1;
            let (trial, maybe_post) =
                run_trial(&tctx, &best, cand.node_id, opt, rem_m, sup, &mut report)?;
            let trial_idx = report.trials.len();
            report.trials.push(trial);
            let bar = cand_best
                .as_ref()
                .map(|(_, res)| &res.final_metrics)
                .unwrap_or(&best.final_metrics);
            if let Some(post) = maybe_post
                && is_better_objective(&post.final_metrics, bar)
            {
                cand_best = Some((trial_idx, post));
            }
        }
        if let Some((win_idx, win_res)) = cand_best {
            report.trials[win_idx].verdict = AttrPruneVerdict::Accepted;
            best = win_res;
            report.dropped.push(cand.node_id);
        }
    }

    report.final_metrics = best.final_metrics.clone();
    let attributes = (!report.dropped.is_empty()).then_some(best);
    Ok(AttrPruneOutcome { report, attributes })
}
