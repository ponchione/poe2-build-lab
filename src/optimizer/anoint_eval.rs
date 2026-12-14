use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};

use crate::copilot::MetricDelta;
use crate::guardrails::OutputKeyRegistry;
use crate::pob::{
    DeltaNodeAdd, DeltaOverride, DeltaRequestOptions, DeltaResult, EvalOutput, OutputScalar,
    PobSupervisor,
};

use super::anoint::{AnointCandidate, AnointMetric, AnointOptions, AnointRecommendation};
use super::output_proj::{ANOINT_DPS_ONLY_OUTPUT_KEYS, ANOINT_FULL_OUTPUT_KEYS};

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
    let get = |k: &str| -> Result<Option<f64>> {
        keys.verify_numeric_key(k)?;
        Ok(minion.get(k).and_then(OutputScalar::as_f64))
    };
    if let Some(c) = get("CombinedDPS")?
        && c.abs() > 1e-9
    {
        return Ok(c);
    }
    Ok(get("TotalDPS")?.unwrap_or(0.0) + get("TotalDotDPS")?.unwrap_or(0.0))
}

fn effective_combined_dps_from_delta(keys: &OutputKeyRegistry, res: &DeltaResult) -> Result<f64> {
    effective_combined_dps(keys, res.minion_outputs.as_ref(), |k| {
        keys.optional_delta_f64(res, k)
    })
}

pub(crate) fn effective_combined_dps_from_eval(
    keys: &OutputKeyRegistry,
    eval: &EvalOutput,
) -> Result<f64> {
    effective_combined_dps(keys, eval.minion_outputs.as_ref(), |k| {
        Ok(keys.optional_f64(eval, k)?)
    })
}

impl AnointMetrics {
    pub(crate) fn from_delta(keys: &OutputKeyRegistry, res: &DeltaResult) -> Result<Self> {
        Ok(Self {
            full_dps: keys.optional_delta_f64(res, "FullDPS")?.unwrap_or(0.0),
            combined_dps: effective_combined_dps_from_delta(keys, res)?,
            total_ehp: keys.require_delta_f64(res, "TotalEHP")?,
            life: keys.require_delta_f64(res, "Life")?,
            energy_shield: keys.require_delta_f64(res, "EnergyShield")?,
            phys_max_hit: keys.require_delta_f64(res, "PhysicalMaximumHitTaken")?,
            str_val: keys.require_delta_f64(res, "Str")?,
            dex_val: keys.require_delta_f64(res, "Dex")?,
            int_val: keys.require_delta_f64(res, "Int")?,
            spirit: keys.require_delta_f64(res, "Spirit")?,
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
        remove_nodes: if ctx.existing_anoint_node_ids.is_empty() {
            None
        } else {
            Some(ctx.existing_anoint_node_ids.to_vec())
        },
        weapon_set: Some(ctx.weapon_set),
        main_socket_group: Some(ctx.main_socket_group),
        use_full_dps: Some(ctx.use_full_dps),
        skip_ehp: Some(skip_ehp),
        ..Default::default()
    };

    let full_opts = DeltaRequestOptions {
        output_keys: Some(ANOINT_FULL_OUTPUT_KEYS),
        include_skill_dps: Some(false),
        include_minion_outputs: Some(true),
        include_requirement_warnings: Some(false),
    };
    let dps_opts = DeltaRequestOptions {
        output_keys: Some(ANOINT_DPS_ONLY_OUTPUT_KEYS),
        ..full_opts
    };

    let chunk_size = ctx.opts.chunk_size.max(1);
    let use_two_pass_dps = matches!(
        ctx.opts.metric,
        AnointMetric::FullDps | AnointMetric::CombinedDps
    ) && ctx.opts.top_n > 0
        && candidates.len() > ctx.opts.top_n;

    if use_two_pass_dps {
        let (mut base_full, mut base_comb) = (0.0_f64, 0.0_f64);
        let mut pass1: Vec<(usize, f64, f64)> = Vec::with_capacity(candidates.len());

        for (chunk_idx, chunk) in candidates.chunks(chunk_size).enumerate() {
            let include_base = chunk_idx == 0;
            let mut overrides = Vec::with_capacity(chunk.len() + usize::from(include_base));
            if include_base {
                overrides.push(make_override(None, true));
            }
            overrides.extend(chunk.iter().map(|c| make_override(Some(c.node_id), true)));
            let results = run_anoint_delta(sup, &overrides, &dps_opts, "DPS pre-pass")?;
            let cand_results = if include_base {
                base_full = keys
                    .optional_delta_f64(&results[0], "FullDPS")?
                    .unwrap_or(0.0);
                base_comb = effective_combined_dps_from_delta(keys, &results[0])?;
                &results[1..]
            } else {
                &results[..]
            };
            let base_offset = chunk_idx * chunk_size;
            let zero_ehp = MetricDelta::compute(0.0, 0.0);
            for (local_i, res) in cand_results.iter().enumerate() {
                let fd = MetricDelta::compute(
                    base_full,
                    keys.optional_delta_f64(res, "FullDPS")?.unwrap_or(0.0),
                );
                let cd =
                    MetricDelta::compute(base_comb, effective_combined_dps_from_delta(keys, res)?);
                let score = compute_anoint_score(
                    ctx.opts.metric,
                    ctx.has_full_dps_groups,
                    &fd,
                    &cd,
                    &zero_ehp,
                );
                pass1.push((base_offset + local_i, score, cd.delta));
            }
        }

        pass1.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| b.2.total_cmp(&a.2))
                .then_with(|| candidates[a.0].node_id.cmp(&candidates[b.0].node_id))
        });

