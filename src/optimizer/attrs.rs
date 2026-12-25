use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};

use crate::buildspec::{AttributeOverrides, BuildSpec, MilestoneContext, buildspec_to_xml};
use crate::guardrails::{
    GuardrailProfile, MilestoneProfile, OutputKeyRegistry, active_weapon_sets_for_spec,
    primary_skill_group_for_ws,
};
use crate::pob::{AttributeChoice, EvalOutput, PobSupervisor};
use crate::tree::{PassiveGraph, validate_tree_inferred};

use super::attrs_delta::{
    AttrDeltaContext, eval_attr_trials_batched, fast_forward_phase1_symmetric,
    fast_forward_phase2_symmetric,
};
use super::attrs_types::{
    ALL_ATTRS, ATTR_EPS, EvalSnapshot, GenericAttrNode, SymmetricSolveState, SymmetricStepMove,
    attr_rank, build_assignment_map, collect_allocated_generic_nodes, compare_deficits,
    compare_objective_metrics, movable_generic_nodes,
};
pub use super::attrs_types::{
    AttributeDeficitSnapshot, AttributeSolverConfig, AttributeSolverResult,
    JointAttributeSolveResult, WeaponSetAttrState, kept_required_attribute_nodes,
};
use super::greedy::{
    ObjectiveOutputs, boss_scoring_spec, evaluate_outputs_objective_fast, find_clear_primary_group,
    measure_clear_primary_none_dps, normalize_generic_attributes,
};
use super::greedy_fast::spec_has_potential_radius_jewel;
use super::objective::ObjectiveScoring;
use super::output_proj::{objective_eval_opts, validate_objective_keys};
use super::types::StageEvalEnv;

