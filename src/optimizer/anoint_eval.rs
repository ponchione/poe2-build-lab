use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml};
use crate::copilot::MetricDelta;
use crate::guardrails::OutputKeyRegistry;
use crate::pob::{DeltaNodeAdd, DeltaOverride, DeltaResult, OutputScalar, PobSupervisor};

use super::anoint::{
    AnointCandidate, AnointMetric, AnointOptions, AnointRecommendation, AnointTierCVerification,
    apply_anoint_line_to_item_raw, parse_anoint_line,
};
use super::output_proj::{
    ANOINT_DPS_ONLY_OUTPUT_KEYS, ANOINT_FULL_OUTPUT_KEYS, check_result_count, projected_delta_opts,
    projected_eval_opts,
};

#[derive(Debug, Clone, Copy)]
pub(crate) struct AnointMetrics {
    pub(crate) full_dps: f64,
    pub(crate) combined_dps: f64,
    pub(crate) total_ehp: f64,
    pub(crate) life: f64,
    pub(crate) energy_shield: f64,
    pub(crate) phys_max_hit: f64,
    pub(crate) str_val: f64,
    pub(crate) dex_val: f64,
    pub(crate) int_val: f64,
    pub(crate) spirit: f64,
}

fn effective_combined_dps(
    keys: &OutputKeyRegistry,
    minion_outputs: Option<&BTreeMap<String, OutputScalar>>,
    opt: impl Fn(&str) -> Result<Option<f64>>,
) -> Result<f64> {
    let player_comb = opt("CombinedDPS")?.unwrap_or(0.0);
    if player_comb.abs() > 1e-9 {
        return Ok(player_comb);
    }
    let player_sum = opt("TotalDPS")?.unwrap_or(0.0) + opt("TotalDotDPS")?.unwrap_or(0.0);
    if player_sum.abs() > 1e-9 {
        return Ok(player_sum);
    }
    let Some(minion) = minion_outputs else {
        return Ok(0.0);
    };
    let get = |k: &str| {
        keys.verify_numeric_key(k)?;
        Ok::<_, anyhow::Error>(minion.get(k).and_then(OutputScalar::as_f64))
    };
    match get("CombinedDPS")? {
        Some(c) if c.abs() > 1e-9 => Ok(c),
        _ => Ok(get("TotalDPS")?.unwrap_or(0.0) + get("TotalDotDPS")?.unwrap_or(0.0)),
    }
}

fn effective_combined_dps_from_delta(keys: &OutputKeyRegistry, res: &DeltaResult) -> Result<f64> {
    effective_combined_dps(keys, res.minion_outputs.as_ref(), |k| {
        keys.optional_delta_f64(res, k)
    })
}

impl AnointMetrics {
    pub(crate) fn from_delta(keys: &OutputKeyRegistry, res: &DeltaResult) -> Result<Self> {
        let req = |k| keys.require_delta_f64(res, k);
        Ok(Self {
            full_dps: keys.optional_delta_f64(res, "FullDPS")?.unwrap_or(0.0),
            combined_dps: effective_combined_dps_from_delta(keys, res)?,
            total_ehp: req("TotalEHP")?,
            life: req("Life")?,
            energy_shield: req("EnergyShield")?,
            phys_max_hit: req("PhysicalMaximumHitTaken")?,
            str_val: req("Str")?,
            dex_val: req("Dex")?,
            int_val: req("Int")?,
            spirit: req("Spirit")?,
        })
    }
}

pub(crate) struct AnointEvalContext<'a> {
    pub(crate) existing_anoint_node_ids: &'a [u32],
    pub(crate) existing_anoint_set: &'a BTreeSet<u32>,
    pub(crate) weapon_set: u8,
    pub(crate) main_socket_group: usize,
    pub(crate) use_full_dps: bool,
    pub(crate) has_full_dps_groups: bool,
    pub(crate) opts: &'a AnointOptions,
}

