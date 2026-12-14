use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};

use crate::buildspec::{AttributeOverrides, BuildSpec, buildspec_to_xml};
use crate::guardrails::{
    GuardrailProfile, MilestoneProfile, OutputKeyRegistry, SurvivabilityFloors,
    active_weapon_sets_for_spec, primary_skill_group_for_ws,
};
use crate::pob::{AttributeChoice, EvalOutput, PobSupervisor};
use crate::tree::{PassiveGraph, TreeValidationReport, validate_tree_inferred};

use super::attrs_delta::{
    AttrDeltaContext, AttrDeltaParams, eval_attr_trials_batched, fast_forward_phase1_symmetric,
    fast_forward_phase2_symmetric,
};
use super::attrs_types::{
    ATTR_EPS, EvalSnapshot, GenericAttrNode, SymmetricSolveState, SymmetricStepMove, attr_rank,
    compare_deficit_phase_candidates, compare_objective_metrics, compare_surplus_phase_candidates,
};
pub use super::attrs_types::{
    AttributeDeficitSnapshot, AttributeSolverConfig, AttributeSolverResult,
    JointAttributeSolveResult, WeaponSetAttrState,
};
use super::greedy::{
    ObjectiveFlags, ObjectiveOutputs, boss_scoring_spec, evaluate_outputs_objective_fast,
    find_clear_primary_group, measure_clear_primary_none_dps_opt, normalize_generic_attributes,
    spec_has_claimed_life_sustain, spec_has_claimed_mana_sustain,
};
use super::greedy_fast::spec_has_potential_radius_jewel;
use super::output_proj::{objective_eval_opts, validate_objective_keys};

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
            format_tree_violations(&initial_validation)
        );
    }

    let generic_nodes = collect_allocated_generic_nodes(graph, &current_spec);
    let mut assignments = build_assignment_map(&current_spec, &generic_nodes);
    let loaded_base = assignments.clone();
    let used_ws = active_weapon_sets_for_spec(&current_spec);
    let has_claimed_mana = spec_has_claimed_mana_sustain(&current_spec, guardrail_profile);
    let has_claimed_life = spec_has_claimed_life_sustain(&current_spec, guardrail_profile);
    let has_radius_jewels = spec_has_potential_radius_jewel(&current_spec);

    let boss_spec = boss_scoring_spec(&current_spec);
    let boss_xml = buildspec_to_xml(&boss_spec, &milestone_ctx)
        .context("failed to render BuildSpec XML for attribute solver")?;
    sup.ensure_loaded_xml(&boss_xml)
        .context("failed to load BuildSpec XML for attribute solver")?;

    let eval_ctx = AttrEvalCtx {
        boss_spec: &boss_spec,
        used_ws: &used_ws,
        profile: guardrail_profile,
        floors,
        keys,
        has_claimed_mana,
        has_claimed_life,
    };
    let (mut state, clear_ratio, include_minion) =
        evaluate_initial_attr_state(sup, &eval_ctx, &milestone_ctx)?;
    let initial_deficits = state.deficits.clone();
    let initial_metrics = state.metrics.clone();

    let tier_b_mutations = 0usize;
    let mut changes_made = 0usize;

    if !generic_nodes.is_empty() {
        let delta_ctx = AttrDeltaContext::new(AttrDeltaParams {
            boss_spec: &boss_spec,
            used_ws: &used_ws,
            profile: guardrail_profile,
            floors,
            keys,
            has_claimed_mana,
            clear_ratio,
            include_minion,
        });

        let mut solve = SymmetricSolveState {
            generic_nodes: &generic_nodes,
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

        let mut opt_rounds = 0usize;
        while opt_rounds < config.max_rounds {
            opt_rounds += 1;
            let reps = representative_nodes(&generic_nodes, solve.assignments, has_radius_jewels);
            let mut probe_meta: Vec<(GenericAttrNode, AttributeChoice, AttributeChoice)> =
                Vec::new();
            let mut trials: Vec<Vec<(GenericAttrNode, AttributeChoice)>> = Vec::new();
            for &(node, from_attr) in &reps {
                if solve
                    .state
                    .deficits
                    .min_affected_surplus(node.weapon_set, from_attr)
                    < 0.5
                {
                    continue;
                }
                for to_attr in ALL_ATTRS {
                    if to_attr == from_attr {
                        continue;
                    }
                    probe_meta.push((node, from_attr, to_attr));
                    trials.push(vec![(node, to_attr)]);
                }
            }
            if trials.is_empty() {
                break;
            }
            let snaps = eval_attr_trials_batched(
                sup,
                &delta_ctx,
                &generic_nodes,
                &loaded_base,
                solve.assignments,
                &trials,
            )?;

            let mut best_move: Option<(
                GenericAttrNode,
                AttributeChoice,
                AttributeChoice,
                EvalSnapshot,
            )> = None;
            for ((node, from_attr, to_attr), cand) in probe_meta.into_iter().zip(snaps) {
                if cand.deficits.total_deficit > locked_deficit + ATTR_EPS
                    || cand.deficits.req_warning_count > locked_warnings
                {
                    continue;
                }
                if compare_objective_metrics(&cand.metrics, &solve.state.metrics)
                    != Ordering::Greater
                {
                    continue;
                }
                let better = match &best_move {
                    None => true,
                    Some((prev_node, _, prev_to, prev_snap)) => {
                        compare_surplus_phase_candidates(
                            &cand.metrics,
                            to_attr,
                            node.node_id,
                            &prev_snap.metrics,
                            *prev_to,
                            prev_node.node_id,
                        ) == Ordering::Greater
                    }
                };
                if better {
                    best_move = Some((node, from_attr, to_attr, cand));
                }
            }

            let Some((win_node, from_attr, to_attr, win_snap)) = best_move else {
                break;
            };

            let step_from_loss = (solve
                .state
                .deficits
                .min_affected_surplus(win_node.weapon_set, from_attr)
                - win_snap
                    .deficits
                    .min_affected_surplus(win_node.weapon_set, from_attr))
            .max(1.0);
            solve.assignments.insert(win_node.node_id, to_attr);
            *solve.changes_made += 1;
            *solve.state = win_snap;

            if !has_radius_jewels {
                fast_forward_phase2_symmetric(
                    sup,
                    &delta_ctx,
                    &mut solve,
                    SymmetricStepMove {
                        weapon_set: win_node.weapon_set,
                        from_attr,
                        to_attr,
                        step_from_loss,
                        step_to_gain: step_from_loss,
                    },
                    locked_deficit,
                    locked_warnings,
                )?;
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
            format_tree_violations(&tree_validation)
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
            measure_clear_primary_none_dps_opt(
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
            used_ws: &used_ws,
            profile: guardrail_profile,
            floors,
            keys,
            has_claimed_mana,
            has_claimed_life,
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
        tier_b_mutations,
        final_counts,
        tree_validation,
    })
}

/// Reconciles generic attribute travel nodes to eliminate starter-gear deficits while ensuring
/// `target_spec` never loses attribute requirements or gains requirement warnings (M14).
#[allow(clippy::too_many_arguments)]
pub fn solve_attributes_joint(
    graph: &PassiveGraph,
    target_spec: &BuildSpec,
    starter_spec: &BuildSpec,
    milestone: &MilestoneProfile,
    guardrail_profile: &GuardrailProfile,
    keys: &OutputKeyRegistry,
    sup: &mut PobSupervisor,
    config: &AttributeSolverConfig,
) -> Result<JointAttributeSolveResult> {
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
    let has_claimed_mana_target = spec_has_claimed_mana_sustain(&working_target, guardrail_profile);
    let has_claimed_life_target = spec_has_claimed_life_sustain(&working_target, guardrail_profile);

    let target_before = {
        let target_boss = boss_scoring_spec(&working_target);
        let xml = buildspec_to_xml(&target_boss, &milestone_ctx)
            .context("failed to render target XML for joint attribute check")?;
        sup.ensure_loaded_xml(&xml)
            .context("failed to load target XML for joint attribute check")?;
        let ctx = AttrEvalCtx {
            boss_spec: &target_boss,
            used_ws: &used_ws_target,
            profile: guardrail_profile,
            floors,
            keys,
            has_claimed_mana: has_claimed_mana_target,
            has_claimed_life: has_claimed_life_target,
        };
        evaluate_current_state_with_exact_clear(sup, &ctx, None)?.deficits
    };

    let used_ws_starter = active_weapon_sets_for_spec(&working_starter);
    let has_claimed_mana_starter =
        spec_has_claimed_mana_sustain(&working_starter, guardrail_profile);
    let has_claimed_life_starter =
        spec_has_claimed_life_sustain(&working_starter, guardrail_profile);
    let starter_boss = boss_scoring_spec(&working_starter);
    let starter_xml = buildspec_to_xml(&starter_boss, &milestone_ctx)
        .context("failed to render starter XML for joint attribute check")?;
    sup.ensure_loaded_xml(&starter_xml)
        .context("failed to load starter XML for joint attribute check")?;
    let starter_eval_ctx = AttrEvalCtx {
        boss_spec: &starter_boss,
        used_ws: &used_ws_starter,
        profile: guardrail_profile,
        floors,
        keys,
        has_claimed_mana: has_claimed_mana_starter,
        has_claimed_life: has_claimed_life_starter,
    };
    let mut starter_state = evaluate_current_state_with_exact_clear(sup, &starter_eval_ctx, None)?;
    let starter_before = starter_state.deficits.clone();

    if starter_before.all_requirements_met {
        return Ok(rejected_joint_result(
            working_target,
            starter_before.clone(),
            starter_before,
            target_before,
        ));
    }

    let generic_nodes = collect_allocated_generic_nodes(graph, &working_starter);
    if generic_nodes.is_empty() {
        return Ok(rejected_joint_result(
            working_target,
            starter_before.clone(),
            starter_before,
            target_before,
        ));
    }

    let has_radius_jewels = spec_has_potential_radius_jewel(&working_starter)
        || spec_has_potential_radius_jewel(&working_target);
    let mut assignments = build_assignment_map(&working_starter, &generic_nodes);
    let loaded_base = assignments.clone();
    let mut target_surplus_budget = target_before.clone();
    let mut changes_made = 0usize;
    let starter_delta_ctx = AttrDeltaContext::new(AttrDeltaParams {
        boss_spec: &starter_boss,
        used_ws: &used_ws_starter,
        profile: guardrail_profile,
        floors,
        keys,
        has_claimed_mana: has_claimed_mana_starter,
        clear_ratio: None,
        include_minion: true,
    });

    let mut solve = SymmetricSolveState {
        generic_nodes: &generic_nodes,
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

    if changes_made == 0 {
        return Ok(rejected_joint_result(
            working_target,
            starter_before,
            starter_state.deficits,
            target_before,
        ));
    }

    let mut candidate_target = working_target.clone();
    candidate_target.tree.attributes = assignments_to_overrides(&assignments, &preserved_other).0;

    if !validate_tree_inferred(
        graph,
        &candidate_target,
        &milestone_ctx,
        config.strict_ws_pool,
    )
    .1
    .legal
    {
        return Ok(rejected_joint_result(
            working_target,
            starter_before,
            starter_state.deficits,
            target_before,
        ));
    }

    let target_after = {
        let target_boss = boss_scoring_spec(&candidate_target);
        let xml = buildspec_to_xml(&target_boss, &milestone_ctx)?;
        sup.ensure_loaded_xml(&xml)?;
        let ctx = AttrEvalCtx {
            boss_spec: &target_boss,
            used_ws: &used_ws_target,
            profile: guardrail_profile,
            floors,
            keys,
            has_claimed_mana: has_claimed_mana_target,
            has_claimed_life: has_claimed_life_target,
        };
        evaluate_current_state_with_exact_clear(sup, &ctx, None)?.deficits
    };

    let starter_improved = starter_state.deficits.total_deficit + ATTR_EPS
        < starter_before.total_deficit
        || starter_state.deficits.req_warning_count < starter_before.req_warning_count;
    let target_preserved = target_after.total_deficit <= target_before.total_deficit + ATTR_EPS
        && target_after.req_warning_count <= target_before.req_warning_count;

    if starter_improved && target_preserved {
        Ok(JointAttributeSolveResult {
            accepted: true,
            spec: candidate_target,
            changes_made,
            starter_before,
            starter_after: starter_state.deficits,
            target_before,
            target_after,
        })
    } else {
        Ok(rejected_joint_result(
            working_target,
            starter_before,
            starter_state.deficits,
            target_before,
        ))
    }
}

fn rejected_joint_result(
    spec: BuildSpec,
    starter_before: AttributeDeficitSnapshot,
    starter_after: AttributeDeficitSnapshot,
    target_before: AttributeDeficitSnapshot,
) -> JointAttributeSolveResult {
    JointAttributeSolveResult {
        accepted: false,
        spec,
        changes_made: 0,
        starter_before,
        starter_after,
        target_after: target_before.clone(),
        target_before,
    }
}

fn format_tree_violations(report: &TreeValidationReport) -> String {
    report
        .violations
        .iter()
        .map(|v| format!("[Rule {} {}] {}", v.rule, v.code.as_str(), v.message))
        .collect::<Vec<_>>()
        .join("; ")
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
    let mut rounds = 0usize;
    while !solve.state.deficits.all_requirements_met && rounds < max_rounds {
        rounds += 1;
        let reps = representative_nodes(solve.generic_nodes, solve.assignments, has_radius_jewels);
        let mut probe_meta: Vec<(GenericAttrNode, AttributeChoice, AttributeChoice)> = Vec::new();
        let mut trials: Vec<Vec<(GenericAttrNode, AttributeChoice)>> = Vec::new();
        for &(node, from_attr) in &reps {
            if let Some(budget) = target_surplus_budget.as_deref()
                && !has_radius_jewels
                && budget.min_affected_surplus(node.weapon_set, from_attr) < 5.0 - ATTR_EPS
            {
                continue;
            }
            for to_attr in ALL_ATTRS {
                if to_attr == from_attr {
                    continue;
                }
                if solve
                    .state
                    .deficits
                    .affected_deficit(node.weapon_set, to_attr)
                    <= ATTR_EPS
                    && solve.state.deficits.req_warning_count == 0
                {
                    continue;
                }
                probe_meta.push((node, from_attr, to_attr));
                trials.push(vec![(node, to_attr)]);
            }
        }
        if trials.is_empty() {
            break;
        }
        let snaps = eval_attr_trials_batched(
            sup,
            delta_ctx,
            solve.generic_nodes,
            solve.loaded_base,
            solve.assignments,
            &trials,
        )?;

        let mut best_move: Option<(
            GenericAttrNode,
            AttributeChoice,
            AttributeChoice,
            EvalSnapshot,
        )> = None;
        for ((node, from_attr, to_attr), cand) in probe_meta.into_iter().zip(snaps) {
            let reduces_deficit =
                cand.deficits.total_deficit + ATTR_EPS < solve.state.deficits.total_deficit;
            let reduces_warnings = cand.deficits.total_deficit
                <= solve.state.deficits.total_deficit + ATTR_EPS
                && cand.deficits.req_warning_count < solve.state.deficits.req_warning_count;
            if !reduces_deficit && !reduces_warnings {
                continue;
            }
            let better = match &best_move {
                None => true,
                Some((prev_node, _, prev_to, prev_snap)) => {
                    compare_deficit_phase_candidates(
                        &cand,
                        to_attr,
                        node.node_id,
                        prev_snap,
                        *prev_to,
                        prev_node.node_id,
                    ) == Ordering::Greater
                }
            };
            if better {
                best_move = Some((node, from_attr, to_attr, cand));
            }
        }

        let Some((win_node, from_attr, to_attr, win_snap)) = best_move else {
            break;
        };

        let step_from_loss = (solve
            .state
            .deficits
            .min_affected_surplus(win_node.weapon_set, from_attr)
            - win_snap
                .deficits
                .min_affected_surplus(win_node.weapon_set, from_attr))
        .max(1.0);
        let step_to_gain = (solve
            .state
            .deficits
            .affected_deficit(win_node.weapon_set, to_attr)
            - win_snap
                .deficits
                .affected_deficit(win_node.weapon_set, to_attr))
        .max(1.0);

        solve.assignments.insert(win_node.node_id, to_attr);
        *solve.changes_made += 1;
        *solve.state = win_snap;

        if let Some(budget) = target_surplus_budget.as_deref_mut() {
            adjust_surplus_budget(
                budget,
                win_node.weapon_set,
                from_attr,
                to_attr,
                step_from_loss,
                step_to_gain,
            );
        } else if !has_radius_jewels && !solve.state.deficits.all_requirements_met {
            fast_forward_phase1_symmetric(
                sup,
                delta_ctx,
                solve,
                SymmetricStepMove {
                    weapon_set: win_node.weapon_set,
                    from_attr,
                    to_attr,
                    step_from_loss,
                    step_to_gain,
                },
            )?;
        }
    }
    Ok(())
}

fn adjust_surplus_budget(
    budget: &mut AttributeDeficitSnapshot,
    node_ws: u8,
    from_attr: AttributeChoice,
    to_attr: AttributeChoice,
    step_loss: f64,
    step_gain: f64,
) {
    for (&ws, st) in &mut budget.per_weapon_set {
        if node_ws != 0 && node_ws != ws {
            continue;
        }
        match from_attr {
            AttributeChoice::Strength => st.str_val -= step_loss,
            AttributeChoice::Dexterity => st.dex_val -= step_loss,
            AttributeChoice::Intelligence => st.int_val -= step_loss,
        }
        match to_attr {
            AttributeChoice::Strength => st.str_val += step_gain,
            AttributeChoice::Dexterity => st.dex_val += step_gain,
            AttributeChoice::Intelligence => st.int_val += step_gain,
        }
    }
}

const ALL_ATTRS: [AttributeChoice; 3] = [
    AttributeChoice::Strength,
    AttributeChoice::Dexterity,
    AttributeChoice::Intelligence,
];

fn collect_allocated_generic_nodes(graph: &PassiveGraph, spec: &BuildSpec) -> Vec<GenericAttrNode> {
    let mut nodes: BTreeMap<u32, u8> = BTreeMap::new();
    for (ws, list) in [
        (0u8, &spec.tree.nodes),
        (1u8, &spec.tree.weapon_set_1),
        (2u8, &spec.tree.weapon_set_2),
        (3u8, &spec.tree.weapon_set_3),
    ] {
        for &nid in list {
            if !spec.tree.attributes.other.contains_key(&nid)
                && graph.node(nid).is_some_and(|n| n.is_generic_attribute)
            {
                nodes.entry(nid).or_insert(ws);
            }
        }
    }
    nodes
        .into_iter()
        .map(|(node_id, weapon_set)| GenericAttrNode {
            node_id,
            weapon_set,
        })
        .collect()
}

fn build_assignment_map(
    spec: &BuildSpec,
    generic_nodes: &[GenericAttrNode],
) -> BTreeMap<u32, AttributeChoice> {
    let mut map = BTreeMap::new();
    let str_set: BTreeSet<u32> = spec.tree.attributes.str.iter().copied().collect();
    let dex_set: BTreeSet<u32> = spec.tree.attributes.dex.iter().copied().collect();
    let int_set: BTreeSet<u32> = spec.tree.attributes.int.iter().copied().collect();

    for n in generic_nodes {
        let choice = if str_set.contains(&n.node_id) {
            AttributeChoice::Strength
        } else if dex_set.contains(&n.node_id) {
            AttributeChoice::Dexterity
        } else if int_set.contains(&n.node_id) {
            AttributeChoice::Intelligence
        } else {
            AttributeChoice::Strength
        };
        map.insert(n.node_id, choice);
    }
    map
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

    let mut seen_buckets: BTreeSet<(u8, u8)> = BTreeSet::new();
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

struct AttrEvalCtx<'a> {
    boss_spec: &'a BuildSpec,
    used_ws: &'a [u8],
    profile: &'a GuardrailProfile,
    floors: &'a SurvivabilityFloors,
    keys: &'a OutputKeyRegistry,
    has_claimed_mana: bool,
    has_claimed_life: bool,
}

fn evaluate_initial_attr_state(
    sup: &mut PobSupervisor,
    ctx: &AttrEvalCtx<'_>,
    milestone_ctx: &crate::buildspec::MilestoneContext,
) -> Result<(EvalSnapshot, Option<f64>, bool)> {
    let ws_evals = eval_weapon_sets(sup, ctx.boss_spec, ctx.used_ws)?;
    let primary_ws = if ws_evals.contains_key(&ctx.boss_spec.character.weapon_set) {
        ctx.boss_spec.character.weapon_set
    } else {
        ctx.used_ws[0]
    };
    let include_minion = ws_evals
        .get(&primary_ws)
        .expect("primary weapon set evaluated")
        .minion_outputs
        .is_some();

    let (clear_none_dps, clear_ratio) = if ctx.boss_spec.objective.clear_dps_floor > 0.0
        && let Some((clear_group, clear_ws)) = find_clear_primary_group(ctx.boss_spec)
    {
        let hint = ws_evals
            .get(&clear_ws)
            .filter(|ev| ev.main_socket_group == clear_group);
        match measure_clear_primary_none_dps_opt(
            sup,
            ctx.boss_spec,
            milestone_ctx,
            ctx.keys,
            true,
            hint,
        )? {
            Some((none_dps, boss_dps)) => {
                let ratio = if boss_dps > 1e-9 {
                    Some(none_dps / boss_dps)
                } else {
                    Some(1.0)
                };
                (Some(none_dps), ratio)
            }
            None => (None, None),
        }
    } else {
        (None, None)
    };

    let snap = build_eval_snapshot(ctx, &ws_evals, clear_none_dps)?;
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
                |k| Ok(ctx.keys.require_f64(eval, k)?),
                |p, fb| Ok(ctx.keys.require_f64_with_fallback(eval, p, fb)?),
                &eval.warnings,
            )?,
        );
    }
    let deficits = assemble_deficit_snapshot(per_weapon_set);

    let primary_ws = if ws_evals.contains_key(&ctx.boss_spec.character.weapon_set) {
        ctx.boss_spec.character.weapon_set
    } else {
        ctx.used_ws[0]
    };
    let primary_eval = ws_evals
        .get(&primary_ws)
        .expect("primary weapon set evaluated");

    let metrics = evaluate_outputs_objective_fast(
        ctx.boss_spec,
        ctx.profile,
        ctx.floors,
        ctx.keys,
        ObjectiveOutputs {
            outputs: &primary_eval.outputs,
            non_finite: &primary_eval.non_finite_outputs,
            minion_outputs: primary_eval.minion_outputs.as_ref(),
        },
        ObjectiveFlags {
            clear_primary_dps_none: clear_none_dps,
            has_claimed_mana_sustain: ctx.has_claimed_mana,
            has_claimed_life_sustain: ctx.has_claimed_life,
            keys_validated: true,
        },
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