/// Assigns Strength / Dexterity / Intelligence on every allocated `isGenericAttribute` passive
/// node using the PoB2 engine (`MutateOp::SetAttributeChoice`) to:
/// 1. Eliminate attribute deficits (and PoB2 requirement warnings) across all active weapon sets.
/// 2. Maximize remaining objective gain (guardrail barrier first, then Boss `FullDPS`, then
///    `TotalEHP` / Life+ES pool) without re-introducing any attribute deficit.
///
/// Re-verifies the final spec via Tier C `load_xml` and §6.4 `validate_tree`.
pub fn solve_attributes(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    milestone: &MilestoneProfile,
    guardrail_profile: &GuardrailProfile,
    keys: &OutputKeyRegistry,
    sup: &mut PobSupervisor,
    config: &AttributeSolverConfig,
) -> Result<AttributeSolverResult> {
    validate_objective_keys(keys)?;
    let milestone_ctx = milestone.to_milestone_context();
    let floors = guardrail_profile.survivability_for_milestone(&milestone.name)?;

    let mut current_spec = spec.clone();
    normalize_generic_attributes(graph, &mut current_spec);
    let preserved_other = current_spec.tree.attributes.other.clone();

    let (_, initial_validation) =
        validate_tree_inferred(graph, &current_spec, &milestone_ctx, config.strict_ws_pool);
    if !initial_validation.legal {
        bail!(
            "solve_attributes precondition failed: starting tree is illegal: {}",
            initial_validation.format_violations(false)
        );
    }

    let generic_nodes = collect_allocated_generic_nodes(graph, &current_spec);
    let movable = movable_generic_nodes(&generic_nodes, &config.kept_attribute_nodes);
    let mut assignments = build_assignment_map(&current_spec, &generic_nodes);
    let loaded_base = assignments.clone();
    let used_ws = active_weapon_sets_for_spec(&current_spec);
    let has_radius_jewels = spec_has_potential_radius_jewel(&current_spec);

    let boss_spec = boss_scoring_spec(&current_spec);
    let boss_xml = buildspec_to_xml(&boss_spec, &milestone_ctx)
        .context("failed to render BuildSpec XML for attribute solver")?;
    sup.ensure_loaded_xml(&boss_xml)
        .context("failed to load BuildSpec XML for attribute solver")?;

    let scoring = ObjectiveScoring::for_spec(&current_spec, guardrail_profile, floors, keys);
    let eval_ctx = AttrEvalCtx {
        boss_spec: &boss_spec,
        used_ws: &used_ws,
        scoring,
    };
    let (mut state, clear_ratio, include_minion) =
        evaluate_initial_attr_state(sup, &eval_ctx, &milestone_ctx)?;
    let initial_deficits = state.deficits.clone();
    let initial_metrics = state.metrics.clone();

    let mut changes_made = 0usize;

    if !movable.is_empty() {
        let delta_ctx = AttrDeltaContext::new(eval_ctx, clear_ratio, include_minion);

        let mut solve = SymmetricSolveState {
            generic_nodes: &movable,
            loaded_base: &loaded_base,
            assignments: &mut assignments,
            state: &mut state,
            changes_made: &mut changes_made,
        };
        run_deficit_reduction_loop(
            sup,
            &delta_ctx,
            &mut solve,
            has_radius_jewels,
            config.max_rounds,
            None,
        )?;

        let locked_deficit = solve.state.deficits.total_deficit;
        let locked_warnings = solve.state.deficits.req_warning_count;

        let improves = |snap: &EvalSnapshot, prev: &EvalSnapshot| {
            snap.deficits.total_deficit <= locked_deficit + ATTR_EPS
                && snap.deficits.req_warning_count <= locked_warnings
                && compare_objective_metrics(&snap.metrics, &prev.metrics) == Ordering::Greater
        };
        for _ in 0..config.max_rounds {
            let mut probes = Vec::new();
            for (node, from_attr) in
                representative_nodes(&movable, solve.assignments, has_radius_jewels)
            {
                let deficits = &solve.state.deficits;
                if deficits.min_affected_surplus(node.weapon_set, from_attr) >= 0.5 {
                    probes.extend(attribute_swaps(node, from_attr));
                }
            }
            let Some(mv) =
                commit_best_probe(sup, &delta_ctx, &mut solve, &probes, improves, |a, b| {
                    compare_objective_metrics(&a.metrics, &b.metrics)
                })?
            else {
                break;
            };
            if !has_radius_jewels {
                fast_forward_phase2_symmetric(sup, &delta_ctx, &mut solve, mv, improves)?;
            }
        }
    }

    let (overrides, final_counts) = assignments_to_overrides(&assignments, &preserved_other);
    current_spec.tree.attributes = overrides;

    let (_, tree_validation) =
        validate_tree_inferred(graph, &current_spec, &milestone_ctx, config.strict_ws_pool);
    if !tree_validation.legal {
        bail!(
            "solve_attributes invariant violated: final tree failed legality: {}",
            tree_validation.format_violations(false)
        );
    }

    let final_xml = buildspec_to_xml(&current_spec, &milestone_ctx)
        .context("failed to render final attribute-solved BuildSpec XML")?;
    sup.ensure_loaded_xml(&final_xml)
        .context("final Tier C verification load failed after attribute solving")?;

    let final_state = if changes_made == 0 && final_xml == boss_xml {
        state
    } else {
        let final_boss_spec = boss_scoring_spec(&current_spec);
        let final_boss_xml = buildspec_to_xml(&final_boss_spec, &milestone_ctx)
            .context("failed to render final boss-scoring BuildSpec XML")?;
        sup.ensure_loaded_xml(&final_boss_xml)
            .context("failed to reload final boss-scoring view for attribute verification")?;

        let final_clear_none = if current_spec.objective.clear_dps_floor > 0.0 {
            measure_clear_primary_none_dps(
                sup,
                &final_boss_spec,
                &milestone_ctx,
                keys,
                false,
                None,
            )?
            .map(|(none_dps, _)| none_dps)
        } else {
            None
        };

        let final_eval_ctx = AttrEvalCtx {
            boss_spec: &final_boss_spec,
            ..eval_ctx
        };
        evaluate_current_state_with_exact_clear(sup, &final_eval_ctx, final_clear_none)?
    };

    Ok(AttributeSolverResult {
        spec: current_spec,
        generic_nodes_count: generic_nodes.len(),
        initial_deficits,
        final_deficits: final_state.deficits,
        initial_metrics,
        final_metrics: final_state.metrics,
        changes_made,
        tier_b_mutations: 0,
        final_counts,
        tree_validation,
    })
}