pub(crate) fn evaluate_anoint_candidates(
    sup: &mut PobSupervisor,
    keys: &OutputKeyRegistry,
    candidates: &[AnointCandidate],
    ctx: &AnointEvalContext<'_>,
) -> Result<Vec<AnointRecommendation>> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }

    let make_override = |add_node: Option<u32>, skip_ehp: bool| DeltaOverride {
        add_nodes: add_node.map(|id| vec![DeltaNodeAdd::global(id)]),
        remove_nodes: (!ctx.existing_anoint_node_ids.is_empty())
            .then(|| ctx.existing_anoint_node_ids.to_vec()),
        weapon_set: Some(ctx.weapon_set),
        main_socket_group: Some(ctx.main_socket_group),
        use_full_dps: Some(ctx.use_full_dps),
        skip_ehp: Some(skip_ehp),
        ..Default::default()
    };
    let mut run = |phase: &str, nodes: &[u32], chunk_size: usize, output_keys, skip_ehp: bool| {
        let opts = projected_delta_opts(output_keys, true, false);
        let mut results = Vec::with_capacity(nodes.len() + 1);
        for (i, chunk) in nodes.chunks(chunk_size).enumerate() {
            let overrides: Vec<DeltaOverride> = (i == 0)
                .then_some(None)
                .into_iter()
                .chain(chunk.iter().copied().map(Some))
                .map(|add_node| make_override(add_node, skip_ehp))
                .collect();
            let batch = sup
                .delta_with_options(&overrides, &opts)
                .with_context(|| format!("PoB2 Tier A {phase} failed during anoint ranking"))?;
            check_result_count(&batch, &overrides, "anoint overrides")?;
            results.extend(batch);
        }
        Ok::<_, anyhow::Error>(results)
    };

    let node_ids: Vec<u32> = candidates.iter().map(|c| c.node_id).collect();
    let chunk_size = ctx.opts.chunk_size.max(1);
    let use_two_pass_dps = matches!(
        ctx.opts.metric,
        AnointMetric::FullDps | AnointMetric::CombinedDps
    ) && ctx.opts.top_n > 0
        && candidates.len() > ctx.opts.top_n;

    let (ranked, results) = if use_two_pass_dps {
        let results = run(
            "DPS pre-pass",
            &node_ids,
            chunk_size,
            ANOINT_DPS_ONLY_OUTPUT_KEYS,
            true,
        )?;
        let shortlist = shortlist_by_dps(keys, candidates, &results, ctx)?;
        let ids: Vec<u32> = shortlist.iter().map(|c| c.node_id).collect();
        let phase = "full-metric pass";
        let results = run(phase, &ids, ids.len(), ANOINT_FULL_OUTPUT_KEYS, false)?;
        (shortlist, results)
    } else {
        let phase = "delta batch";
        let results = run(phase, &node_ids, chunk_size, ANOINT_FULL_OUTPUT_KEYS, false)?;
        (candidates.iter().collect(), results)
    };
    let base_snap = AnointMetrics::from_delta(keys, &results[0])?;
    ranked
        .into_iter()
        .zip(&results[1..])
        .map(|(cand, res)| {
            let cand_snap = AnointMetrics::from_delta(keys, res)?;
            Ok(build_anoint_recommendation(cand, base_snap, cand_snap, ctx))
        })
        .collect()
}

