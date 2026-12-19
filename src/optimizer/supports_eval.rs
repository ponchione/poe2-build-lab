use std::collections::BTreeMap;

use anyhow::Result;

use crate::copilot::MetricDelta;
use crate::db::CoverageOverallStatus;
use crate::guardrails::OutputKeyRegistry;
use crate::pob::{
    DeltaOverride, DeltaRequestOptions, DeltaResult, DeltaSwapGem, EvalOutput, OutputScalar,
    PobSupervisor,
};

use super::supports::{SupportCandidate, SupportEvaluation, SupportRankMetric, SupportRankOptions};

#[derive(Debug, Clone, Copy)]
pub(crate) struct SupportMetrics {
    pub(crate) full_dps: f64,
    pub(crate) combined_dps: f64,
    pub(crate) total_dps: f64,
    pub(crate) total_dot_dps: f64,
    pub(crate) spirit: f64,
    pub(crate) spirit_unreserved: f64,
    pub(crate) mana_cost: f64,
    pub(crate) mana_per_second_cost: f64,
    pub(crate) mana_unreserved: f64,
    pub(crate) life_cost: f64,
    pub(crate) life_per_second_cost: f64,
    pub(crate) es_per_second_cost: f64,
    pub(crate) str_val: f64,
    pub(crate) dex_val: f64,
    pub(crate) int_val: f64,
    pub(crate) req_str: f64,
    pub(crate) req_dex: f64,
    pub(crate) req_int: f64,
}

impl SupportMetrics {
    pub(crate) fn from_eval(keys: &OutputKeyRegistry, eval: &EvalOutput) -> Result<Self> {
        Self::from_readers(
            keys,
            eval.minion_outputs.as_ref(),
            |k| Ok(keys.optional_f64(eval, k)?),
            |k| Ok(keys.require_f64(eval, k)?),
            |p, fb| Ok(keys.require_f64_with_fallback(eval, p, fb)?),
        )
    }

    pub(crate) fn from_delta(keys: &OutputKeyRegistry, delta: &DeltaResult) -> Result<Self> {
        Self::from_readers(
            keys,
            delta.minion_outputs.as_ref(),
            |k| keys.optional_delta_f64(delta, k),
            |k| keys.require_delta_f64(delta, k),
            |p, fb| keys.require_delta_f64_with_fallback(delta, p, fb),
        )
    }

    fn from_readers(
        keys: &OutputKeyRegistry,
        minion_outputs: Option<&BTreeMap<String, OutputScalar>>,
        opt: impl Fn(&str) -> Result<Option<f64>>,
        req: impl Fn(&str) -> Result<f64>,
        req_fb: impl Fn(&str, &str) -> Result<f64>,
    ) -> Result<Self> {
        let player_combined = opt("CombinedDPS")?.unwrap_or(0.0);
        let player_total = opt("TotalDPS")?.unwrap_or(0.0);
        let player_dot = opt("TotalDotDPS")?.unwrap_or(0.0);

        let (combined_dps, total_dps, total_dot_dps) = if player_combined.abs() <= 1e-9
            && player_total.abs() <= 1e-9
            && player_dot.abs() <= 1e-9
            && let Some(minion) = minion_outputs
        {
            let m_total = minion_optional_f64(keys, minion, "TotalDPS")?.unwrap_or(0.0);
            let m_dot = minion_optional_f64(keys, minion, "TotalDotDPS")?.unwrap_or(0.0);
            let m_combined =
                minion_optional_f64(keys, minion, "CombinedDPS")?.unwrap_or(m_total + m_dot);
            (m_combined, m_total, m_dot)
        } else {
            (player_combined, player_total, player_dot)
        };

        Ok(Self {
            full_dps: opt("FullDPS")?.unwrap_or(0.0),
            combined_dps,
            total_dps,
            total_dot_dps,
            spirit: req("Spirit")?,
            spirit_unreserved: req("SpiritUnreserved")?,
            mana_cost: opt("ManaCost")?.unwrap_or(0.0),
            mana_per_second_cost: opt("ManaPerSecondCost")?.unwrap_or(0.0),
            mana_unreserved: req("ManaUnreserved")?,
            life_cost: opt("LifeCost")?.unwrap_or(0.0),
            life_per_second_cost: opt("LifePerSecondCost")?.unwrap_or(0.0),
            es_per_second_cost: opt("ESPerSecondCost")?.unwrap_or(0.0),
            str_val: req("Str")?,
            dex_val: req("Dex")?,
            int_val: req("Int")?,
            req_str: req_fb("ReqStr", "ReqStrString")?,
            req_dex: req_fb("ReqDex", "ReqDexString")?,
            req_int: req_fb("ReqInt", "ReqIntString")?,
        })
    }
}