/// Reconciles generic attribute travel nodes to eliminate starter-gear deficits while ensuring
/// `target_spec` never loses attribute requirements or gains requirement warnings (M14).
pub fn solve_attributes_joint(
    stage: &StageEvalEnv<'_>,
    target_spec: &BuildSpec,
    starter_spec: &BuildSpec,
    sup: &mut PobSupervisor,
    config: &AttributeSolverConfig,
) -> Result<JointAttributeSolveResult> {
    let (graph, milestone, guardrail_profile, keys) =
        (stage.graph, stage.milestone, stage.profile, stage.keys);
    validate_objective_keys(keys)?;
    let milestone_ctx = milestone.to_milestone_context();
    let floors = guardrail_profile.survivability_for_milestone(&milestone.name)?;

    let mut working_target = target_spec.clone();
    normalize_generic_attributes(graph, &mut working_target);
    let preserved_other = working_target.tree.attributes.other.clone();
    let mut working_starter = starter_spec.clone();
    working_starter.tree.attributes = working_target.tree.attributes.clone();
    normalize_generic_attributes(graph, &mut working_starter);

    let used_ws_target = active_weapon_sets_for_spec(&working_target);
    let target_scoring =
        ObjectiveScoring::for_spec(&working_target, guardrail_profile, floors, keys);
    let eval_target_deficits =
        |sup: &mut PobSupervisor, spec: &BuildSpec| -> Result<AttributeDeficitSnapshot> {
            let boss = boss_scoring_spec(spec);
            let xml = buildspec_to_xml(&boss, &milestone_ctx)
                .context("failed to render target XML for joint attribute check")?;
            sup.ensure_loaded_xml(&xml)
                .context("failed to load target XML for joint attribute check")?;
            let ctx = AttrEvalCtx {
                boss_spec: &boss,
                used_ws: &used_ws_target,
                scoring: target_scoring,
            };
            Ok(evaluate_current_state_with_exact_clear(sup, &ctx, None)?.deficits)
        };
    let target_before = eval_target_deficits(sup, &working_target)?;

    let used_ws_starter = active_weapon_sets_for_spec(&working_starter);
    let starter_boss = boss_scoring_spec(&working_starter);
    let starter_xml = buildspec_to_xml(&starter_boss, &milestone_ctx)
        .context("failed to render starter XML for joint attribute check")?;
    sup.ensure_loaded_xml(&starter_xml)
        .context("failed to load starter XML for joint attribute check")?;
    let starter_eval_ctx = AttrEvalCtx {
        boss_spec: &starter_boss,
        used_ws: &used_ws_starter,
        scoring: ObjectiveScoring::for_spec(&working_starter, guardrail_profile, floors, keys),
    };
    let mut starter_state = evaluate_current_state_with_exact_clear(sup, &starter_eval_ctx, None)?;
    let mut result = JointAttributeSolveResult {
        accepted: false,
        spec: working_target,
        changes_made: 0,
        starter_before: starter_state.deficits.clone(),
        starter_after: starter_state.deficits.clone(),
        target_after: target_before.clone(),
        target_before,
    };

    let generic_nodes = collect_allocated_generic_nodes(graph, &working_starter);
    let movable = movable_generic_nodes(&generic_nodes, &config.kept_attribute_nodes);
    if result.starter_before.all_requirements_met || movable.is_empty() {
        return Ok(result);
    }

    let has_radius_jewels = spec_has_potential_radius_jewel(&working_starter)
        || spec_has_potential_radius_jewel(&result.spec);
    let mut assignments = build_assignment_map(&working_starter, &generic_nodes);
    let loaded_base = assignments.clone();
    let mut target_surplus_budget = result.target_before.clone();
    let mut changes_made = 0usize;
    let starter_delta_ctx = AttrDeltaContext::new(starter_eval_ctx, None, true);

    let mut solve = SymmetricSolveState {
        generic_nodes: &movable,
        loaded_base: &loaded_base,
        assignments: &mut assignments,
        state: &mut starter_state,
        changes_made: &mut changes_made,
    };
    run_deficit_reduction_loop(
        sup,
        &starter_delta_ctx,
        &mut solve,
        has_radius_jewels,
        config.max_rounds,
        Some(&mut target_surplus_budget),
    )?;

    result.starter_after = starter_state.deficits;
    if changes_made == 0 {
        return Ok(result);
    }

    let mut candidate_target = result.spec.clone();
    candidate_target.tree.attributes = assignments_to_overrides(&assignments, &preserved_other).0;
    let (_, candidate_validation) = validate_tree_inferred(
        graph,
        &candidate_target,
        &milestone_ctx,
        config.strict_ws_pool,
    );
    if !candidate_validation.legal {
        return Ok(result);
    }

    let target_after = eval_target_deficits(sup, &candidate_target)?;
    let (starter_before, starter_after) = (&result.starter_before, &result.starter_after);
    let starter_improved = starter_after.total_deficit + ATTR_EPS < starter_before.total_deficit
        || starter_after.req_warning_count < starter_before.req_warning_count;
    let target_preserved = target_after.total_deficit
        <= result.target_before.total_deficit + ATTR_EPS
        && target_after.req_warning_count <= result.target_before.req_warning_count;
    if starter_improved && target_preserved {
        result.accepted = true;
        result.spec = candidate_target;
        result.changes_made = changes_made;
        result.target_after = target_after;
    }
    Ok(result)
}

