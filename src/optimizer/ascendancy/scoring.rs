use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml};
use crate::guardrails::{
    GuardrailProfile, OutputKeyRegistry, SurvivabilityFloors, primary_skill_group_for_ws,
};
use crate::pob::{ConfigValue, DeltaNodeAdd, DeltaOverride, MutateOp, PobSupervisor};
use crate::tree::{AscendancyTreeInfo, EngineTreeGrants, PassiveGraph, validate_tree};

use super::super::finalize::compare_objective_with_tiebreak;
use super::super::greedy::{
    self, ObjectiveMetrics, boss_scoring_spec, measure_clear_primary_none_dps,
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

pub(super) fn score_ascendancy_candidates<'a>(
    ctx: &AscScoringContext<'_>,
    sup: &mut PobSupervisor,
    candidates: &'a [AscCandidate],
) -> Result<(Option<&'a AscCandidate>, usize)> {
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

    let mut tier_a_cands: Vec<&'a AscCandidate> = Vec::new();
    let mut tier_c_cands: Vec<&'a AscCandidate> = Vec::new();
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
        let needs_tier_c = cand.variants != *ctx.req_seed_variants
            || cand.nodes.iter().any(|&nid| {
                ctx.graph.node(nid).is_some_and(|n| {
                    n.is_multiple_choice_variant
                        || n.granted_passive_points > 0
                        || n.weapon_passive_points_granted > 0
                        || n.grants_additional_weapon_set
                        || !n.alternate_class_starts.is_empty()
                })
            });
        if needs_tier_c {
            tier_c_cands.push(cand);
        } else {
            tier_a_cands.push(cand);
        }
    }

    let mut best_cand: Option<(&'a AscCandidate, ObjectiveMetrics)> = None;
    let mut candidates_evaluated = 0usize;

    if !tier_a_cands.is_empty() {
        candidates_evaluated += score_tier_a_candidates(ctx, sup, tier_a_cands, &mut best_cand)?;
    }

    candidates_evaluated += score_tier_c_candidates(ctx, sup, tier_c_cands, &mut best_cand)?;

    Ok((best_cand.map(|(w, _)| w), candidates_evaluated))
}