pub(crate) struct SupportEvalContext<'a> {
    pub(crate) base_snap: SupportMetrics,
    pub(crate) weapon_set: u8,
    pub(crate) target_gem_index: usize,
    pub(crate) needs_full_dps: bool,
    pub(crate) opts: &'a SupportRankOptions,
    pub(crate) delta_opts: &'a DeltaRequestOptions<'a>,
}

pub(crate) fn evaluate_support_candidates_two_pass(
    sup: &mut PobSupervisor,
    keys: &OutputKeyRegistry,
    candidates: &[SupportCandidate],
    ctx: &SupportEvalContext<'_>,
    use_two_pass_full_dps: bool,
) -> Result<(Vec<SupportEvaluation>, Vec<String>, usize)> {
    let pass1_ctx = SupportEvalContext {
        needs_full_dps: ctx.needs_full_dps && !use_two_pass_full_dps,
        ..*ctx
    };
    let (mut rankings, mut skipped_errors) =
        evaluate_support_candidates_batched(sup, keys, candidates, &pass1_ctx)?;
    let evaluated_count = rankings.len();
    let sort_rankings = |items: &mut Vec<SupportEvaluation>| {
        items.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| b.full_dps.delta.total_cmp(&a.full_dps.delta))
                .then_with(|| a.spirit_cost_delta.total_cmp(&b.spirit_cost_delta))
                .then_with(|| a.gem_id.cmp(&b.gem_id))
        });
    };
    sort_rankings(&mut rankings);

    if use_two_pass_full_dps && !rankings.is_empty() {
        let shortlist_len = (ctx.opts.top_n + 6).min(rankings.len());
        let shortlist_ids: std::collections::HashSet<(&str, Option<&str>)> = rankings
            .iter()
            .take(shortlist_len)
            .map(|r| (r.gem_id.as_str(), r.variant_id.as_deref()))
            .collect();
        let shortlist_cands: Vec<_> = candidates
            .iter()
            .filter(|c| shortlist_ids.contains(&(c.gem_id.as_str(), c.variant_id.as_deref())))
            .cloned()
            .collect();
        if !shortlist_cands.is_empty() {
            let full_ctx = SupportEvalContext {
                needs_full_dps: true,
                ..*ctx
            };
            let (mut full_rankings, extra_errs) =
                evaluate_support_candidates_batched(sup, keys, &shortlist_cands, &full_ctx)?;
            skipped_errors.extend(extra_errs);
            sort_rankings(&mut full_rankings);
            rankings = full_rankings;
        }
    }
    Ok((rankings, skipped_errors, evaluated_count))
}