fn assignments_to_overrides(
    assignments: &BTreeMap<u32, AttributeChoice>,
    preserved_other: &BTreeMap<u32, String>,
) -> (AttributeOverrides, (usize, usize, usize)) {
    let mut str_nodes = Vec::new();
    let mut dex_nodes = Vec::new();
    let mut int_nodes = Vec::new();
    for (&nid, &attr) in assignments {
        match attr {
            AttributeChoice::Strength => str_nodes.push(nid),
            AttributeChoice::Dexterity => dex_nodes.push(nid),
            AttributeChoice::Intelligence => int_nodes.push(nid),
        }
    }
    let counts = (str_nodes.len(), dex_nodes.len(), int_nodes.len());
    (
        AttributeOverrides {
            str: str_nodes,
            dex: dex_nodes,
            int: int_nodes,
            other: preserved_other.clone(),
        },
        counts,
    )
}

fn run_deficit_reduction_loop(
    sup: &mut PobSupervisor,
    delta_ctx: &AttrDeltaContext<'_>,
    solve: &mut SymmetricSolveState<'_>,
    has_radius_jewels: bool,
    max_rounds: usize,
    mut target_surplus_budget: Option<&mut AttributeDeficitSnapshot>,
) -> Result<()> {
    for _ in 0..max_rounds {
        if solve.state.deficits.all_requirements_met {
            break;
        }
        let mut probes = Vec::new();
        for (node, from_attr) in
            representative_nodes(solve.generic_nodes, solve.assignments, has_radius_jewels)
        {
            if let Some(budget) = target_surplus_budget.as_deref()
                && !has_radius_jewels
                && budget.min_affected_surplus(node.weapon_set, from_attr) < 5.0 - ATTR_EPS
            {
                continue;
            }
            let deficits = &solve.state.deficits;
            probes.extend(attribute_swaps(node, from_attr).filter(|&(_, _, to_attr)| {
                deficits.req_warning_count != 0
                    || deficits.affected_deficit(node.weapon_set, to_attr) > ATTR_EPS
            }));
        }
        let reduces_shortfall = |cand: &EvalSnapshot, cur: &EvalSnapshot| {
            let (cand, cur) = (&cand.deficits, &cur.deficits);
            cand.total_deficit + ATTR_EPS < cur.total_deficit
                || (cand.total_deficit <= cur.total_deficit + ATTR_EPS
                    && cand.req_warning_count < cur.req_warning_count)
        };
        let Some(mv) = commit_best_probe(
            sup,
            delta_ctx,
            solve,
            &probes,
            reduces_shortfall,
            compare_deficits,
        )?
        else {
            break;
        };

        if let Some(budget) = target_surplus_budget.as_deref_mut() {
            for (&ws, st) in &mut budget.per_weapon_set {
                if mv.weapon_set == 0 || mv.weapon_set == ws {
                    *st.value_mut(mv.from_attr) -= mv.step_from_loss;
                    *st.value_mut(mv.to_attr) += mv.step_to_gain;
                }
            }
        } else if !has_radius_jewels && !solve.state.deficits.all_requirements_met {
            fast_forward_phase1_symmetric(sup, delta_ctx, solve, mv)?;
        }
    }
    Ok(())
}