        let cutoff_idx = ctx.opts.top_n.min(pass1.len());
        let (cut_score, cut_comb) = (pass1[cutoff_idx - 1].1, pass1[cutoff_idx - 1].2);
        let shortlist: Vec<usize> = pass1
            .into_iter()
            .enumerate()
            .take_while(|&(i, (_, sc, cd))| {
                i < cutoff_idx || ((sc - cut_score).abs() <= 1e-9 && (cd - cut_comb).abs() <= 1e-9)
            })
            .map(|(_, (idx, _, _))| idx)
            .collect();

        let mut pass2_overrides = Vec::with_capacity(shortlist.len() + 1);
        pass2_overrides.push(make_override(None, false));
        pass2_overrides.extend(
            shortlist
                .iter()
                .map(|&idx| make_override(Some(candidates[idx].node_id), false)),
        );
        let pass2_results =
            run_anoint_delta(sup, &pass2_overrides, &full_opts, "full-metric pass")?;
        let base_snap = AnointMetrics::from_delta(keys, &pass2_results[0])?;
        shortlist
            .iter()
            .zip(pass2_results[1..].iter())
            .map(|(&idx, res)| {
                let cand_snap = AnointMetrics::from_delta(keys, res)?;
                Ok(build_anoint_recommendation(
                    &candidates[idx],
                    ctx.existing_anoint_set,
                    base_snap,
                    cand_snap,
                    ctx.opts.metric,
                    ctx.has_full_dps_groups,
                ))
            })
            .collect()
    } else {
        let mut base_snap_opt: Option<AnointMetrics> = None;
        let mut recs = Vec::with_capacity(candidates.len());
        for (chunk_idx, chunk) in candidates.chunks(chunk_size).enumerate() {
            let include_base = chunk_idx == 0;
            let mut overrides = Vec::with_capacity(chunk.len() + usize::from(include_base));
            if include_base {
                overrides.push(make_override(None, false));
            }
            overrides.extend(chunk.iter().map(|c| make_override(Some(c.node_id), false)));
            let results = run_anoint_delta(sup, &overrides, &full_opts, "delta batch")?;
            let cand_results = if include_base {
                base_snap_opt = Some(AnointMetrics::from_delta(keys, &results[0])?);
                &results[1..]
            } else {
                &results[..]
            };
            let base_snap = base_snap_opt.expect("baseline evaluated in first chunk");
            for (cand, res) in chunk.iter().zip(cand_results.iter()) {
                let cand_snap = AnointMetrics::from_delta(keys, res)?;
                recs.push(build_anoint_recommendation(
                    cand,
                    ctx.existing_anoint_set,
                    base_snap,
                    cand_snap,
                    ctx.opts.metric,
                    ctx.has_full_dps_groups,
                ));
            }
        }
        Ok(recs)
    }
}

fn run_anoint_delta(
    sup: &mut PobSupervisor,
    overrides: &[DeltaOverride],
    opts: &DeltaRequestOptions,
    phase: &str,
) -> Result<Vec<DeltaResult>> {
    let results = sup
        .delta_with_options(overrides, opts)
        .with_context(|| format!("PoB2 Tier A {phase} failed during anoint ranking"))?;
    if results.len() != overrides.len() {
        bail!(
            "PoB2 worker returned {} results for {} anoint overrides",
            results.len(),
            overrides.len()
        );
    }
    Ok(results)
}

fn build_anoint_recommendation(
    cand: &AnointCandidate,
    existing_anoint_set: &BTreeSet<u32>,
    base_snap: AnointMetrics,
    cand_snap: AnointMetrics,
    metric: AnointMetric,
    has_full_dps_groups: bool,
) -> AnointRecommendation {
    let full_dps = MetricDelta::compute(base_snap.full_dps, cand_snap.full_dps);
    let combined_dps = MetricDelta::compute(base_snap.combined_dps, cand_snap.combined_dps);
    let total_ehp = MetricDelta::compute(base_snap.total_ehp, cand_snap.total_ehp);
    let life = MetricDelta::compute(base_snap.life, cand_snap.life);
    let energy_shield = MetricDelta::compute(base_snap.energy_shield, cand_snap.energy_shield);
    let phys_max_hit = MetricDelta::compute(base_snap.phys_max_hit, cand_snap.phys_max_hit);
    let score = compute_anoint_score(
        metric,
        has_full_dps_groups,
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
        currently_anointed: existing_anoint_set.contains(&cand.node_id),
        recipe: cand.recipe.clone(),
        stats: cand.stats.clone(),
        coverage_status: cand.coverage_status,
        unparsed_lines: cand.unparsed_lines.clone(),
        partial_lines: cand.partial_lines.clone(),
        full_dps,
        combined_dps,
        total_ehp,
        life,
        energy_shield,
        phys_max_hit,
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
        AnointMetric::FullDps => {
            if has_full_dps_groups && full_dps.base.abs() > 1e-9 {
                full_dps.delta
            } else {
                combined_dps.delta
            }
        }
        AnointMetric::CombinedDps => combined_dps.delta,
        AnointMetric::TotalEhp => total_ehp.delta,
        AnointMetric::Balanced => {
            let dps_pct = if has_full_dps_groups {
                full_dps.pct.or(combined_dps.pct).unwrap_or(0.0)
            } else {
                combined_dps.pct.unwrap_or(0.0)
            };
            let ehp_pct = total_ehp.pct.unwrap_or(0.0);
            dps_pct + ehp_pct
        }
    };
    if raw.is_finite() {
        raw
    } else {
        f64::NEG_INFINITY
    }
}
