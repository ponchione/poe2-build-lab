use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml};
use crate::guardrails::{
    GuardrailProfile, OutputKeyRegistry, SurvivabilityFloors, primary_skill_group_for_ws,
};
use crate::pob::{DeltaNodeAdd, DeltaOverride, PobSupervisor};
use crate::tree::{
    AscendancyTreeInfo, EngineTreeGrants, PassiveGraph, PassiveNode, validate_tree_inferred,
};

use super::super::finalize::compare_objective_with_tiebreak;
use super::super::greedy::{
    self, ObjectiveMetrics, boss_scoring_spec, measure_clear_primary_none_dps_opt,
};
use super::super::output_proj::{
    objective_delta_opts, objective_eval_opts, validate_objective_keys,
};
use super::{AscCandidate, apply_ascendancy_candidate_to_spec};

pub(super) struct AscScoringContext<'a> {
    pub graph: &'a PassiveGraph,
    pub asc_info: &'a AscendancyTreeInfo,
    pub base_backbone_spec: &'a BuildSpec,
    pub milestone_ctx: &'a MilestoneContext,
    pub guardrail_profile: &'a GuardrailProfile,
    pub floors: &'a SurvivabilityFloors,
    pub keys: &'a OutputKeyRegistry,
    pub req_asc_set: &'a BTreeSet<u32>,
    pub req_seed_variants: &'a BTreeMap<u32, u32>,
    pub has_claimed_mana: bool,
    pub strict_ws_pool: bool,
}

const UNFURLED_FINGER_NODE_ID: u32 = 34785;
const PROSPEROS_BLADE_NODE_ID: u32 = 1053;
const CRYSTALLINE_PHYLACTERY_NODE_ID: u32 = 17788;
const SMITHS_MASTERWORK_NODE_ID: u32 = 9988;

fn is_tier_c_asc_node(n: &PassiveNode) -> bool {
    n.is_multiple_choice_variant
        || n.granted_passive_points > 0
        || n.weapon_passive_points_granted > 0
        || n.grants_additional_weapon_set
        || !n.alternate_class_starts.is_empty()
        || matches!(
            n.skill_id,
            UNFURLED_FINGER_NODE_ID
                | PROSPEROS_BLADE_NODE_ID
                | CRYSTALLINE_PHYLACTERY_NODE_ID
                | SMITHS_MASTERWORK_NODE_ID
        )
}