/// One trial reassignment of a generic node: `(node, from, to)`.
type AttrProbe = (GenericAttrNode, AttributeChoice, AttributeChoice);

fn attribute_swaps(
    node: GenericAttrNode,
    from_attr: AttributeChoice,
) -> impl Iterator<Item = AttrProbe> {
    ALL_ATTRS
        .into_iter()
        .filter(move |&to_attr| to_attr != from_attr)
        .map(move |to_attr| (node, from_attr, to_attr))
}

/// Evaluates every probe in one batch and commits the best one that `accept(probe, current)`
/// allows. `compare` ranks two probes; ties go to the lower attribute rank, then the lower node id.
/// Returns `None`, with nothing committed, when no probe is accepted.
fn commit_best_probe(
    sup: &mut PobSupervisor,
    delta_ctx: &AttrDeltaContext<'_>,
    solve: &mut SymmetricSolveState<'_>,
    probes: &[AttrProbe],
    accept: impl Fn(&EvalSnapshot, &EvalSnapshot) -> bool,
    compare: impl Fn(&EvalSnapshot, &EvalSnapshot) -> Ordering,
) -> Result<Option<SymmetricStepMove>> {
    let trials: Vec<Vec<(GenericAttrNode, AttributeChoice)>> = probes
        .iter()
        .map(|&(node, _, to_attr)| vec![(node, to_attr)])
        .collect();
    let snaps = eval_attr_trials_batched(
        sup,
        delta_ctx,
        solve.generic_nodes,
        solve.loaded_base,
        solve.assignments,
        &trials,
    )?;
    let best = probes
        .iter()
        .zip(snaps)
        .filter(|(_, cand)| accept(cand, solve.state))
        .reduce(|best, cand| {
            let (&(best_node, _, best_to), &(node, _, to_attr)) = (best.0, cand.0);
            let order = compare(&cand.1, &best.1)
                .then_with(|| attr_rank(best_to).cmp(&attr_rank(to_attr)))
                .then_with(|| best_node.node_id.cmp(&node.node_id));
            if order == Ordering::Greater {
                cand
            } else {
                best
            }
        });
    let Some((&(node, from_attr, to_attr), snap)) = best else {
        return Ok(None);
    };

    let weapon_set = node.weapon_set;
    let (before, after) = (&solve.state.deficits, &snap.deficits);
    let step_from_loss = before.min_affected_surplus(weapon_set, from_attr)
        - after.min_affected_surplus(weapon_set, from_attr);
    let step_to_gain =
        before.affected_deficit(weapon_set, to_attr) - after.affected_deficit(weapon_set, to_attr);
    solve.assignments.insert(node.node_id, to_attr);
    *solve.changes_made += 1;
    *solve.state = snap;
    Ok(Some(SymmetricStepMove {
        weapon_set,
        from_attr,
        to_attr,
        step_from_loss: step_from_loss.max(1.0),
        step_to_gain: step_to_gain.max(1.0),
    }))
}