fn score_tier_a_candidates<'a>(
    ctx: &AscScoringContext<'_>,
    sup: &mut PobSupervisor,
    tier_a_cands: Vec<&'a AscCandidate>,
    best_cand: &mut Option<(&'a AscCandidate, ObjectiveMetrics)>,
) -> Result<usize> {
    let boss_base = boss_scoring_spec(ctx.base_backbone_spec);
    let base_xml = buildspec_to_xml(&boss_base, ctx.milestone_ctx)
        .context("failed to render base backbone XML for Stage 1 ascendancy scoring")?;
    sup.load_xml(&base_xml)
        .context("failed to load base backbone into PoB2 for Stage 1 ascendancy scoring")?;

    let primary_ws = boss_base.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(&boss_base, primary_ws);
    let clear_info = greedy::find_clear_primary_group(&boss_base);

    let overrides: Vec<DeltaOverride> = tier_a_cands
        .iter()
        .map(|c| {
            let added: Vec<DeltaNodeAdd> = c
                .nodes
                .iter()
                .copied()
                .filter(|nid| !ctx.req_asc_set.contains(nid))
                .map(DeltaNodeAdd::global)
                .collect();
            DeltaOverride {
                add_nodes: if added.is_empty() { None } else { Some(added) },
                weapon_set: Some(primary_ws),
                main_socket_group: Some(primary_group),
                use_full_dps: Some(true),
                ..Default::default()
            }
        })
        .collect();

    let results = sup
        .delta(&overrides)
        .context("Stage 1 ascendancy Tier A delta batch failed")?;

    let clear_dps_per_cand: Vec<Option<f64>> = if boss_base.objective.clear_dps_floor > 0.0
        && let Some((clear_group, clear_ws)) = clear_info
    {
        let clear_overrides: Vec<DeltaOverride> = tier_a_cands
            .iter()
            .map(|c| {
                let added: Vec<DeltaNodeAdd> = c
                    .nodes
                    .iter()
                    .copied()
                    .filter(|nid| !ctx.req_asc_set.contains(nid))
                    .map(DeltaNodeAdd::global)
                    .collect();
                DeltaOverride {
                    add_nodes: if added.is_empty() { None } else { Some(added) },
                    weapon_set: Some(clear_ws),
                    main_socket_group: Some(clear_group),
                    use_full_dps: Some(false),
                    skip_ehp: Some(true),
                    ..Default::default()
                }
            })
            .collect();
        let restore_needed = !ctx.milestone_ctx.enemy_is_boss.eq_ignore_ascii_case("None");
        if restore_needed {
            sup.mutate(MutateOp::SetConfig {
                name: "enemyIsBoss".to_string(),
                value: Some(ConfigValue::String("None".to_string())),
            })
            .context("failed to set enemyIsBoss='None' for Stage 1 Tier A clear scoring")?;
        }
        let clear_res = sup.delta(&clear_overrides);
        let restore_res = if restore_needed {
            sup.mutate(MutateOp::SetConfig {
                name: "enemyIsBoss".to_string(),
                value: Some(ConfigValue::String(ctx.milestone_ctx.enemy_is_boss.clone())),
            })
            .map(|_| ())
        } else {
            Ok(())
        };
        let clear_results =
            clear_res.context("Stage 1 ascendancy Tier A clear_primary batch failed")?;
        restore_res.context("failed to restore enemyIsBoss after Stage 1 Tier A clear scoring")?;
        let mut vals = Vec::with_capacity(clear_results.len());
        for cr in &clear_results {
            vals.push(Some(greedy::delta_combined_or_minion_dps(ctx.keys, cr)?));
        }
        vals
    } else {
        vec![None; tier_a_cands.len()]
    };

    let mut evaluated = 0usize;
    for ((cand, res), clear_est) in tier_a_cands
        .into_iter()
        .zip(results.iter())
        .zip(clear_dps_per_cand)
    {
        evaluated += 1;
        let metrics = greedy::evaluate_delta_objective(
            &boss_base,
            ctx.guardrail_profile,
            ctx.floors,
            ctx.keys,
            res,
            clear_est,
            ctx.has_claimed_mana,
        )?;
        update_best_asc_candidate(best_cand, cand, metrics);
    }

    Ok(evaluated)
}

fn score_tier_c_candidates<'a>(
    ctx: &AscScoringContext<'_>,
    sup: &mut PobSupervisor,
    tier_c_cands: Vec<&'a AscCandidate>,
    best_cand: &mut Option<(&'a AscCandidate, ObjectiveMetrics)>,
) -> Result<usize> {
    let mut evaluated = 0usize;
    for cand in tier_c_cands {
        let mut trial = ctx.base_backbone_spec.clone();
        apply_ascendancy_candidate_to_spec(ctx.graph, ctx.asc_info, &mut trial, cand);
        let grants =
            EngineTreeGrants::infer_from_tree_with_strict(ctx.graph, &trial, ctx.strict_ws_pool);
        if !validate_tree(ctx.graph, &trial, ctx.milestone_ctx, &grants).legal {
            continue;
        }
        let boss_trial = boss_scoring_spec(&trial);
        let xml = buildspec_to_xml(&boss_trial, ctx.milestone_ctx)?;
        if sup.load_xml(&xml).is_err() {
            continue;
        }
        evaluated += 1;
        let primary_ws = boss_trial.character.weapon_set.clamp(1, 3);
        let primary_group = primary_skill_group_for_ws(&boss_trial, primary_ws);
        let eval_out = sup.eval(Some(primary_ws), Some(primary_group))?;
        let clear_none = if boss_trial.objective.clear_dps_floor > 0.0 {
            measure_clear_primary_none_dps(sup, &boss_trial, ctx.milestone_ctx, ctx.keys)?
                .map(|(n, _)| n)
        } else {
            None
        };
        let metrics = greedy::evaluate_eval_objective(
            &boss_trial,
            ctx.guardrail_profile,
            ctx.floors,
            ctx.keys,
            &eval_out,
            clear_none,
            ctx.has_claimed_mana,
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
