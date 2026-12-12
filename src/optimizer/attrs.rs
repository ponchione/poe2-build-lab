use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{AttributeOverrides, BuildSpec, buildspec_to_xml};
use crate::guardrails::{
    GuardrailProfile, MilestoneProfile, OutputKeyRegistry, SurvivabilityFloors,
    active_weapon_sets_for_spec, primary_skill_group_for_ws,
};
use crate::pob::{AttributeChoice, EvalOutput, MutateOp, PobSupervisor};
use crate::tree::{EngineTreeGrants, PassiveGraph, TreeValidationReport, validate_tree};

use super::greedy::{
    ObjectiveMetrics, boss_scoring_spec, eval_combined_or_minion_dps, evaluate_eval_objective,
    find_clear_primary_group, finite_delta, measure_clear_primary_none_dps,
    normalize_generic_attributes, spec_has_claimed_mana_sustain,
};

const ATTR_EPS: f64 = 1e-6;
const METRIC_EPS: f64 = 1e-6;

/// Configuration for Step 4 generic attribute assignment (§6.10 step 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeSolverConfig {
    /// Enforce §6.4 Rule 3 `strict_ws_pool` during legality checks (default `false`, aligned with F4).
    pub strict_ws_pool: bool,
    /// Safety cap on outer coordinate-descent rounds (default `128`).
    pub max_rounds: usize,
}

impl Default for AttributeSolverConfig {
    fn default() -> Self {
        Self {
            strict_ws_pool: false,
            max_rounds: 128,
        }
    }
}

/// Attribute totals, requirements, deficits, and PoB2 requirement warnings for one weapon set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeaponSetAttrState {
    pub weapon_set: u8,
    pub str_val: f64,
    pub dex_val: f64,
    pub int_val: f64,
    pub req_str: f64,
    pub req_dex: f64,
    pub req_int: f64,
    pub str_deficit: f64,
    pub dex_deficit: f64,
    pub int_deficit: f64,
    #[serde(default)]
    pub requirement_warnings: Vec<String>,
}

impl WeaponSetAttrState {
    pub fn deficit_for(&self, attr: AttributeChoice) -> f64 {
        match attr {
            AttributeChoice::Strength => self.str_deficit,
            AttributeChoice::Dexterity => self.dex_deficit,
            AttributeChoice::Intelligence => self.int_deficit,
        }
    }

    pub fn surplus_for(&self, attr: AttributeChoice) -> f64 {
        match attr {
            AttributeChoice::Strength => self.str_val - self.req_str,
            AttributeChoice::Dexterity => self.dex_val - self.req_dex,
            AttributeChoice::Intelligence => self.int_val - self.req_int,
        }
    }
}

/// Aggregated attribute requirement snapshot across all active weapon sets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttributeDeficitSnapshot {
    pub per_weapon_set: BTreeMap<u8, WeaponSetAttrState>,
    pub total_deficit: f64,
    pub req_warning_count: usize,
    pub all_requirements_met: bool,
}

impl AttributeDeficitSnapshot {
    /// Returns the minimum surplus of `attr` across every active weapon set affected by a node in
    /// `node_ws` (Set 0 affects all active weapon sets; Set *k* affects only Set *k*).
    fn min_affected_surplus(&self, node_ws: u8, attr: AttributeChoice) -> f64 {
        let mut min_s = f64::INFINITY;
        for (&ws, st) in &self.per_weapon_set {
            if node_ws == 0 || node_ws == ws {
                min_s = min_s.min(st.surplus_for(attr));
            }
        }
        if min_s.is_infinite() { 0.0 } else { min_s }
    }

    /// Returns the total deficit of `attr` across every active weapon set affected by `node_ws`.
    fn affected_deficit(&self, node_ws: u8, attr: AttributeChoice) -> f64 {
        self.per_weapon_set
            .iter()
            .filter(|&(&ws, _)| node_ws == 0 || node_ws == ws)
            .map(|(_, st)| st.deficit_for(attr))
            .sum()
    }
}

/// Result of Step 4 generic attribute assignment (§6.10 step 4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttributeSolverResult {
    /// Final 100% legal, Tier-C-verified `BuildSpec` with optimized `tree.attributes`.
    pub spec: BuildSpec,
    pub generic_nodes_count: usize,
    pub initial_deficits: AttributeDeficitSnapshot,
    pub final_deficits: AttributeDeficitSnapshot,
    pub initial_metrics: ObjectiveMetrics,
    pub final_metrics: ObjectiveMetrics,
    pub changes_made: usize,
    pub tier_b_mutations: usize,
    /// Final `(str_count, dex_count, int_count)` across allocated generic attribute nodes.
    pub final_counts: (usize, usize, usize),
    pub tree_validation: TreeValidationReport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GenericAttrNode {
    node_id: u32,
    weapon_set: u8,
}

