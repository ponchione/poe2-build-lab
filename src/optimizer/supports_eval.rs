use std::collections::BTreeMap;

use anyhow::{Result, bail};

use crate::copilot::MetricDelta;
use crate::db::CoverageOverallStatus;
use crate::guardrails::OutputKeyRegistry;
use crate::pob::{
    DeltaOverride, DeltaRequestOptions, DeltaResult, DeltaSwapGem, EvalOutput, EvalRequestOptions,
    MutateOp, OutputScalar, PobSupervisor,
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
    pub(crate) str_val: f64,
    pub(crate) dex_val: f64,
    pub(crate) int_val: f64,
    pub(crate) req_str: f64,
    pub(crate) req_dex: f64,
    pub(crate) req_int: f64,
}

impl SupportMetrics {
    pub(crate) fn from_eval(keys: &OutputKeyRegistry, eval: &EvalOutput) -> Result<Self> {
        Self::from_maps(
            keys,
            &eval.outputs,
            &eval.non_finite_outputs,
            eval.minion_outputs.as_ref(),
        )
    }

    pub(crate) fn from_delta(keys: &OutputKeyRegistry, delta: &DeltaResult) -> Result<Self> {
        Self::from_maps(
            keys,
            &delta.outputs,
            &delta.non_finite_outputs,
            delta.minion_outputs.as_ref(),
        )
    }