fn representative_nodes(
    generic_nodes: &[GenericAttrNode],
    assignments: &BTreeMap<u32, AttributeChoice>,
    has_radius_jewels: bool,
) -> Vec<(GenericAttrNode, AttributeChoice)> {
    if has_radius_jewels {
        return generic_nodes
            .iter()
            .filter_map(|&n| assignments.get(&n.node_id).copied().map(|a| (n, a)))
            .collect();
    }

    let mut seen_buckets: BTreeSet<(u8, usize)> = BTreeSet::new();
    let mut reps = Vec::new();
    for &n in generic_nodes {
        if let Some(&attr) = assignments.get(&n.node_id)
            && seen_buckets.insert((n.weapon_set, attr_rank(attr)))
        {
            reps.push((n, attr));
        }
    }
    reps
}

fn eval_weapon_sets(
    sup: &mut PobSupervisor,
    boss_spec: &BuildSpec,
    used_ws: &[u8],
) -> Result<BTreeMap<u8, EvalOutput>> {
    let eval_opts = objective_eval_opts(true, true);
    let mut ws_evals: BTreeMap<u8, EvalOutput> = BTreeMap::new();
    for &ws in used_ws {
        let group_idx = primary_skill_group_for_ws(boss_spec, ws);
        let eval_out = sup
            .eval_with_options(Some(ws), Some(group_idx), &eval_opts)
            .with_context(|| {
                format!("PoB2 eval failed on weapon set {ws} during attribute solve")
            })?;
        ws_evals.insert(ws, eval_out);
    }
    Ok(ws_evals)
}

#[derive(Clone, Copy)]
pub(super) struct AttrEvalCtx<'a> {
    pub(super) boss_spec: &'a BuildSpec,
    pub(super) used_ws: &'a [u8],
    pub(super) scoring: ObjectiveScoring<'a>,
}

impl AttrEvalCtx<'_> {
    /// The build's own weapon set when it is evaluated, otherwise the first evaluated set.
    pub(super) fn primary_ws(&self) -> u8 {
        let own = self.boss_spec.character.weapon_set;
        if self.used_ws.contains(&own) {
            own
        } else {
            self.used_ws[0]
        }
    }
}

pub(super) fn evaluate_initial_attr_state(
    sup: &mut PobSupervisor,
    ctx: &AttrEvalCtx<'_>,
    milestone_ctx: &MilestoneContext,
) -> Result<(EvalSnapshot, Option<f64>, bool)> {
    let ws_evals = eval_weapon_sets(sup, ctx.boss_spec, ctx.used_ws)?;
    let include_minion = ws_evals
        .get(&ctx.primary_ws())
        .expect("primary weapon set evaluated")
        .minion_outputs
        .is_some();

    let clear = if ctx.boss_spec.objective.clear_dps_floor > 0.0
        && let Some((clear_group, clear_ws)) = find_clear_primary_group(ctx.boss_spec)
    {
        let hint = ws_evals
            .get(&clear_ws)
            .filter(|ev| ev.main_socket_group == clear_group);
        measure_clear_primary_none_dps(
            sup,
            ctx.boss_spec,
            milestone_ctx,
            ctx.scoring.keys,
            true,
            hint,
        )?
    } else {
        None
    };
    let clear_ratio = clear.map(|(none_dps, boss_dps)| {
        if boss_dps > 1e-9 {
            none_dps / boss_dps
        } else {
            1.0
        }
    });

    let snap = build_eval_snapshot(ctx, &ws_evals, clear.map(|(none_dps, _)| none_dps))?;
    Ok((snap, clear_ratio, include_minion))
}