#[derive(Debug, Clone)]
struct EvalSnapshot {
    deficits: AttributeDeficitSnapshot,
    metrics: ObjectiveMetrics,
}

/// Assigns Strength / Dexterity / Intelligence on every allocated `isGenericAttribute` passive
/// node using the PoB2 engine (`MutateOp::SetAttributeChoice`) to:
/// 1. Eliminate attribute deficits (and PoB2 requirement warnings) across all active weapon sets.
/// 2. Maximize remaining objective gain (guardrail barrier first, then Boss `FullDPS`, then
///    `TotalEHP` / Life+ES pool) without re-introducing any attribute deficit.
///
/// Re-verifies the final spec via Tier C `load_xml` and §6.4 `validate_tree`.
#[allow(clippy::too_many_arguments)]
pub fn solve_attributes(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    milestone: &MilestoneProfile,
    guardrail_profile: &GuardrailProfile,
    keys: &OutputKeyRegistry,
    sup: &mut PobSupervisor,
    config: &AttributeSolverConfig,
) -> Result<AttributeSolverResult> {
    let milestone_ctx = milestone.to_milestone_context();
    let floors = guardrail_profile.survivability_for_milestone(&milestone.name)?;

    let mut current_spec = spec.clone();
    normalize_generic_attributes(graph, &mut current_spec);

    let engine_grants =
        EngineTreeGrants::infer_from_tree_with_strict(graph, &current_spec, config.strict_ws_pool);
    let initial_validation =
        validate_tree(graph, &current_spec, &milestone_ctx, &engine_grants);
    if !initial_validation.legal {
        let msgs: Vec<String> = initial_validation
            .violations
            .iter()
            .map(|v| format!("[Rule {} {}] {}", v.rule, v.code.as_str(), v.message))
            .collect();
        bail!(
            "solve_attributes precondition failed: starting tree is illegal: {}",
            msgs.join("; ")
        );
    }

    let generic_nodes = collect_allocated_generic_nodes(graph, &current_spec);
    let mut assignments = build_assignment_map(&current_spec, &generic_nodes);
    let used_ws = active_weapon_sets_for_spec(&current_spec);
    let has_claimed_mana = spec_has_claimed_mana_sustain(&current_spec, guardrail_profile);
    let has_radius_jewels = spec_has_potential_radius_jewel(&current_spec);

    // Load boss-scoring view into PoB2 for fast Tier B attribute mutations.
    let boss_spec = boss_scoring_spec(&current_spec);
    let boss_xml = buildspec_to_xml(&boss_spec, &milestone_ctx)
        .context("failed to render BuildSpec XML for attribute solver")?;
    sup.load_xml(&boss_xml)
        .context("failed to load BuildSpec XML for attribute solver")?;

    let clear_ratio = if current_spec.objective.clear_dps_floor > 0.0 {
        measure_clear_primary_none_dps(sup, &boss_spec, &milestone_ctx, keys)?.map(
            |(none_dps, boss_dps)| {
                if boss_dps > 1e-9 {
                    none_dps / boss_dps
                } else {
                    1.0
                }
            },
        )
    } else {
        None
    };

    let mut state = evaluate_current_state(
        sup,
        &boss_spec,
        &used_ws,
        guardrail_profile,
        floors,
        keys,
        has_claimed_mana,
        clear_ratio,
    )?;
    let initial_deficits = state.deficits.clone();
    let initial_metrics = state.metrics.clone();

    let mut tier_b_mutations = 0usize;
    let mut changes_made = 0usize;

    if !generic_nodes.is_empty() {
        // -------------------------------------------------------------------
        // Phase 1: Eliminate attribute deficits across all active weapon sets
        // -------------------------------------------------------------------
        let mut rounds = 0usize;
        while !state.deficits.all_requirements_met && rounds < config.max_rounds {
            rounds += 1;
            let reps = representative_nodes(&generic_nodes, &assignments, has_radius_jewels);

            let mut best_move: Option<(GenericAttrNode, AttributeChoice, AttributeChoice, EvalSnapshot)> =
                None;

            for &(node, from_attr) in &reps {
                for to_attr in ALL_ATTRS {
                    if to_attr == from_attr {
                        continue;
                    }
                    // Only test switching to attributes that have a deficit (or when PoB2 reports
                    // a requirement warning despite numeric totals looking met).
                    if state.deficits.affected_deficit(node.weapon_set, to_attr) <= ATTR_EPS
                        && state.deficits.req_warning_count == 0
                    {
                        continue;
                    }

                    apply_attr_mutation(sup, node.node_id, to_attr, &mut tier_b_mutations)?;
                    let cand = evaluate_current_state(
                        sup,
                        &boss_spec,
                        &used_ws,
                        guardrail_profile,
                        floors,
                        keys,
                        has_claimed_mana,
                        clear_ratio,
                    )?;
                    apply_attr_mutation(sup, node.node_id, from_attr, &mut tier_b_mutations)?;

                    let reduces_deficit =
                        cand.deficits.total_deficit + ATTR_EPS < state.deficits.total_deficit;
                    let reduces_warnings =
                        cand.deficits.total_deficit <= state.deficits.total_deficit + ATTR_EPS
                            && cand.deficits.req_warning_count < state.deficits.req_warning_count;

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
            }

            let Some((win_node, from_attr, to_attr, win_snap)) = best_move else {
                break;
            };

            apply_attr_mutation(sup, win_node.node_id, to_attr, &mut tier_b_mutations)?;
            assignments.insert(win_node.node_id, to_attr);
            changes_made += 1;
            state = win_snap;

            // Fast-forward identical nodes in the same symmetric `(weapon_set, from_attr)` bucket
            // while `to_attr` still has a deficit and `from_attr` still has safe surplus.
            if !has_radius_jewels && !state.deficits.all_requirements_met {
                while state.deficits.affected_deficit(win_node.weapon_set, to_attr) > ATTR_EPS
                    && state
                        .deficits
                        .min_affected_surplus(win_node.weapon_set, from_attr)
                        >= 5.0
                {
                    let Some(next_node) = generic_nodes.iter().copied().find(|n| {
                        n.weapon_set == win_node.weapon_set
                            && assignments.get(&n.node_id) == Some(&from_attr)
                    }) else {
                        break;
                    };

                    apply_attr_mutation(sup, next_node.node_id, to_attr, &mut tier_b_mutations)?;
                    let next_snap = evaluate_current_state(
                        sup,
                        &boss_spec,
                        &used_ws,
                        guardrail_profile,
                        floors,
                        keys,
                        has_claimed_mana,
                        clear_ratio,
                    )?;
                    if next_snap.deficits.total_deficit + ATTR_EPS < state.deficits.total_deficit {
                        assignments.insert(next_node.node_id, to_attr);
                        changes_made += 1;
                        state = next_snap;
                    } else {
                        apply_attr_mutation(
                            sup,
                            next_node.node_id,
                            from_attr,
                            &mut tier_b_mutations,
                        )?;
                        break;
                    }
                }
            }
        }

        // -------------------------------------------------------------------
        // Phase 2: Maximize remaining objective gain without worsening deficits
        // -------------------------------------------------------------------
        let locked_deficit = state.deficits.total_deficit;
        let locked_warnings = state.deficits.req_warning_count;

        let mut opt_rounds = 0usize;
        while opt_rounds < config.max_rounds {
            opt_rounds += 1;
            let reps = representative_nodes(&generic_nodes, &assignments, has_radius_jewels);

            let mut best_move: Option<(GenericAttrNode, AttributeChoice, AttributeChoice, EvalSnapshot)> =
                None;

            for &(node, from_attr) in &reps {
                // Skip switching away from an attribute with < 0.5 surplus on an affected set
                // (removing +5 would inevitably break that requirement).
                if state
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

                    apply_attr_mutation(sup, node.node_id, to_attr, &mut tier_b_mutations)?;
                    let cand = evaluate_current_state(
                        sup,
                        &boss_spec,
                        &used_ws,
                        guardrail_profile,
                        floors,
                        keys,
                        has_claimed_mana,
                        clear_ratio,
                    )?;
                    apply_attr_mutation(sup, node.node_id, from_attr, &mut tier_b_mutations)?;

                    // Never introduce or worsen any attribute deficit or requirement warning.
                    if cand.deficits.total_deficit > locked_deficit + ATTR_EPS
                        || cand.deficits.req_warning_count > locked_warnings
                    {
                        continue;
                    }

                    if compare_objective_metrics(&cand.metrics, &state.metrics)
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
            }

            let Some((win_node, from_attr, to_attr, win_snap)) = best_move else {
                break;
            };

            apply_attr_mutation(sup, win_node.node_id, to_attr, &mut tier_b_mutations)?;
            assignments.insert(win_node.node_id, to_attr);
            changes_made += 1;
            state = win_snap;

            // Fast-forward remaining surplus nodes in the same symmetric `(weapon_set, from_attr)`
            // bucket as long as each step strictly improves the objective and stays within deficit lock.
            if !has_radius_jewels {
                while state
                    .deficits
                    .min_affected_surplus(win_node.weapon_set, from_attr)
                    >= 5.0
                {
                    let Some(next_node) = generic_nodes.iter().copied().find(|n| {
                        n.weapon_set == win_node.weapon_set
                            && assignments.get(&n.node_id) == Some(&from_attr)
                    }) else {
                        break;
                    };

                    apply_attr_mutation(sup, next_node.node_id, to_attr, &mut tier_b_mutations)?;
                    let next_snap = evaluate_current_state(
                        sup,
                        &boss_spec,
                        &used_ws,
                        guardrail_profile,
                        floors,
                        keys,
                        has_claimed_mana,
                        clear_ratio,
                    )?;
                    let deficit_ok = next_snap.deficits.total_deficit <= locked_deficit + ATTR_EPS
                        && next_snap.deficits.req_warning_count <= locked_warnings;
                    let strictly_better =
                        compare_objective_metrics(&next_snap.metrics, &state.metrics)
                            == Ordering::Greater;
                    if deficit_ok && strictly_better {
                        assignments.insert(next_node.node_id, to_attr);
                        changes_made += 1;
                        state = next_snap;
                    } else {
                        apply_attr_mutation(
                            sup,
                            next_node.node_id,
                            from_attr,
                            &mut tier_b_mutations,
                        )?;
                        break;
                    }
                }
            }
        }
    }

    // Write final sorted attribute overrides back into `current_spec`.
    let mut str_nodes = Vec::new();
    let mut dex_nodes = Vec::new();
    let mut int_nodes = Vec::new();
    for (&nid, &attr) in &assignments {
        match attr {
            AttributeChoice::Strength => str_nodes.push(nid),
            AttributeChoice::Dexterity => dex_nodes.push(nid),
            AttributeChoice::Intelligence => int_nodes.push(nid),
        }
    }
    let final_counts = (str_nodes.len(), dex_nodes.len(), int_nodes.len());
    current_spec.tree.attributes = AttributeOverrides {
        str: str_nodes,
        dex: dex_nodes,
        int: int_nodes,
    };

    // Final §6.4 legality check + Tier C verification on unmodified `current_spec`.
    let final_grants =
        EngineTreeGrants::infer_from_tree_with_strict(graph, &current_spec, config.strict_ws_pool);
    let tree_validation = validate_tree(graph, &current_spec, &milestone_ctx, &final_grants);
    if !tree_validation.legal {
        let msgs: Vec<String> = tree_validation
            .violations
            .iter()
            .map(|v| format!("[Rule {} {}] {}", v.rule, v.code.as_str(), v.message))
            .collect();
        bail!(
            "solve_attributes invariant violated: final tree failed legality: {}",
            msgs.join("; ")
        );
    }

    let final_xml = buildspec_to_xml(&current_spec, &milestone_ctx)
        .context("failed to render final attribute-solved BuildSpec XML")?;
    sup.load_xml(&final_xml)
        .context("final Tier C verification load failed after attribute solving")?;

    // Re-evaluate final deficits and exact boss/clear metrics via Tier C boss view.
    let final_boss_spec = boss_scoring_spec(&current_spec);
    let final_boss_xml = buildspec_to_xml(&final_boss_spec, &milestone_ctx)
        .context("failed to render final boss-scoring BuildSpec XML")?;
    sup.load_xml(&final_boss_xml)
        .context("failed to reload final boss-scoring view for attribute verification")?;

    let final_clear_none = if current_spec.objective.clear_dps_floor > 0.0 {
        measure_clear_primary_none_dps(sup, &final_boss_spec, &milestone_ctx, keys)?
            .map(|(none_dps, _)| none_dps)
    } else {
        None
    };

    let final_state = evaluate_current_state_with_exact_clear(
        sup,
        &final_boss_spec,
        &used_ws,
        guardrail_profile,
        floors,
        keys,
        has_claimed_mana,
        final_clear_none,
    )?;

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

/// Outcome of joint target + starter attribute reconciliation (`solve_attributes_joint`, M14).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JointAttributeSolveResult {
    pub accepted: bool,
    pub spec: BuildSpec,
    pub changes_made: usize,
    pub starter_before: AttributeDeficitSnapshot,
    pub starter_after: AttributeDeficitSnapshot,
    pub target_before: AttributeDeficitSnapshot,
    pub target_after: AttributeDeficitSnapshot,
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
    let milestone_ctx = milestone.to_milestone_context();
    let floors = guardrail_profile.survivability_for_milestone(&milestone.name)?;

    let mut working_target = target_spec.clone();
    normalize_generic_attributes(graph, &mut working_target);
    let mut working_starter = starter_spec.clone();
    working_starter.tree.attributes = working_target.tree.attributes.clone();
    normalize_generic_attributes(graph, &mut working_starter);

    let used_ws_target = active_weapon_sets_for_spec(&working_target);
    let has_claimed_mana_target = spec_has_claimed_mana_sustain(&working_target, guardrail_profile);

    // 1. Measure baseline target deficits via Tier C.
    let target_before = {
        let target_boss = boss_scoring_spec(&working_target);
        let xml = buildspec_to_xml(&target_boss, &milestone_ctx)
            .context("failed to render target XML for joint attribute check")?;
        sup.load_xml(&xml)
            .context("failed to load target XML for joint attribute check")?;
        evaluate_current_state_with_exact_clear(
            sup,
            &target_boss,
            &used_ws_target,
            guardrail_profile,
            floors,
            keys,
            has_claimed_mana_target,
            None,
        )?
        .deficits
    };

    // 2. Measure baseline starter deficits via Tier C.
    let used_ws_starter = active_weapon_sets_for_spec(&working_starter);
    let has_claimed_mana_starter =
        spec_has_claimed_mana_sustain(&working_starter, guardrail_profile);
    let starter_boss = boss_scoring_spec(&working_starter);
    let starter_xml = buildspec_to_xml(&starter_boss, &milestone_ctx)
        .context("failed to render starter XML for joint attribute check")?;
    sup.load_xml(&starter_xml)
        .context("failed to load starter XML for joint attribute check")?;
    let mut starter_state = evaluate_current_state_with_exact_clear(
        sup,
        &starter_boss,
        &used_ws_starter,
        guardrail_profile,
        floors,
        keys,
        has_claimed_mana_starter,
        None,
    )?;
    let starter_before = starter_state.deficits.clone();

    if starter_before.all_requirements_met {
        return Ok(JointAttributeSolveResult {
            accepted: false,
            spec: working_target,
            changes_made: 0,
            starter_before: starter_before.clone(),
            starter_after: starter_before,
            target_before: target_before.clone(),
            target_after: target_before,
        });
    }

    let generic_nodes = collect_allocated_generic_nodes(graph, &working_starter);
    if generic_nodes.is_empty() {
        return Ok(JointAttributeSolveResult {
            accepted: false,
            spec: working_target,
            changes_made: 0,
            starter_before: starter_before.clone(),
            starter_after: starter_before,
            target_before: target_before.clone(),
            target_after: target_before,
        });
    }

    let has_radius_jewels =
        spec_has_potential_radius_jewel(&working_starter) || spec_has_potential_radius_jewel(&working_target);
    let mut assignments = build_assignment_map(&working_starter, &generic_nodes);
    let mut target_surplus_budget = target_before.clone();
    let mut tier_b_mutations = 0usize;
    let mut changes_made = 0usize;

    // 3. Coordinate descent on starter_spec guarded by target attribute surplus headroom.
    let mut rounds = 0usize;
    while !starter_state.deficits.all_requirements_met && rounds < config.max_rounds {
        rounds += 1;
        let reps = representative_nodes(&generic_nodes, &assignments, has_radius_jewels);
        let mut best_move: Option<(GenericAttrNode, AttributeChoice, AttributeChoice, EvalSnapshot)> =
            None;

        for &(node, from_attr) in &reps {
            // Never take away from an attribute that has < 5.0 target surplus on an affected set
            // (unless target already had an equal/higher deficit or small slack check passes).
            let target_headroom = target_surplus_budget.min_affected_surplus(node.weapon_set, from_attr);
            if !has_radius_jewels && target_headroom < 5.0 - ATTR_EPS {
                continue;
            }
            for to_attr in ALL_ATTRS {
                if to_attr == from_attr {
                    continue;
                }
                if starter_state.deficits.affected_deficit(node.weapon_set, to_attr) <= ATTR_EPS
                    && starter_state.deficits.req_warning_count == 0
                {
                    continue;
                }

                apply_attr_mutation(sup, node.node_id, to_attr, &mut tier_b_mutations)?;
                let cand = evaluate_current_state(
                    sup,
                    &starter_boss,
                    &used_ws_starter,
                    guardrail_profile,
                    floors,
                    keys,
                    has_claimed_mana_starter,
                    None,
                )?;
                apply_attr_mutation(sup, node.node_id, from_attr, &mut tier_b_mutations)?;

                let reduces_deficit =
                    cand.deficits.total_deficit + ATTR_EPS < starter_state.deficits.total_deficit;
                let reduces_warnings = cand.deficits.total_deficit
                    <= starter_state.deficits.total_deficit + ATTR_EPS
                    && cand.deficits.req_warning_count < starter_state.deficits.req_warning_count;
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
        }

        let Some((win_node, from_attr, to_attr, win_snap)) = best_move else {
            break;
        };

        apply_attr_mutation(sup, win_node.node_id, to_attr, &mut tier_b_mutations)?;
        assignments.insert(win_node.node_id, to_attr);
        changes_made += 1;
        starter_state = win_snap;
        adjust_surplus_budget(&mut target_surplus_budget, win_node.weapon_set, from_attr, to_attr);
    }

    if changes_made == 0 {
        return Ok(JointAttributeSolveResult {
            accepted: false,
            spec: working_target,
            changes_made: 0,
            starter_before,
            starter_after: starter_state.deficits,
            target_before: target_before.clone(),
            target_after: target_before,
        });
    }

    // Build updated candidate attributes and Tier C verify BOTH specs.
    let mut candidate_target = working_target.clone();
    let mut str_nodes = Vec::new();
    let mut dex_nodes = Vec::new();
    let mut int_nodes = Vec::new();
    for (&nid, &attr) in &assignments {
        match attr {
            AttributeChoice::Strength => str_nodes.push(nid),
            AttributeChoice::Dexterity => dex_nodes.push(nid),
            AttributeChoice::Intelligence => int_nodes.push(nid),
        }
    }
    candidate_target.tree.attributes = AttributeOverrides {
        str: str_nodes,
        dex: dex_nodes,
        int: int_nodes,
    };

    let cand_grants =
        EngineTreeGrants::infer_from_tree_with_strict(graph, &candidate_target, config.strict_ws_pool);
    if !validate_tree(graph, &candidate_target, &milestone_ctx, &cand_grants).legal {
        return Ok(JointAttributeSolveResult {
            accepted: false,
            spec: working_target,
            changes_made: 0,
            starter_before,
            starter_after: starter_state.deficits,
            target_before: target_before.clone(),
            target_after: target_before,
        });
    }

    let target_after = {
        let target_boss = boss_scoring_spec(&candidate_target);
        let xml = buildspec_to_xml(&target_boss, &milestone_ctx)?;
        sup.load_xml(&xml)?;
        evaluate_current_state_with_exact_clear(
            sup,
            &target_boss,
            &used_ws_target,
            guardrail_profile,
            floors,
            keys,
            has_claimed_mana_target,
            None,
        )?
        .deficits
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
        Ok(JointAttributeSolveResult {
            accepted: false,
            spec: working_target,
            changes_made: 0,
            starter_before,
            starter_after: starter_state.deficits,
            target_before: target_before.clone(),
            target_after: target_before,
        })
    }
}

fn adjust_surplus_budget(
    budget: &mut AttributeDeficitSnapshot,
    node_ws: u8,
    from_attr: AttributeChoice,
    to_attr: AttributeChoice,
) {
    for (&ws, st) in &mut budget.per_weapon_set {
        if node_ws != 0 && node_ws != ws {
            continue;
        }
        match from_attr {
            AttributeChoice::Strength => st.str_val -= 5.0,
            AttributeChoice::Dexterity => st.dex_val -= 5.0,
            AttributeChoice::Intelligence => st.int_val -= 5.0,
        }
        match to_attr {
            AttributeChoice::Strength => st.str_val += 5.0,
            AttributeChoice::Dexterity => st.dex_val += 5.0,
            AttributeChoice::Intelligence => st.int_val += 5.0,
        }
    }
}

const ALL_ATTRS: [AttributeChoice; 3] = [
    AttributeChoice::Strength,
    AttributeChoice::Dexterity,
    AttributeChoice::Intelligence,
];

fn attr_rank(a: AttributeChoice) -> u8 {
    match a {
        AttributeChoice::Strength => 0,
        AttributeChoice::Dexterity => 1,
        AttributeChoice::Intelligence => 2,
    }
}

fn collect_allocated_generic_nodes(
    graph: &PassiveGraph,
    spec: &BuildSpec,
) -> Vec<GenericAttrNode> {
    let mut nodes: BTreeMap<u32, u8> = BTreeMap::new();
    for (ws, list) in [
        (0u8, &spec.tree.nodes),
        (1u8, &spec.tree.weapon_set_1),
        (2u8, &spec.tree.weapon_set_2),
        (3u8, &spec.tree.weapon_set_3),
    ] {
        for &nid in list {
            if graph.node(nid).is_some_and(|n| n.is_generic_attribute) {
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

fn spec_has_potential_radius_jewel(spec: &BuildSpec) -> bool {
    if spec.tree.jewels.is_empty() {
        return false;
    }
    let socketed_keys: BTreeSet<&str> = spec.tree.jewels.values().map(String::as_str).collect();
    spec.items.iter().any(|it| {
        if !socketed_keys.contains(it.key.as_str()) {
            return false;
        }
        let lower = it.raw.to_ascii_lowercase();
        lower.contains("radius")
            || lower.contains("time-lost")
            || lower.contains("timeless")
            || lower.contains("split personality")
            || lower.contains("controlled metamorphosis")
            || lower.contains("from nothing")
            || lower.contains("diamond")
    })
}

fn apply_attr_mutation(
    sup: &mut PobSupervisor,
    node_id: u32,
    attribute: AttributeChoice,
    counter: &mut usize,
) -> Result<()> {
    sup.mutate(MutateOp::SetAttributeChoice { node_id, attribute })
        .with_context(|| format!("failed to set generic attribute node {node_id} to {attribute:?}"))?;
    *counter += 1;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn evaluate_current_state(
    sup: &mut PobSupervisor,
    boss_spec: &BuildSpec,
    used_ws: &[u8],
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    keys: &OutputKeyRegistry,
    has_claimed_mana: bool,
    clear_ratio: Option<f64>,
) -> Result<EvalSnapshot> {
    let clear_none_est = if boss_spec.objective.clear_dps_floor > 0.0
        && let Some((clear_group, clear_ws)) = find_clear_primary_group(boss_spec)
    {
        let clear_eval = sup
            .eval(Some(clear_ws), Some(clear_group))
            .context("failed to evaluate clear_primary during attribute solver")?;
        let boss_clear_dps = eval_combined_or_minion_dps(keys, &clear_eval)?;
        Some(boss_clear_dps * clear_ratio.unwrap_or(1.0))
    } else {
        None
    };

    evaluate_current_state_with_exact_clear(
        sup,
        boss_spec,
        used_ws,
        profile,
        floors,
        keys,
        has_claimed_mana,
        clear_none_est,
    )
}

#[allow(clippy::too_many_arguments)]
fn evaluate_current_state_with_exact_clear(
    sup: &mut PobSupervisor,
    boss_spec: &BuildSpec,
    used_ws: &[u8],
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    keys: &OutputKeyRegistry,
    has_claimed_mana: bool,
    clear_none_dps: Option<f64>,
) -> Result<EvalSnapshot> {
    let mut ws_evals: BTreeMap<u8, EvalOutput> = BTreeMap::new();
    for &ws in used_ws {
        let group_idx = primary_skill_group_for_ws(boss_spec, ws);
        let eval_out = sup
            .eval(Some(ws), Some(group_idx))
            .with_context(|| format!("PoB2 eval failed on weapon set {ws} during attribute solve"))?;
        ws_evals.insert(ws, eval_out);
    }

    let mut per_weapon_set = BTreeMap::new();
    let mut total_deficit = 0.0;
    let mut req_warning_count = 0usize;

    for (&ws, eval) in &ws_evals {
        let str_val = keys.require_f64(eval, "Str")?;
        let dex_val = keys.require_f64(eval, "Dex")?;
        let int_val = keys.require_f64(eval, "Int")?;
        let req_str = keys.require_f64_with_fallback(eval, "ReqStr", "ReqStrString")?;
        let req_dex = keys.require_f64_with_fallback(eval, "ReqDex", "ReqDexString")?;
        let req_int = keys.require_f64_with_fallback(eval, "ReqInt", "ReqIntString")?;

        let str_deficit = (req_str - str_val).max(0.0);
        let dex_deficit = (req_dex - dex_val).max(0.0);
        let int_deficit = (req_int - int_val).max(0.0);

        let req_warnings: Vec<String> = eval
            .warnings
            .iter()
            .filter(|w| {
                let l = w.to_ascii_lowercase();
                l.contains("do not meet")
                    || l.contains("strength requirement")
                    || l.contains("dexterity requirement")
                    || l.contains("intelligence requirement")
                    || l.contains("attribute requirement")
            })
            .cloned()
            .collect();

        total_deficit += str_deficit + dex_deficit + int_deficit;
        req_warning_count += req_warnings.len();

        per_weapon_set.insert(
            ws,
            WeaponSetAttrState {
                weapon_set: ws,
                str_val,
                dex_val,
                int_val,
                req_str,
                req_dex,
                req_int,
                str_deficit,
                dex_deficit,
                int_deficit,
                requirement_warnings: req_warnings,
            },
        );
    }

    let deficits = AttributeDeficitSnapshot {
        per_weapon_set,
        total_deficit,
        req_warning_count,
        all_requirements_met: total_deficit <= ATTR_EPS && req_warning_count == 0,
    };

    let primary_ws = if ws_evals.contains_key(&boss_spec.character.weapon_set) {
        boss_spec.character.weapon_set
    } else {
        used_ws[0]
    };
    let primary_eval = ws_evals
        .get(&primary_ws)
        .expect("primary weapon set evaluated");

    let metrics = evaluate_eval_objective(
        boss_spec,
        profile,
        floors,
        keys,
        primary_eval,
        clear_none_dps,
        has_claimed_mana,
    )?;

    Ok(EvalSnapshot { deficits, metrics })
}

fn compare_deficit_phase_candidates(
    a: &EvalSnapshot,
    a_attr: AttributeChoice,
    a_node: u32,
    b: &EvalSnapshot,
    b_attr: AttributeChoice,
    b_node: u32,
) -> Ordering {
    // 1. Lower total deficit wins.
    if (a.deficits.total_deficit - b.deficits.total_deficit).abs() > ATTR_EPS {
        return if a.deficits.total_deficit < b.deficits.total_deficit {
            Ordering::Greater
        } else {
            Ordering::Less
        };
    }
    // 2. Fewer PoB2 requirement warnings wins.
    if a.deficits.req_warning_count != b.deficits.req_warning_count {
        return b
            .deficits
            .req_warning_count
            .cmp(&a.deficits.req_warning_count);
    }
    // 3. Better objective metrics wins.
    let obj_cmp = compare_objective_metrics(&a.metrics, &b.metrics);
    if obj_cmp != Ordering::Equal {
        return obj_cmp;
    }
    // 4. Deterministic tie-break: canonical attribute order, then lowest node ID.
    attr_rank(b_attr)
        .cmp(&attr_rank(a_attr))
        .then_with(|| b_node.cmp(&a_node))
}

fn compare_surplus_phase_candidates(
    a: &ObjectiveMetrics,
    a_attr: AttributeChoice,
    a_node: u32,
    b: &ObjectiveMetrics,
    b_attr: AttributeChoice,
    b_node: u32,
) -> Ordering {
    let obj_cmp = compare_objective_metrics(a, b);
    if obj_cmp != Ordering::Equal {
        return obj_cmp;
    }
    attr_rank(b_attr)
        .cmp(&attr_rank(a_attr))
        .then_with(|| b_node.cmp(&a_node))
}

/// Lexicographic comparison of two [`ObjectiveMetrics`] snapshots:
/// 1. Lower guardrail `barrier_violation` (feasibility first!)
/// 2. Higher `boss_full_dps`
/// 3. Higher `total_ehp`
/// 4. Higher `life + energy_shield`
fn compare_objective_metrics(a: &ObjectiveMetrics, b: &ObjectiveMetrics) -> Ordering {
    let barrier_diff = b.barrier_violation - a.barrier_violation;
    if barrier_diff.abs() > METRIC_EPS {
        return if barrier_diff > 0.0 {
            Ordering::Greater
        } else {
            Ordering::Less
        };
    }

    let dps_diff = finite_delta(a.boss_full_dps, b.boss_full_dps);
    if dps_diff.abs() > METRIC_EPS {
        return if dps_diff > 0.0 {
            Ordering::Greater
        } else {
            Ordering::Less
        };
    }

    let ehp_diff = finite_delta(a.total_ehp, b.total_ehp);
    if ehp_diff.abs() > METRIC_EPS {
        return if ehp_diff > 0.0 {
            Ordering::Greater
        } else {
            Ordering::Less
        };
    }

    let pool_diff = (a.life + a.energy_shield) - (b.life + b.energy_shield);
    if pool_diff.abs() > METRIC_EPS {
        return if pool_diff > 0.0 {
            Ordering::Greater
        } else {
            Ordering::Less
        };
    }

    Ordering::Equal
}