/// The `top_n` candidates by DPS score, plus every candidate tied with the last of them.
/// `results` holds the baseline first, then one entry per candidate.
fn shortlist_by_dps<'a>(
    keys: &OutputKeyRegistry,
    candidates: &'a [AnointCandidate],
    results: &[DeltaResult],
    ctx: &AnointEvalContext<'_>,
) -> Result<Vec<&'a AnointCandidate>> {
    let dps = |res: &DeltaResult| -> Result<(f64, f64)> {
        let full = keys.optional_delta_f64(res, "FullDPS")?.unwrap_or(0.0);
        Ok((full, effective_combined_dps_from_delta(keys, res)?))
    };
    let (base_full, base_comb) = dps(&results[0])?;
    let zero_ehp = MetricDelta::compute(0.0, 0.0);
    let mut scored = Vec::with_capacity(candidates.len());
    for (cand, res) in candidates.iter().zip(&results[1..]) {
        let (full, comb) = dps(res)?;
        let fd = MetricDelta::compute(base_full, full);
        let cd = MetricDelta::compute(base_comb, comb);
        let score = compute_anoint_score(
            ctx.opts.metric,
            ctx.has_full_dps_groups,
            &fd,
            &cd,
            &zero_ehp,
        );
        scored.push((cand, score, cd.delta));
    }
    scored.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| b.2.total_cmp(&a.2))
            .then_with(|| a.0.node_id.cmp(&b.0.node_id))
    });

    let cutoff = ctx.opts.top_n.min(scored.len());
    let (_, cut_score, cut_comb) = scored[cutoff - 1];
    Ok(scored
        .into_iter()
        .enumerate()
        .take_while(|&(i, (_, score, comb))| {
            i < cutoff || ((score - cut_score).abs() <= 1e-9 && (comb - cut_comb).abs() <= 1e-9)
        })
        .map(|(_, (cand, _, _))| cand)
        .collect())
}

fn build_anoint_recommendation(
    cand: &AnointCandidate,
    base_snap: AnointMetrics,
    cand_snap: AnointMetrics,
    ctx: &AnointEvalContext<'_>,
) -> AnointRecommendation {
    let full_dps = MetricDelta::compute(base_snap.full_dps, cand_snap.full_dps);
    let combined_dps = MetricDelta::compute(base_snap.combined_dps, cand_snap.combined_dps);
    let total_ehp = MetricDelta::compute(base_snap.total_ehp, cand_snap.total_ehp);
    let score = compute_anoint_score(
        ctx.opts.metric,
        ctx.has_full_dps_groups,
        &full_dps,
        &combined_dps,
        &total_ehp,
    );
    AnointRecommendation {
        rank: 0,
        node_id: cand.node_id,
        ggg_id: cand.ggg_id.clone(),
        name: cand.name.clone(),
        is_blighted: cand.is_blighted,
        currently_anointed: ctx.existing_anoint_set.contains(&cand.node_id),
        recipe: cand.recipe.clone(),
        stats: cand.stats.clone(),
        coverage_status: cand.coverage_status,
        unparsed_lines: cand.unparsed_lines.clone(),
        partial_lines: cand.partial_lines.clone(),
        full_dps,
        combined_dps,
        total_ehp,
        life: MetricDelta::compute(base_snap.life, cand_snap.life),
        energy_shield: MetricDelta::compute(base_snap.energy_shield, cand_snap.energy_shield),
        phys_max_hit: MetricDelta::compute(base_snap.phys_max_hit, cand_snap.phys_max_hit),
        str_delta: cand_snap.str_val - base_snap.str_val,
        dex_delta: cand_snap.dex_val - base_snap.dex_val,
        int_delta: cand_snap.int_val - base_snap.int_val,
        spirit_delta: cand_snap.spirit - base_snap.spirit,
        score,
    }
}

fn compute_anoint_score(
    metric: AnointMetric,
    has_full_dps_groups: bool,
    full_dps: &MetricDelta,
    combined_dps: &MetricDelta,
    total_ehp: &MetricDelta,
) -> f64 {
    let raw = match metric {
        AnointMetric::FullDps if has_full_dps_groups && full_dps.base.abs() > 1e-9 => {
            full_dps.delta
        }
        AnointMetric::FullDps | AnointMetric::CombinedDps => combined_dps.delta,
        AnointMetric::TotalEhp => total_ehp.delta,
        AnointMetric::Balanced => {
            let dps_pct = if has_full_dps_groups {
                full_dps.pct.or(combined_dps.pct)
            } else {
                combined_dps.pct
            };
            dps_pct.unwrap_or(0.0) + total_ehp.pct.unwrap_or(0.0)
        }
    };
    if raw.is_finite() {
        raw
    } else {
        f64::NEG_INFINITY
    }
}