pub(super) fn score_ascendancy_candidates<'a>(
    ctx: &AscScoringContext<'_>,
    sup: &mut PobSupervisor,
    candidates: &'a [AscCandidate],
) -> Result<(Option<&'a AscCandidate>, usize)> {
    validate_objective_keys(ctx.keys)?;
    let has_claimed_life =
        greedy::spec_has_claimed_life_sustain(ctx.base_backbone_spec, ctx.guardrail_profile);
    let base_grants = EngineTreeGrants::infer_from_tree_with_strict(
        ctx.graph,
        ctx.base_backbone_spec,
        ctx.strict_ws_pool,
    );
    let needs_additional_ws_for_items = ctx.base_backbone_spec.items.iter().any(|it| {
        matches!(
            it.slot.as_deref(),
            Some("Weapon 1 Set 3" | "Weapon 2 Set 3")
        )
    });
    let needs_ring3 = ctx
        .base_backbone_spec
        .items
        .iter()
        .any(|it| it.slot.as_deref() == Some("Ring 3"));
    let needs_prospero_coin = ctx.base_backbone_spec.items.iter().any(|it| {
        matches!(
            it.slot.as_deref(),
            Some("Prospero's Coin 1" | "Prospero's Coin 2")
        )
    });
    let needs_phylactery_jewel = ctx
        .base_backbone_spec
        .tree
        .jewels
        .contains_key(&CRYSTALLINE_PHYLACTERY_NODE_ID);
    let has_non_normal_body_armour = ctx.base_backbone_spec.items.iter().any(|it| {
        it.slot.as_deref() == Some("Body Armour")
            && !it
                .raw
                .lines()
                .any(|l| l.trim().eq_ignore_ascii_case("rarity: normal"))
    });

    type TierCGroupKey = (BTreeMap<u32, u32>, Vec<u32>);

    let mut tier_a_cands: Vec<&'a AscCandidate> = Vec::new();
    let mut tier_c_groups: BTreeMap<TierCGroupKey, Vec<&'a AscCandidate>> = BTreeMap::new();

    for cand in candidates {
        if needs_additional_ws_for_items
            && !base_grants.additional_weapon_set
            && !cand.nodes.iter().any(|&nid| {
                ctx.graph
                    .node(nid)
                    .is_some_and(|n| n.grants_additional_weapon_set)
            })
        {
            continue;
        }
        if needs_ring3 && !cand.nodes.contains(&UNFURLED_FINGER_NODE_ID) {
            continue;
        }
        if needs_prospero_coin && !cand.nodes.contains(&PROSPEROS_BLADE_NODE_ID) {
            continue;
        }
        if needs_phylactery_jewel && !cand.nodes.contains(&CRYSTALLINE_PHYLACTERY_NODE_ID) {
            continue;
        }
        if has_non_normal_body_armour && cand.nodes.contains(&SMITHS_MASTERWORK_NODE_ID) {
            continue;
        }
        let mut extra_tier_c_nodes: Vec<u32> = cand
            .nodes
            .iter()
            .copied()
            .filter(|nid| {
                !ctx.req_asc_set.contains(nid)
                    && ctx.graph.node(*nid).is_some_and(is_tier_c_asc_node)
            })
            .collect();
        extra_tier_c_nodes.sort_unstable();
        let needs_tier_c =
            cand.variants != *ctx.req_seed_variants || !extra_tier_c_nodes.is_empty();
        if needs_tier_c {
            tier_c_groups
                .entry((cand.variants.clone(), extra_tier_c_nodes))
                .or_default()
                .push(cand);
        } else {
            tier_a_cands.push(cand);
        }
    }

    let mut best_cand: Option<(&'a AscCandidate, ObjectiveMetrics)> = None;
    let mut candidates_evaluated = 0usize;

    if !tier_a_cands.is_empty() {
        candidates_evaluated += score_candidates_against_base(
            ctx,
            sup,
            ctx.base_backbone_spec,
            ctx.req_asc_set,
            tier_a_cands,
            has_claimed_life,
            &mut best_cand,
        )?;
    }

    for ((variants, _), group_cands) in tier_c_groups {
        let legal_cands: Vec<&'a AscCandidate> = group_cands
            .into_iter()
            .filter(|cand| {
                let mut trial = ctx.base_backbone_spec.clone();
                apply_ascendancy_candidate_to_spec(ctx.graph, ctx.asc_info, &mut trial, cand);
                validate_tree_inferred(ctx.graph, &trial, ctx.milestone_ctx, ctx.strict_ws_pool)
                    .1
                    .legal
            })
            .collect();
        if legal_cands.is_empty() {
            continue;
        }
        if legal_cands.len() >= 2
            && let Some((base_spec, base_asc_set)) =
                build_tier_c_group_base(ctx, &variants, &legal_cands)
        {
            let boss_base = boss_scoring_spec(&base_spec);
            let xml = buildspec_to_xml(&boss_base, ctx.milestone_ctx)?;
            if sup.ensure_loaded_xml(&xml).is_ok() {
                candidates_evaluated += score_batch_on_loaded_base(
                    ctx,
                    sup,
                    &boss_base,
                    &base_asc_set,
                    legal_cands,
                    has_claimed_life,
                    &mut best_cand,
                )?;
                continue;
            }
        }
        candidates_evaluated +=
            score_tier_c_individuals(ctx, sup, legal_cands, has_claimed_life, &mut best_cand)?;
    }

    Ok((best_cand.map(|(w, _)| w), candidates_evaluated))
}

fn build_tier_c_group_base(
    ctx: &AscScoringContext<'_>,
    variants: &BTreeMap<u32, u32>,
    cands: &[&AscCandidate],
) -> Option<(BuildSpec, BTreeSet<u32>)> {
    let mut common: BTreeSet<u32> = cands[0].nodes.iter().copied().collect();
    for cand in &cands[1..] {
        let s: BTreeSet<u32> = cand.nodes.iter().copied().collect();
        common.retain(|id| s.contains(id));
    }
    let base_cand = AscCandidate {
        nodes: common.iter().copied().collect(),
        variants: variants.clone(),
        points_used: 0,
    };
    let mut base_spec = ctx.base_backbone_spec.clone();
    apply_ascendancy_candidate_to_spec(ctx.graph, ctx.asc_info, &mut base_spec, &base_cand);
    if validate_tree_inferred(ctx.graph, &base_spec, ctx.milestone_ctx, ctx.strict_ws_pool)
        .1
        .legal
    {
        Some((base_spec, common))
    } else {
        None
    }
}

fn score_candidates_against_base<'a>(
    ctx: &AscScoringContext<'_>,
    sup: &mut PobSupervisor,
    base_spec: &BuildSpec,
    base_asc_set: &BTreeSet<u32>,
    cands: Vec<&'a AscCandidate>,
    has_claimed_life: bool,
    best_cand: &mut Option<(&'a AscCandidate, ObjectiveMetrics)>,
) -> Result<usize> {
    let boss_base = boss_scoring_spec(base_spec);
    let base_xml = buildspec_to_xml(&boss_base, ctx.milestone_ctx)
        .context("failed to render base backbone XML for Stage 1 ascendancy scoring")?;
    sup.ensure_loaded_xml(&base_xml)
        .context("failed to load base backbone into PoB2 for Stage 1 ascendancy scoring")?;
    score_batch_on_loaded_base(
        ctx,
        sup,
        &boss_base,
        base_asc_set,
        cands,
        has_claimed_life,
        best_cand,
    )
}

fn score_batch_on_loaded_base<'a>(
    ctx: &AscScoringContext<'_>,
    sup: &mut PobSupervisor,
    boss_base: &BuildSpec,
    base_asc_set: &BTreeSet<u32>,
    cands: Vec<&'a AscCandidate>,
    has_claimed_life: bool,
    best_cand: &mut Option<(&'a AscCandidate, ObjectiveMetrics)>,
) -> Result<usize> {
    let primary_ws = boss_base.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(boss_base, primary_ws);
    let clear_info = if boss_base.objective.clear_dps_floor > 0.0 {
        greedy::find_clear_primary_group(boss_base)
    } else {
        None
    };
    let use_none_override = !ctx.milestone_ctx.enemy_is_boss.eq_ignore_ascii_case("None");

    let n = cands.len();
    let mut overrides: Vec<DeltaOverride> =
        Vec::with_capacity(if clear_info.is_some() { n * 2 } else { n });

    for c in &cands {
        let added: Vec<DeltaNodeAdd> = c
            .nodes
            .iter()
            .copied()
            .filter(|nid| !base_asc_set.contains(nid))
            .map(DeltaNodeAdd::global)
            .collect();
        overrides.push(DeltaOverride {
            add_nodes: if added.is_empty() { None } else { Some(added) },
            weapon_set: Some(primary_ws),
            main_socket_group: Some(primary_group),
            use_full_dps: Some(true),
            ..Default::default()
        });
    }

    if let Some((clear_group, clear_ws)) = clear_info {
        for i in 0..n {
            overrides.push(DeltaOverride {
                add_nodes: overrides[i].add_nodes.clone(),
                weapon_set: Some(clear_ws),
                main_socket_group: Some(clear_group),
                use_full_dps: Some(false),
                skip_ehp: Some(true),
                enemy_is_boss: if use_none_override {
                    Some("None".to_string())
                } else {
                    None
                },
                ..Default::default()
            });
        }
    }

    let results = sup
        .delta_with_options(&overrides, &objective_delta_opts(true, false))
        .context("Stage 1 ascendancy Tier A delta batch failed")?;
    let (main_results, clear_results) = results.split_at(n);

    let mut evaluated = 0usize;
    for (idx, cand) in cands.into_iter().enumerate() {
        evaluated += 1;
        let clear_est = if clear_info.is_some() {
            Some(greedy::delta_combined_or_minion_dps(
                ctx.keys,
                &clear_results[idx],
            )?)
        } else {
            None
        };
        let res = &main_results[idx];
        let metrics = greedy::evaluate_outputs_objective_fast(
            boss_base,
            ctx.guardrail_profile,
            ctx.floors,
            ctx.keys,
            greedy::ObjectiveOutputs {
                outputs: &res.outputs,
                non_finite: &res.non_finite_outputs,
                minion_outputs: res.minion_outputs.as_ref(),
            },
            greedy::ObjectiveFlags {
                clear_primary_dps_none: clear_est,
                has_claimed_mana_sustain: ctx.has_claimed_mana,
                has_claimed_life_sustain: has_claimed_life,
                keys_validated: true,
            },
        )?;
        update_best_asc_candidate(best_cand, cand, metrics);
    }

    Ok(evaluated)
}

fn score_tier_c_individuals<'a>(
    ctx: &AscScoringContext<'_>,
    sup: &mut PobSupervisor,
    tier_c_cands: Vec<&'a AscCandidate>,
    has_claimed_life: bool,
    best_cand: &mut Option<(&'a AscCandidate, ObjectiveMetrics)>,
) -> Result<usize> {
    let mut evaluated = 0usize;
    let eval_opts = objective_eval_opts(false, true);
    for cand in tier_c_cands {
        let mut trial = ctx.base_backbone_spec.clone();
        apply_ascendancy_candidate_to_spec(ctx.graph, ctx.asc_info, &mut trial, cand);
        let boss_trial = boss_scoring_spec(&trial);
        let xml = buildspec_to_xml(&boss_trial, ctx.milestone_ctx)?;
        if sup.ensure_loaded_xml(&xml).is_err() {
            continue;
        }
        evaluated += 1;
        let primary_ws = boss_trial.character.weapon_set.clamp(1, 3);
        let primary_group = primary_skill_group_for_ws(&boss_trial, primary_ws);
        let eval_out = sup.eval_with_options(Some(primary_ws), Some(primary_group), &eval_opts)?;
        let clear_none = if boss_trial.objective.clear_dps_floor > 0.0 {
            measure_clear_primary_none_dps_opt(
                sup,
                &boss_trial,
                ctx.milestone_ctx,
                ctx.keys,
                false,
                Some(&eval_out),
            )?
            .map(|(n, _)| n)
        } else {
            None
        };
        let metrics = greedy::evaluate_outputs_objective_fast(
            &boss_trial,
            ctx.guardrail_profile,
            ctx.floors,
            ctx.keys,
            greedy::ObjectiveOutputs {
                outputs: &eval_out.outputs,
                non_finite: &eval_out.non_finite_outputs,
                minion_outputs: eval_out.minion_outputs.as_ref(),
            },
            greedy::ObjectiveFlags {
                clear_primary_dps_none: clear_none,
                has_claimed_mana_sustain: ctx.has_claimed_mana,
                has_claimed_life_sustain: has_claimed_life,
                keys_validated: true,
            },
        )?;
        update_best_asc_candidate(best_cand, cand, metrics);
    }
    Ok(evaluated)
}

fn update_best_asc_candidate<'a>(
    best: &mut Option<(&'a AscCandidate, ObjectiveMetrics)>,
    cand: &'a AscCandidate,
    metrics: ObjectiveMetrics,
) {
    let better = match best {
        None => true,
        Some((prev_cand, prev_m)) => {
            compare_objective_with_tiebreak(&metrics, &cand.nodes, prev_m, &prev_cand.nodes)
                == Ordering::Greater
        }
    };
    if better {
        *best = Some((cand, metrics));
    }
}