    fn from_maps(
        keys: &OutputKeyRegistry,
        outputs: &BTreeMap<String, OutputScalar>,
        non_finite: &BTreeMap<String, String>,
        minion_outputs: Option<&BTreeMap<String, OutputScalar>>,
    ) -> Result<Self> {
        let opt = |k: &str| map_optional_f64(keys, outputs, non_finite, k);
        let req = |k: &str| {
            opt(k)?.ok_or_else(|| anyhow::anyhow!("output missing verified numeric key '{k}'"))
        };
        let req_fb = |p: &str, fb: &str| map_require_f64_fallback(keys, outputs, non_finite, p, fb);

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
            str_val: req("Str")?,
            dex_val: req("Dex")?,
            int_val: req("Int")?,
            req_str: req_fb("ReqStr", "ReqStrString")?,
            req_dex: req_fb("ReqDex", "ReqDexString")?,
            req_int: req_fb("ReqInt", "ReqIntString")?,
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn evaluate_support_candidates_batched(
    sup: &mut PobSupervisor,
    keys: &OutputKeyRegistry,
    base_xml: &str,
    candidates: &[SupportCandidate],
    base_snap: SupportMetrics,
    weapon_set: u8,
    target_gem_index: usize,
    needs_full_dps: bool,
    opts: &SupportRankOptions,
    delta_opts: &DeltaRequestOptions<'_>,
) -> Result<(Vec<SupportEvaluation>, Vec<String>)> {
    let build_override = |cand: &SupportCandidate| -> DeltaOverride {
        let level = opts.level.unwrap_or_else(|| cand.natural_max_level.max(1));
        DeltaOverride {
            weapon_set: Some(weapon_set),
            main_socket_group: Some(opts.group_index),
            use_full_dps: Some(needs_full_dps),
            skip_ehp: Some(true),
            swap_gem: Some(DeltaSwapGem {
                group_index: opts.group_index,
                gem_index: target_gem_index,
                gem_id: Some(cand.gem_id.clone()),
                variant_id: cand.variant_id.clone(),
                level: Some(level),
                quality: Some(opts.quality),
                enabled: Some(true),
                count: None,
                slot_name: None,
            }),
            include_swap_gem_coverage: Some(true),
            ..Default::default()
        }
    };

    let (mutate_cands, delta_cands): (Vec<&SupportCandidate>, Vec<&SupportCandidate>) =
        candidates.iter().partition(|c| {
            opts.level
                .is_some_and(|l| l < 1 || l > c.natural_max_level.max(1))
        });

    let mut rankings: Vec<SupportEvaluation> = Vec::with_capacity(candidates.len());
    let mut skipped_errors: Vec<String> = Vec::new();
    const SUPPORT_DELTA_CHUNK: usize = 32;

    for chunk in delta_cands.chunks(SUPPORT_DELTA_CHUNK) {
        let overrides: Vec<DeltaOverride> = chunk.iter().map(|c| build_override(c)).collect();
        let batch_pairs: Vec<(&SupportCandidate, std::result::Result<DeltaResult, String>)> =
            match sup.delta_with_options(&overrides, delta_opts) {
                Ok(results) if results.len() == chunk.len() => chunk
                    .iter()
                    .copied()
                    .zip(results)
                    .map(|(c, r)| (c, Ok(r)))
                    .collect(),
                _ => {
                    let mut single_pairs = Vec::with_capacity(chunk.len());
                    for (&cand, ov) in chunk.iter().zip(overrides) {
                        match sup.delta_with_options(&[ov], delta_opts) {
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
                base_snap,
                cand_snap,
                delta_res.swap_gem_coverage.as_ref(),
                opts.metric,
            ));
        }
    }

    if !mutate_cands.is_empty() {
        let eval_opts = EvalRequestOptions {
            include_coverage: Some(false),
            include_warnings: Some(false),
            output_keys: delta_opts.output_keys,
            include_skill_dps: Some(false),
            include_minion_outputs: delta_opts.include_minion_outputs,
        };
        for cand in mutate_cands {
            let level = opts.level.unwrap_or_else(|| cand.natural_max_level.max(1));
            let mut_res = sup.mutate(MutateOp::SwapGem {
                group_index: opts.group_index,
                gem_index: target_gem_index,
                gem_id: Some(cand.gem_id.clone()),
                variant_id: cand.variant_id.clone(),
                level: Some(level),
                quality: Some(opts.quality),
                enabled: Some(true),
            });
            match mut_res {
                Ok(applied) => {
                    let eval_out = sup.eval_with_options(
                        Some(weapon_set),
                        Some(opts.group_index),
                        &eval_opts,
                    )?;
                    let cand_snap = SupportMetrics::from_eval(keys, &eval_out)?;
                    let gcov = applied.applied_state.coverage.gems.iter().find(|g| {
                        g.group_index == opts.group_index && g.gem_index == target_gem_index
                    });
                    rankings.push(build_support_evaluation(
                        cand,
                        base_snap,
                        cand_snap,
                        gcov,
                        opts.metric,
                    ));
                }
                Err(err) => {
                    skipped_errors.push(format!("{} ({}): {err}", cand.name, cand.gem_id));
                }
            }
            let _ = sup.load_xml(base_xml);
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

fn map_lookup_f64(
    outputs: &BTreeMap<String, OutputScalar>,
    non_finite: &BTreeMap<String, String>,
    key: &str,
) -> Option<f64> {
    if let Some(v) = outputs.get(key).and_then(OutputScalar::as_f64) {
        return Some(v);
    }
    match non_finite.get(key).map(String::as_str) {
        Some("inf") => Some(f64::INFINITY),
        Some("-inf") => Some(f64::NEG_INFINITY),
        Some("nan") => Some(f64::NAN),
        _ => None,
    }
}

fn map_optional_f64(
    keys: &OutputKeyRegistry,
    outputs: &BTreeMap<String, OutputScalar>,
    non_finite: &BTreeMap<String, String>,
    key: &str,
) -> Result<Option<f64>> {
    let meta = keys
        .meta(key)
        .ok_or_else(|| anyhow::anyhow!("output key '{key}' is not recorded in output_keys.json"))?;
    if meta.value_type != "number" {
        bail!(
            "output key '{key}' is not numeric (type={})",
            meta.value_type
        );
    }
    Ok(map_lookup_f64(outputs, non_finite, key))
}

fn map_require_f64_fallback(
    keys: &OutputKeyRegistry,
    outputs: &BTreeMap<String, OutputScalar>,
    non_finite: &BTreeMap<String, String>,
    primary: &str,
    fallback: &str,
) -> Result<f64> {
    if !keys.is_verified(primary) {
        bail!("output key '{primary}' is not recorded in output_keys.json");
    }
    if !keys.is_verified(fallback) {
        bail!("output key '{fallback}' is not recorded in output_keys.json");
    }
    if let Some(v) = map_lookup_f64(outputs, non_finite, primary) {
        return Ok(v);
    }
    map_lookup_f64(outputs, non_finite, fallback).ok_or_else(|| {
        anyhow::anyhow!("output missing verified key '{primary}' and fallback '{fallback}'")
    })
}

fn minion_optional_f64(
    keys: &OutputKeyRegistry,
    minion: &BTreeMap<String, OutputScalar>,
    key: &str,
) -> Result<Option<f64>> {
    let meta = keys
        .meta(key)
        .ok_or_else(|| anyhow::anyhow!("output key '{key}' is not recorded in output_keys.json"))?;
    if meta.value_type != "number" {
        bail!(
            "output key '{key}' is not numeric (type={})",
            meta.value_type
        );
    }
    Ok(minion.get(key).and_then(OutputScalar::as_f64))
}