pub(crate) fn evaluate_support_candidates_batched(
    sup: &mut PobSupervisor,
    keys: &OutputKeyRegistry,
    candidates: &[SupportCandidate],
    ctx: &SupportEvalContext<'_>,
) -> Result<(Vec<SupportEvaluation>, Vec<String>)> {
    let build_override = |cand: &SupportCandidate| -> DeltaOverride {
        let max_level = cand.natural_max_level.max(1);
        let level = ctx
            .opts
            .level
            .map(|l| if l == 0 { 0 } else { l.min(max_level) })
            .unwrap_or(max_level);
        DeltaOverride {
            weapon_set: Some(ctx.weapon_set),
            main_socket_group: Some(ctx.opts.group_index),
            use_full_dps: Some(ctx.needs_full_dps),
            skip_ehp: Some(true),
            swap_gem: Some(DeltaSwapGem {
                group_index: ctx.opts.group_index,
                gem_index: ctx.target_gem_index,
                gem_id: Some(cand.gem_id.clone()),
                variant_id: cand.variant_id.clone(),
                level: Some(level),
                quality: Some(ctx.opts.quality),
                enabled: Some(true),
            }),
            include_swap_gem_coverage: Some(true),
            ..Default::default()
        }
    };

    let mut rankings: Vec<SupportEvaluation> = Vec::with_capacity(candidates.len());
    let mut skipped_errors: Vec<String> = Vec::new();
    const SUPPORT_DELTA_CHUNK: usize = 128;

    for chunk in candidates.chunks(SUPPORT_DELTA_CHUNK) {
        let overrides: Vec<DeltaOverride> = chunk.iter().map(build_override).collect();
        let batch_pairs: Vec<(&SupportCandidate, std::result::Result<DeltaResult, String>)> =
            match sup.delta_with_options(&overrides, ctx.delta_opts) {
                Ok(results) if results.len() == chunk.len() => {
                    chunk.iter().zip(results).map(|(c, r)| (c, Ok(r))).collect()
                }
                _ => {
                    let mut single_pairs = Vec::with_capacity(chunk.len());
                    for (cand, ov) in chunk.iter().zip(overrides) {
                        match sup.delta_with_options(&[ov], ctx.delta_opts) {
                            Ok(mut res) if !res.is_empty() => {
                                single_pairs.push((cand, Ok(res.swap_remove(0))));
                            }
                            Ok(_) => single_pairs.push((
                                cand,
                                Err("empty delta result from PoB2 worker".to_string()),
                            )),
                            Err(err) => single_pairs.push((cand, Err(err.to_string()))),
                        }
                    }
                    single_pairs
                }
            };

        for (cand, res_or_err) in batch_pairs {
            let delta_res = match res_or_err {
                Ok(r) => r,
                Err(err) => {
                    skipped_errors.push(format!("{} ({}): {err}", cand.name, cand.gem_id));
                    continue;
                }
            };
            let cand_snap = SupportMetrics::from_delta(keys, &delta_res)?;
            rankings.push(build_support_evaluation(
                cand,
                ctx.base_snap,
                cand_snap,
                delta_res.swap_gem_coverage.as_ref(),
                ctx.opts.metric,
            ));
        }
    }

    Ok((rankings, skipped_errors))
}