fn evaluate_current_state_with_exact_clear(
    sup: &mut PobSupervisor,
    ctx: &AttrEvalCtx<'_>,
    clear_none_dps: Option<f64>,
) -> Result<EvalSnapshot> {
    let ws_evals = eval_weapon_sets(sup, ctx.boss_spec, ctx.used_ws)?;
    build_eval_snapshot(ctx, &ws_evals, clear_none_dps)
}

pub(crate) fn build_ws_attr_state(
    weapon_set: u8,
    req: impl Fn(&str) -> Result<f64>,
    req_fb: impl Fn(&str, &str) -> Result<f64>,
    warnings: &[String],
) -> Result<WeaponSetAttrState> {
    let str_val = req("Str")?;
    let dex_val = req("Dex")?;
    let int_val = req("Int")?;
    let req_str = req_fb("ReqStr", "ReqStrString")?;
    let req_dex = req_fb("ReqDex", "ReqDexString")?;
    let req_int = req_fb("ReqInt", "ReqIntString")?;
    let requirement_warnings = warnings
        .iter()
        .filter(|w| is_attr_requirement_warning(w))
        .cloned()
        .collect();
    Ok(WeaponSetAttrState {
        weapon_set,
        str_val,
        dex_val,
        int_val,
        req_str,
        req_dex,
        req_int,
        str_deficit: (req_str - str_val).max(0.0),
        dex_deficit: (req_dex - dex_val).max(0.0),
        int_deficit: (req_int - int_val).max(0.0),
        requirement_warnings,
    })
}

pub(crate) fn assemble_deficit_snapshot(
    per_weapon_set: BTreeMap<u8, WeaponSetAttrState>,
) -> AttributeDeficitSnapshot {
    let total_deficit: f64 = per_weapon_set
        .values()
        .map(|st| st.str_deficit + st.dex_deficit + st.int_deficit)
        .sum();
    let req_warning_count: usize = per_weapon_set
        .values()
        .map(|st| st.requirement_warnings.len())
        .sum();
    AttributeDeficitSnapshot {
        per_weapon_set,
        total_deficit,
        req_warning_count,
        all_requirements_met: total_deficit <= ATTR_EPS && req_warning_count == 0,
    }
}

fn build_eval_snapshot(
    ctx: &AttrEvalCtx<'_>,
    ws_evals: &BTreeMap<u8, EvalOutput>,
    clear_none_dps: Option<f64>,
) -> Result<EvalSnapshot> {
    let mut per_weapon_set = BTreeMap::new();
    for (&ws, eval) in ws_evals {
        per_weapon_set.insert(
            ws,
            build_ws_attr_state(
                ws,
                |k| Ok(ctx.scoring.keys.require_f64(eval, k)?),
                |p, fb| Ok(ctx.scoring.keys.require_f64_with_fallback(eval, p, fb)?),
                &eval.warnings,
            )?,
        );
    }
    let deficits = assemble_deficit_snapshot(per_weapon_set);

    let primary_eval = ws_evals
        .get(&ctx.primary_ws())
        .expect("primary weapon set evaluated");

    let metrics = evaluate_outputs_objective_fast(
        &ctx.scoring,
        ctx.boss_spec,
        ObjectiveOutputs::from_eval(primary_eval),
        clear_none_dps,
    )?;

    Ok(EvalSnapshot { deficits, metrics })
}

fn is_attr_requirement_warning(w: &str) -> bool {
    let l = w.to_ascii_lowercase();
    l.contains("do not meet")
        || l.contains("strength requirement")
        || l.contains("dexterity requirement")
        || l.contains("intelligence requirement")
        || l.contains("attribute requirement")
}
