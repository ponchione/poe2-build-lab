use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};

use crate::buildspec::{BuildSpec, buildspec_to_xml};
use crate::guardrails::primary_skill_group_for_ws;
use crate::pob::{DeltaNodeAdd, DeltaOverride, PobSupervisor};
use crate::tree::{
    AscendancyTreeInfo, EngineTreeGrants, PassiveGraph, PassiveNode, validate_tree_inferred,
};

use super::super::finalize::compare_objective_with_tiebreak;
use super::super::greedy::{
    self, BossViewContext, ObjectiveMetrics, ObjectiveOutputs, boss_scoring_spec,
    eval_loaded_boss_view,
};
use super::super::output_proj::{objective_delta_opts, validate_objective_keys};
use super::{AscCandidate, apply_ascendancy_candidate_to_spec};

pub(super) struct AscScoringContext<'a> {
    pub graph: &'a PassiveGraph,
    pub asc_info: &'a AscendancyTreeInfo,
    pub base_backbone_spec: &'a BuildSpec,
    pub boss_ctx: BossViewContext<'a>,
    pub req_asc_set: &'a BTreeSet<u32>,
    pub req_seed_variants: &'a BTreeMap<u32, u32>,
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
    validate_objective_keys(ctx.boss_ctx.scoring.keys)?;
    let base_grants = EngineTreeGrants::infer_from_tree_with_strict(
        ctx.graph,
        ctx.base_backbone_spec,
        ctx.strict_ws_pool,
    );
    let uses_slot = |slots: &[&str]| {
        ctx.base_backbone_spec
            .items
            .iter()
            .any(|it| it.slot.as_deref().is_some_and(|slot| slots.contains(&slot)))
    };
    let needs_additional_ws_for_items = uses_slot(&["Weapon 1 Set 3", "Weapon 2 Set 3"]);
    let needs_ring3 = uses_slot(&["Ring 3"]);
    let needs_prospero_coin = uses_slot(&["Prospero's Coin 1", "Prospero's Coin 2"]);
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
        let boss_base = boss_scoring_spec(ctx.base_backbone_spec);
        let base_xml = buildspec_to_xml(&boss_base, ctx.boss_ctx.milestone_ctx)
            .context("failed to render base backbone XML for Stage 1 ascendancy scoring")?;
        sup.ensure_loaded_xml(&base_xml)
            .context("failed to load base backbone into PoB2 for Stage 1 ascendancy scoring")?;
        candidates_evaluated += score_batch_on_loaded_base(
            ctx,
            sup,
            &boss_base,
            ctx.req_asc_set,
            tier_a_cands,
            &mut best_cand,
        )?;
    }

    for ((variants, _), group_cands) in tier_c_groups {
        let legal_cands: Vec<&'a AscCandidate> = group_cands
            .into_iter()
            .filter(|cand| {
                let mut trial = ctx.base_backbone_spec.clone();
                apply_ascendancy_candidate_to_spec(ctx.graph, ctx.asc_info, &mut trial, cand);
                validate_tree_inferred(
                    ctx.graph,
                    &trial,
                    ctx.boss_ctx.milestone_ctx,
                    ctx.strict_ws_pool,
                )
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
            let xml = buildspec_to_xml(&boss_base, ctx.boss_ctx.milestone_ctx)?;
            if sup.ensure_loaded_xml(&xml).is_ok() {
                candidates_evaluated += score_batch_on_loaded_base(
                    ctx,
                    sup,
                    &boss_base,
                    &base_asc_set,
                    legal_cands,
                    &mut best_cand,
                )?;
                continue;
            }
        }
        candidates_evaluated += score_tier_c_individuals(ctx, sup, legal_cands, &mut best_cand)?;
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
    let (_, validation) = validate_tree_inferred(
        ctx.graph,
        &base_spec,
        ctx.boss_ctx.milestone_ctx,
        ctx.strict_ws_pool,
    );
    validation.legal.then_some((base_spec, common))
}

fn score_batch_on_loaded_base<'a>(
    ctx: &AscScoringContext<'_>,
    sup: &mut PobSupervisor,
    boss_base: &BuildSpec,
    base_asc_set: &BTreeSet<u32>,
    cands: Vec<&'a AscCandidate>,
    best_cand: &mut Option<(&'a AscCandidate, ObjectiveMetrics)>,
) -> Result<usize> {
    let primary_ws = boss_base.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(boss_base, primary_ws);
    let clear_info = if boss_base.objective.clear_dps_floor > 0.0 {
        greedy::find_clear_primary_group(boss_base)
    } else {
        None
    };
    let clear_enemy = greedy::none_boss_override(ctx.boss_ctx.milestone_ctx);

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

    if let Some(clear) = clear_info {
        for i in 0..n {
            overrides.push(DeltaOverride {
                add_nodes: overrides[i].add_nodes.clone(),
                ..greedy::clear_dps_override(clear, clear_enemy)
            });
        }
    }

    let results = sup
        .delta_with_options(&overrides, &objective_delta_opts(true, false))
        .context("Stage 1 ascendancy Tier A delta batch failed")?;
    let (main_results, clear_results) = results.split_at(n);

    for (idx, cand) in cands.into_iter().enumerate() {
        let clear_est = if clear_info.is_some() {
            Some(greedy::delta_combined_or_minion_dps(
                ctx.boss_ctx.scoring.keys,
                &clear_results[idx],
            )?)
        } else {
            None
        };
        let metrics = greedy::evaluate_outputs_objective_fast(
            &ctx.boss_ctx.scoring,
            boss_base,
            ObjectiveOutputs::from_delta(&main_results[idx]),
            clear_est,
        )?;
        update_best_asc_candidate(best_cand, cand, metrics);
    }

    Ok(n)
}

fn score_tier_c_individuals<'a>(
    ctx: &AscScoringContext<'_>,
    sup: &mut PobSupervisor,
    tier_c_cands: Vec<&'a AscCandidate>,
    best_cand: &mut Option<(&'a AscCandidate, ObjectiveMetrics)>,
) -> Result<usize> {
    let mut evaluated = 0usize;
    for cand in tier_c_cands {
        let mut trial = ctx.base_backbone_spec.clone();
        apply_ascendancy_candidate_to_spec(ctx.graph, ctx.asc_info, &mut trial, cand);
        let boss_trial = boss_scoring_spec(&trial);
        let xml = buildspec_to_xml(&boss_trial, ctx.boss_ctx.milestone_ctx)?;
        if sup.ensure_loaded_xml(&xml).is_err() {
            continue;
        }
        evaluated += 1;
        let metrics = eval_loaded_boss_view(sup, &boss_trial, &ctx.boss_ctx)?.0;
        update_best_asc_candidate(best_cand, cand, metrics);
    }
    Ok(evaluated)
}

fn update_best_asc_candidate<'a>(
    best: &mut Option<(&'a AscCandidate, ObjectiveMetrics)>,
    cand: &'a AscCandidate,
    metrics: ObjectiveMetrics,
) {
    let better = best.as_ref().is_none_or(|(prev_cand, prev_m)| {
        compare_objective_with_tiebreak(&metrics, &cand.nodes, prev_m, &prev_cand.nodes)
            == Ordering::Greater
    });
    if better {
        *best = Some((cand, metrics));
    }
}