fn build_support_evaluation(
    cand: &SupportCandidate,
    base_snap: SupportMetrics,
    cand_snap: SupportMetrics,
    swap_gem_coverage: Option<&crate::pob::GemCoverage>,
    metric: SupportRankMetric,
) -> SupportEvaluation {
    let mut unsupported_lines = cand.index_unsupported_lines.clone();
    if let Some(gcov) = swap_gem_coverage {
        for uline in &gcov.unsupported_lines {
            if !unsupported_lines.contains(&uline.line) {
                unsupported_lines.push(uline.line.clone());
            }
        }
    }
    let coverage_status = if !unsupported_lines.is_empty()
        && matches!(
            cand.coverage_status,
            CoverageOverallStatus::Full | CoverageOverallStatus::NoLines
        ) {
        CoverageOverallStatus::Partial
    } else {
        cand.coverage_status
    };

    let full_dps = MetricDelta::compute(base_snap.full_dps, cand_snap.full_dps);
    let combined_dps = MetricDelta::compute(base_snap.combined_dps, cand_snap.combined_dps);
    let total_dps = MetricDelta::compute(base_snap.total_dps, cand_snap.total_dps);
    let total_dot_dps = MetricDelta::compute(base_snap.total_dot_dps, cand_snap.total_dot_dps);

    let spirit = MetricDelta::compute(base_snap.spirit, cand_snap.spirit);
    let spirit_unreserved =
        MetricDelta::compute(base_snap.spirit_unreserved, cand_snap.spirit_unreserved);
    let spirit_cost_delta = -(spirit_unreserved.delta);

    let mana_cost = MetricDelta::compute(base_snap.mana_cost, cand_snap.mana_cost);
    let mana_per_second_cost = MetricDelta::compute(
        base_snap.mana_per_second_cost,
        cand_snap.mana_per_second_cost,
    );
    let mana_unreserved =
        MetricDelta::compute(base_snap.mana_unreserved, cand_snap.mana_unreserved);
    let optional_cost = |base: f64, cand: f64| {
        (base.abs() > 1e-9 || cand.abs() > 1e-9).then(|| MetricDelta::compute(base, cand))
    };
    let life_cost = optional_cost(base_snap.life_cost, cand_snap.life_cost);
    let life_per_second_cost = optional_cost(
        base_snap.life_per_second_cost,
        cand_snap.life_per_second_cost,
    );
    let es_per_second_cost =
        optional_cost(base_snap.es_per_second_cost, cand_snap.es_per_second_cost);

    let req_str = MetricDelta::compute(base_snap.req_str, cand_snap.req_str);
    let req_dex = MetricDelta::compute(base_snap.req_dex, cand_snap.req_dex);
    let req_int = MetricDelta::compute(base_snap.req_int, cand_snap.req_int);

    let attributes_met_after = cand_snap.str_val + 1e-6 >= cand_snap.req_str
        && cand_snap.dex_val + 1e-6 >= cand_snap.req_dex
        && cand_snap.int_val + 1e-6 >= cand_snap.req_int;
    let spirit_non_negative_after = cand_snap.spirit_unreserved >= -1e-6;
    let mana_non_negative_after = cand_snap.mana_unreserved >= -1e-6;

    let score = compute_support_score(metric, &full_dps, &combined_dps, &total_dps, &total_dot_dps);

    SupportEvaluation {
        rank: 0,
        gem_id: cand.gem_id.clone(),
        variant_id: cand.variant_id.clone(),
        name: cand.name.clone(),
        gem_families: cand.gem_families.clone(),
        tier: cand.tier,
        full_dps,
        combined_dps,
        total_dps,
        total_dot_dps,
        spirit,
        spirit_unreserved,
        spirit_cost_delta,
        mana_cost,
        mana_per_second_cost,
        mana_unreserved,
        life_cost,
        life_per_second_cost,
        es_per_second_cost,
        req_str,
        req_dex,
        req_int,
        str_val: cand_snap.str_val,
        dex_val: cand_snap.dex_val,
        int_val: cand_snap.int_val,
        attributes_met_after,
        spirit_non_negative_after,
        mana_non_negative_after,
        conditional_padding: cand.conditional_padding,
        conditional_lines: cand.conditional_lines.clone(),
        coverage_status,
        unsupported_lines,
        score,
    }
}

fn compute_support_score(
    metric: SupportRankMetric,
    full_dps: &MetricDelta,
    combined_dps: &MetricDelta,
    total_dps: &MetricDelta,
    total_dot_dps: &MetricDelta,
) -> f64 {
    let raw = match metric {
        SupportRankMetric::CombinedDps => combined_dps.delta,
        SupportRankMetric::FullDps => full_dps.delta,
        SupportRankMetric::TotalDps => total_dps.delta,
        SupportRankMetric::TotalDotDps => total_dot_dps.delta,
    };
    if raw.is_finite() {
        raw
    } else {
        f64::NEG_INFINITY
    }
}

fn minion_optional_f64(
    keys: &OutputKeyRegistry,
    minion: &BTreeMap<String, OutputScalar>,
    key: &str,
) -> Result<Option<f64>> {
    keys.verify_numeric_key(key)?;
    Ok(minion.get(key).and_then(OutputScalar::as_f64))
}
