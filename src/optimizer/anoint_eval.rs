use std::collections::BTreeSet;

use anyhow::{Context, Result, bail};

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml};
use crate::copilot::MetricDelta;
use crate::guardrails::OutputKeyRegistry;
use crate::pob::{
    DeltaNodeAdd, DeltaOverride, DeltaRequestOptions, DeltaResult, EvalRequestOptions,
    PobSupervisor,
};

use super::anoint::{
    AnointCandidate, AnointMetric, AnointOptions, AnointRecommendation, AnointTierCVerification,
    apply_anoint_line_to_item_raw, parse_anoint_line,
};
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

impl AnointMetrics {
    pub(crate) fn from_delta(keys: &OutputKeyRegistry, res: &DeltaResult) -> Result<Self> {
        Ok(Self {
            full_dps: delta_optional_f64(keys, res, "FullDPS")?.unwrap_or(0.0),
            combined_dps: delta_optional_f64(keys, res, "CombinedDPS")?.unwrap_or(0.0),
            total_ehp: delta_require_f64(keys, res, "TotalEHP")?,
            life: delta_require_f64(keys, res, "Life")?,
            energy_shield: delta_require_f64(keys, res, "EnergyShield")?,
            phys_max_hit: delta_require_f64(keys, res, "PhysicalMaximumHitTaken")?,
            str_val: delta_require_f64(keys, res, "Str")?,
            dex_val: delta_require_f64(keys, res, "Dex")?,
            int_val: delta_require_f64(keys, res, "Int")?,
            spirit: delta_require_f64(keys, res, "Spirit")?,
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn evaluate_anoint_candidates(
    sup: &mut PobSupervisor,
    keys: &OutputKeyRegistry,
    candidates: &[AnointCandidate],
    existing_anoint_node_ids: &[u32],
    existing_anoint_set: &BTreeSet<u32>,
    weapon_set: u8,
    main_socket_group: usize,
    use_full_dps: bool,
    has_full_dps_groups: bool,
    opts: &AnointOptions,
) -> Result<Vec<AnointRecommendation>> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }

    let make_override = |add_node: Option<u32>, skip_ehp: bool| DeltaOverride {
        add_nodes: add_node.map(|id| vec![DeltaNodeAdd::global(id)]),
        remove_nodes: if existing_anoint_node_ids.is_empty() {
            None
        } else {
            Some(existing_anoint_node_ids.to_vec())
        },
        weapon_set: Some(weapon_set),
        main_socket_group: Some(main_socket_group),
        use_full_dps: Some(use_full_dps),
        skip_ehp: Some(skip_ehp),
        ..Default::default()
    };

    let full_opts = DeltaRequestOptions {
        output_keys: Some(ANOINT_FULL_OUTPUT_KEYS),
        include_skill_dps: Some(false),
        include_minion_outputs: Some(false),
        include_requirement_warnings: Some(false),
    };
    let dps_opts = DeltaRequestOptions {
        output_keys: Some(ANOINT_DPS_ONLY_OUTPUT_KEYS),
        ..full_opts
    };

    let chunk_size = opts.chunk_size.max(1);
    let use_two_pass_dps = matches!(
        opts.metric,
        AnointMetric::FullDps | AnointMetric::CombinedDps
    ) && opts.top_n > 0
        && candidates.len() > opts.top_n;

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
                base_full = delta_optional_f64(keys, &results[0], "FullDPS")?.unwrap_or(0.0);
                base_comb = delta_optional_f64(keys, &results[0], "CombinedDPS")?.unwrap_or(0.0);
                &results[1..]
            } else {
                &results[..]
            };
            let base_offset = chunk_idx * chunk_size;
            let zero_ehp = MetricDelta::compute(0.0, 0.0);
            for (local_i, res) in cand_results.iter().enumerate() {
                let fd = MetricDelta::compute(
                    base_full,
                    delta_optional_f64(keys, res, "FullDPS")?.unwrap_or(0.0),
                );
                let cd = MetricDelta::compute(
                    base_comb,
                    delta_optional_f64(keys, res, "CombinedDPS")?.unwrap_or(0.0),
                );
                let score =
                    compute_anoint_score(opts.metric, has_full_dps_groups, &fd, &cd, &zero_ehp);
                pass1.push((base_offset + local_i, score, cd.delta));
            }
        }