pub(crate) struct AnointTierCRequest<'a> {
    pub(crate) base_spec: &'a BuildSpec,
    pub(crate) milestone_ctx: &'a MilestoneContext,
    pub(crate) weapon_set: u8,
    pub(crate) main_socket_group: usize,
    pub(crate) top: &'a AnointRecommendation,
    pub(crate) unique_name: bool,
    pub(crate) restore_base_after: bool,
}

fn skipped_tier_c(top: &AnointRecommendation, note: String) -> AnointTierCVerification {
    AnointTierCVerification {
        node_id: top.node_id,
        name: top.name.clone(),
        verified: false,
        tier_a_score: Some(top.score),
        tier_c_full_dps: None,
        tier_c_combined_dps: None,
        note: Some(note),
    }
}

pub(crate) fn verify_anoint_tier_c(
    sup: &mut PobSupervisor,
    keys: &OutputKeyRegistry,
    req: &AnointTierCRequest<'_>,
) -> Result<AnointTierCVerification> {
    if !req.unique_name {
        return Ok(skipped_tier_c(
            req.top,
            "skipped Amulet text Tier C verification because multiple tree notables share this name"
                .to_string(),
        ));
    }
    let mut trial = req.base_spec.clone();
    let Some(amulet) = trial.items.iter_mut().find(|it| {
        it.slot
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("Amulet"))
    }) else {
        return Ok(skipped_tier_c(
            req.top,
            "skipped Tier C verification: no Amulet equipped in spec".to_string(),
        ));
    };
    amulet.raw = apply_anoint_line_to_item_raw(&amulet.raw, &req.top.name);
    let trial_xml = buildspec_to_xml(&trial, req.milestone_ctx)?;
    let out = match sup.load_xml(&trial_xml) {
        Ok(loaded) => {
            let is_target = |l: &str| {
                parse_anoint_line(l)
                    .is_some_and(|p| p.notable_name.eq_ignore_ascii_case(&req.top.name))
            };
            let anoint_unparsed = loaded.applied_state.coverage.items.iter().any(|ic| {
                ic.slot == "Amulet"
                    && (ic.unparsed_lines.iter().any(|l| is_target(l))
                        || ic.partial_lines.iter().any(|p| is_target(&p.line)))
            });
            let eval_out = sup.eval_with_options(
                Some(req.weapon_set),
                Some(req.main_socket_group),
                &projected_eval_opts(ANOINT_DPS_ONLY_OUTPUT_KEYS, true, false),
            )?;
            let tc_full = keys.optional_f64(&eval_out, "FullDPS")?.unwrap_or(0.0);
            let tc_comb = effective_combined_dps(keys, eval_out.minion_outputs.as_ref(), |k| {
                Ok(keys.optional_f64(&eval_out, k)?)
            })?;
            let rel = |a: f64, b: f64| (a - b).abs() / b.abs().max(1e-6);
            let verified = !anoint_unparsed
                && rel(tc_full, req.top.full_dps.candidate) < 1e-4
                && rel(tc_comb, req.top.combined_dps.candidate) < 1e-4;
            let note = if verified {
                None
            } else if anoint_unparsed {
                Some(format!(
                    "PoB2 failed to parse 'Allocates {}' on Amulet",
                    req.top.name
                ))
            } else {
                Some(format!(
                    "Tier A vs Tier C DPS mismatch for 'Allocates {}' (FullDPS: {:.2} vs {:.2}, CombinedDPS: {:.2} vs {:.2})",
                    req.top.name,
                    req.top.full_dps.candidate,
                    tc_full,
                    req.top.combined_dps.candidate,
                    tc_comb
                ))
            };
            AnointTierCVerification {
                verified,
                tier_c_full_dps: Some(tc_full),
                tier_c_combined_dps: Some(tc_comb),
                note,
                ..skipped_tier_c(req.top, String::new())
            }
        }
        Err(err) => skipped_tier_c(req.top, format!("Tier C amulet verification failed: {err}")),
    };
    if req.restore_base_after {
        let base_xml = buildspec_to_xml(req.base_spec, req.milestone_ctx)?;
        let _ = sup.ensure_loaded_xml(&base_xml);
    }
    Ok(out)
}