        pass1.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| b.2.total_cmp(&a.2))
                .then_with(|| candidates[a.0].node_id.cmp(&candidates[b.0].node_id))
        });

        let cutoff_idx = opts.top_n.min(pass1.len());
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
                    existing_anoint_set,
                    base_snap,
                    cand_snap,
                    opts.metric,
                    has_full_dps_groups,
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
                    existing_anoint_set,
                    base_snap,
                    cand_snap,
                    opts.metric,
                    has_full_dps_groups,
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn verify_anoint_tier_c(
    sup: &mut PobSupervisor,
    keys: &OutputKeyRegistry,
    base_spec: &BuildSpec,
    milestone_ctx: &MilestoneContext,
    weapon_set: u8,
    main_socket_group: usize,
    top: &AnointRecommendation,
    unique_name: bool,
    restore_base_after: bool,
) -> Result<AnointTierCVerification> {
    if !unique_name {
        return Ok(skipped_tier_c(
            top,
            "skipped Amulet text Tier C verification because multiple tree notables share this name"
                .to_string(),
        ));
    }

    let mut trial = base_spec.clone();
    let Some(amulet) = trial
        .items
        .iter_mut()
        .find(|it| it.slot.as_deref() == Some("Amulet"))
    else {
        return Ok(skipped_tier_c(
            top,
            "skipped Tier C verification: no Amulet equipped in spec".to_string(),
        ));
    };

    amulet.raw = apply_anoint_line_to_item_raw(&amulet.raw, &top.name);

    let trial_xml = buildspec_to_xml(&trial, milestone_ctx)?;
    let out = match sup.load_xml(&trial_xml) {
        Ok(loaded) => {
            let target_lower = top.name.to_lowercase();
            let line_is_target = |l: &str| {
                parse_anoint_line(l).is_some_and(|p| p.notable_name.to_lowercase() == target_lower)
            };
            let anoint_unparsed = loaded.applied_state.coverage.items.iter().any(|ic| {
                ic.slot == "Amulet"
                    && (ic.unparsed_lines.iter().any(|l| line_is_target(l))
                        || ic.partial_lines.iter().any(|p| line_is_target(&p.line)))
            });
            let eval_opts = EvalRequestOptions {
                include_coverage: Some(false),
                include_warnings: Some(false),
                output_keys: Some(ANOINT_DPS_ONLY_OUTPUT_KEYS),
                include_skill_dps: Some(false),
                include_minion_outputs: Some(false),
            };
            let eval_out =
                sup.eval_with_options(Some(weapon_set), Some(main_socket_group), &eval_opts)?;
            let tc_full = keys.optional_f64(&eval_out, "FullDPS")?.unwrap_or(0.0);
            let tc_comb = keys.optional_f64(&eval_out, "CombinedDPS")?.unwrap_or(0.0);
            let rel_diff = |a: f64, b: f64| {
                if b.abs() > 1e-6 {
                    (a - b).abs() / b.abs()
                } else {
                    (a - b).abs()
                }
            };
            let dps_matches = rel_diff(tc_full, top.full_dps.candidate) < 1e-4
                && rel_diff(tc_comb, top.combined_dps.candidate) < 1e-4;
            let verified = !anoint_unparsed && dps_matches;

            AnointTierCVerification {
                node_id: top.node_id,
                name: top.name.clone(),
                verified,
                tier_a_score: Some(top.score),
                tier_c_full_dps: Some(tc_full),
                tier_c_combined_dps: Some(tc_comb),
                note: if verified {
                    None
                } else if anoint_unparsed {
                    Some(format!(
                        "PoB2 failed to parse 'Allocates {}' on Amulet",
                        top.name
                    ))
                } else {
                    Some(format!(
                        "Tier A vs Tier C DPS mismatch for 'Allocates {}' (FullDPS: {:.2} vs {:.2}, CombinedDPS: {:.2} vs {:.2})",
                        top.name,
                        top.full_dps.candidate,
                        tc_full,
                        top.combined_dps.candidate,
                        tc_comb
                    ))
                },
            }
        }
        Err(err) => skipped_tier_c(top, format!("Tier C amulet verification failed: {err}")),
    };

    if restore_base_after {
        let base_xml = buildspec_to_xml(base_spec, milestone_ctx)?;
        let _ = sup.ensure_loaded_xml(&base_xml);
    }

    Ok(out)
}

fn delta_optional_f64(
    keys: &OutputKeyRegistry,
    delta: &DeltaResult,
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
    Ok(delta.get_f64(key))
}

fn delta_require_f64(keys: &OutputKeyRegistry, delta: &DeltaResult, key: &str) -> Result<f64> {
    delta_optional_f64(keys, delta, key)?
        .ok_or_else(|| anyhow::anyhow!("delta output missing verified numeric key '{key}'"))
}
