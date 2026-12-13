use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};

use crate::buildspec::BuildSpec;
use crate::guardrails::{
    GuardrailProfile, OutputKeyRegistry, SurvivabilityFloors, primary_skill_group_for_ws,
};
use crate::pob::{AttributeChoice, DeltaNodeAdd, DeltaOverride, DeltaResult, PobSupervisor};

use super::attrs::{
    ATTR_EPS, AttributeDeficitSnapshot, EvalSnapshot, GenericAttrNode, WeaponSetAttrState,
    compare_objective_metrics, is_attr_requirement_warning,
};
use super::greedy::{
    delta_combined_or_minion_dps, evaluate_delta_objective, find_clear_primary_group,
};
use super::output_proj::objective_delta_opts;

pub(crate) struct AttrDeltaContext<'a> {
    pub(crate) boss_spec: &'a BuildSpec,
    pub(crate) used_ws: &'a [u8],
    pub(crate) primary_ws: u8,
    pub(crate) clear_extra: Option<(usize, u8)>,
    pub(crate) profile: &'a GuardrailProfile,
    pub(crate) floors: &'a SurvivabilityFloors,
    pub(crate) keys: &'a OutputKeyRegistry,
    pub(crate) has_claimed_mana: bool,
    pub(crate) clear_ratio: Option<f64>,
    pub(crate) include_minion: bool,
}

impl<'a> AttrDeltaContext<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        boss_spec: &'a BuildSpec,
        used_ws: &'a [u8],
        profile: &'a GuardrailProfile,
        floors: &'a SurvivabilityFloors,
        keys: &'a OutputKeyRegistry,
        has_claimed_mana: bool,
        clear_ratio: Option<f64>,
        include_minion: bool,
    ) -> Self {
        let primary_ws = if used_ws.contains(&boss_spec.character.weapon_set) {
            boss_spec.character.weapon_set
        } else {
            used_ws[0]
        };
        let clear_extra = if boss_spec.objective.clear_dps_floor > 0.0
            && let Some((clear_group, clear_ws)) = find_clear_primary_group(boss_spec)
        {
            let already_in_ws = used_ws.iter().any(|&ws| {
                ws == clear_ws && primary_skill_group_for_ws(boss_spec, ws) == clear_group
            });
            if already_in_ws {
                None
            } else {
                Some((clear_group, clear_ws))
            }
        } else {
            None
        };
        Self {
            boss_spec,
            used_ws,
            primary_ws,
            clear_extra,
            profile,
            floors,
            keys,
            has_claimed_mana,
            clear_ratio,
            include_minion,
        }
    }
}

/// Evaluates a batch of trial attribute assignment vectors against the base worker state in ONE
/// `delta_with_options` RPC. Each entry in `trials` is a slice of `(GenericAttrNode, AttributeChoice)`
/// overrides layered on top of `committed` (relative to `loaded_base`).
pub(crate) fn eval_attr_trials_batched(
    sup: &mut PobSupervisor,
    ctx: &AttrDeltaContext<'_>,
    generic_nodes: &[GenericAttrNode],
    loaded_base: &BTreeMap<u32, AttributeChoice>,
    committed: &BTreeMap<u32, AttributeChoice>,
    trials: &[Vec<(GenericAttrNode, AttributeChoice)>],
) -> Result<Vec<EvalSnapshot>> {
    if trials.is_empty() {
        return Ok(Vec::new());
    }

    let ws_groups: Vec<(u8, usize)> = ctx
        .used_ws
        .iter()
        .map(|&ws| (ws, primary_skill_group_for_ws(ctx.boss_spec, ws)))
        .collect();
    let per_trial = ws_groups.len() + usize::from(ctx.clear_extra.is_some());
    let mut overrides: Vec<DeltaOverride> = Vec::with_capacity(trials.len() * per_trial);

    for trial_changes in trials {
        let (remove_nodes, add_nodes) =
            build_cumulative_attr_diff(generic_nodes, loaded_base, committed, trial_changes);
        for &(ws, group_idx) in &ws_groups {
            let is_primary = ws == ctx.primary_ws;
            overrides.push(DeltaOverride {
                remove_nodes: remove_nodes.clone(),
                add_nodes: add_nodes.clone(),
                weapon_set: Some(ws),
                main_socket_group: Some(group_idx),
                use_full_dps: Some(is_primary),
                skip_ehp: Some(!is_primary),
                include_requirement_warnings: Some(true),
                ..Default::default()
            });
        }
        if let Some((clear_group, clear_ws)) = ctx.clear_extra {
            overrides.push(DeltaOverride {
                remove_nodes,
                add_nodes,
                weapon_set: Some(clear_ws),
                main_socket_group: Some(clear_group),
                use_full_dps: Some(false),
                skip_ehp: Some(true),
                include_requirement_warnings: Some(false),
                ..Default::default()
            });
        }
    }

    let delta_opts = objective_delta_opts(ctx.include_minion, false);
    let results = sup
        .delta_with_options(&overrides, &delta_opts)
        .context("batched Tier A attribute delta evaluation failed")?;
    if results.len() != overrides.len() {
        bail!(
            "PoB2 worker returned {} results for {} attribute delta overrides",
            results.len(),
            overrides.len()
        );
    }

    let clear_info = if ctx.boss_spec.objective.clear_dps_floor > 0.0 {
        find_clear_primary_group(ctx.boss_spec)
    } else {
        None
    };

    let mut out = Vec::with_capacity(trials.len());
    for chunk in results.chunks_exact(per_trial) {
        let ws_slice = &chunk[..ws_groups.len()];
        let clear_res_opt = if ctx.clear_extra.is_some() {
            Some(&chunk[ws_groups.len()])
        } else {
            None
        };
        out.push(decode_trial_snapshot(
            ctx,
            &ws_groups,
            ws_slice,
            clear_info,
            clear_res_opt,
        )?);
    }
    Ok(out)
}

fn build_cumulative_attr_diff(
    generic_nodes: &[GenericAttrNode],
    loaded_base: &BTreeMap<u32, AttributeChoice>,
    committed: &BTreeMap<u32, AttributeChoice>,
    trial_changes: &[(GenericAttrNode, AttributeChoice)],
) -> (Option<Vec<u32>>, Option<Vec<DeltaNodeAdd>>) {
    let trial_map: BTreeMap<u32, AttributeChoice> =
        trial_changes.iter().map(|&(n, a)| (n.node_id, a)).collect();
    let mut remove_nodes: Vec<u32> = Vec::new();
    let mut add_nodes: Vec<DeltaNodeAdd> = Vec::new();
    let mut seen: BTreeSet<u32> = BTreeSet::new();

    for &node in generic_nodes {
        let Some(&base_attr) = loaded_base.get(&node.node_id) else {
            continue;
        };
        let target_attr = trial_map
            .get(&node.node_id)
            .copied()
            .or_else(|| committed.get(&node.node_id).copied())
            .unwrap_or(base_attr);
        if target_attr != base_attr && seen.insert(node.node_id) {
            remove_nodes.push(node.node_id);
            add_nodes.push(DeltaNodeAdd::with_attribute(
                node.node_id,
                node.weapon_set,
                target_attr.as_str(),
            ));
        }
    }

    if remove_nodes.is_empty() {
        (None, None)
    } else {
        (Some(remove_nodes), Some(add_nodes))
    }
}

fn decode_trial_snapshot(
    ctx: &AttrDeltaContext<'_>,
    ws_groups: &[(u8, usize)],
    ws_results: &[DeltaResult],
    clear_info: Option<(usize, u8)>,
    clear_extra_res: Option<&DeltaResult>,
) -> Result<EvalSnapshot> {
    let mut per_weapon_set = BTreeMap::new();
    let mut total_deficit = 0.0;
    let mut req_warning_count = 0usize;
    let mut primary_res: Option<&DeltaResult> = None;
    let mut shared_clear_res: Option<&DeltaResult> = None;

    for (&(ws, group_idx), res) in ws_groups.iter().zip(ws_results.iter()) {
        if ws == ctx.primary_ws {
            primary_res = Some(res);
        }
        if clear_info == Some((group_idx, ws)) {
            shared_clear_res = Some(res);
        }

        let str_val = delta_req_f64(ctx.keys, res, "Str")?;
        let dex_val = delta_req_f64(ctx.keys, res, "Dex")?;
        let int_val = delta_req_f64(ctx.keys, res, "Int")?;
        let req_str = delta_req_f64_fallback(ctx.keys, res, "ReqStr", "ReqStrString")?;
        let req_dex = delta_req_f64_fallback(ctx.keys, res, "ReqDex", "ReqDexString")?;
        let req_int = delta_req_f64_fallback(ctx.keys, res, "ReqInt", "ReqIntString")?;

        let str_deficit = (req_str - str_val).max(0.0);
        let dex_deficit = (req_dex - dex_val).max(0.0);
        let int_deficit = (req_int - int_val).max(0.0);

        let req_warnings: Vec<String> = res
            .requirement_warnings
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter(|w| is_attr_requirement_warning(w))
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

    let clear_none_est = if let Some(cr) = clear_extra_res.or(shared_clear_res) {
        let boss_clear = delta_combined_or_minion_dps(ctx.keys, cr)?;
        Some(boss_clear * ctx.clear_ratio.unwrap_or(1.0))
    } else {
        None
    };

    let primary_delta = primary_res.expect("primary weapon set evaluated in delta batch");
    let metrics = evaluate_delta_objective(
        ctx.boss_spec,
        ctx.profile,
        ctx.floors,
        ctx.keys,
        primary_delta,
        clear_none_est,
        ctx.has_claimed_mana,
    )?;

    Ok(EvalSnapshot { deficits, metrics })
}

fn delta_req_f64(keys: &OutputKeyRegistry, res: &DeltaResult, key: &str) -> Result<f64> {
    let meta = keys
        .meta(key)
        .ok_or_else(|| anyhow::anyhow!("output key '{key}' is not recorded in output_keys.json"))?;
    if meta.value_type != "number" {
        bail!(
            "output key '{key}' is not numeric (type={})",
            meta.value_type
        );
    }
    res.get_f64(key)
        .ok_or_else(|| anyhow::anyhow!("delta output missing verified numeric key '{key}'"))
}

fn delta_req_f64_fallback(
    keys: &OutputKeyRegistry,
    res: &DeltaResult,
    primary: &str,
    fallback: &str,
) -> Result<f64> {
    if !keys.is_verified(primary) {
        bail!("output key '{primary}' is not recorded in output_keys.json");
    }
    if !keys.is_verified(fallback) {
        bail!("output key '{fallback}' is not recorded in output_keys.json");
    }
    if let Some(v) = res.get_f64(primary) {
        return Ok(v);
    }
    res.get_f64(fallback).ok_or_else(|| {
        anyhow::anyhow!("delta output missing verified key '{primary}' and fallback '{fallback}'")
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn fast_forward_phase1_symmetric(
    sup: &mut PobSupervisor,
    ctx: &AttrDeltaContext<'_>,
    generic_nodes: &[GenericAttrNode],
    loaded_base: &BTreeMap<u32, AttributeChoice>,
    assignments: &mut BTreeMap<u32, AttributeChoice>,
    state: &mut EvalSnapshot,
    changes_made: &mut usize,
    weapon_set: u8,
    from_attr: AttributeChoice,
    to_attr: AttributeChoice,
) -> Result<()> {
    let deficit = state.deficits.affected_deficit(weapon_set, to_attr);
    let min_surplus = state.deficits.min_affected_surplus(weapon_set, from_attr);
    if deficit <= ATTR_EPS || min_surplus < 5.0 {
        return Ok(());
    }
    let avail: Vec<GenericAttrNode> = generic_nodes
        .iter()
        .copied()
        .filter(|n| n.weapon_set == weapon_set && assignments.get(&n.node_id) == Some(&from_attr))
        .collect();
    let k = ((deficit / 5.0).ceil() as usize)
        .min((min_surplus / 5.0).floor() as usize)
        .min(avail.len());
    if k == 0 {
        return Ok(());
    }
    if k >= 2 {
        let trials = vec![
            avail[..k - 1].iter().map(|&n| (n, to_attr)).collect(),
            avail[..k].iter().map(|&n| (n, to_attr)).collect(),
        ];
        let snaps =
            eval_attr_trials_batched(sup, ctx, generic_nodes, loaded_base, assignments, &trials)?;
        if snaps[0].deficits.affected_deficit(weapon_set, to_attr) > ATTR_EPS
            && snaps[0]
                .deficits
                .min_affected_surplus(weapon_set, from_attr)
                >= 5.0
            && snaps[1].deficits.total_deficit + ATTR_EPS < snaps[0].deficits.total_deficit
        {
            for &n in &avail[..k] {
                assignments.insert(n.node_id, to_attr);
                *changes_made += 1;
            }
            *state = snaps[1].clone();
            return Ok(());
        }
    }
    let trials: Vec<Vec<(GenericAttrNode, AttributeChoice)>> = (1..=k)
        .map(|j| avail[..j].iter().map(|&n| (n, to_attr)).collect())
        .collect();
    for (idx, snap) in
        eval_attr_trials_batched(sup, ctx, generic_nodes, loaded_base, assignments, &trials)?
            .into_iter()
            .enumerate()
    {
        if state.deficits.affected_deficit(weapon_set, to_attr) <= ATTR_EPS
            || state.deficits.min_affected_surplus(weapon_set, from_attr) < 5.0
            || snap.deficits.total_deficit + ATTR_EPS >= state.deficits.total_deficit
        {
            break;
        }
        assignments.insert(avail[idx].node_id, to_attr);
        *changes_made += 1;
        *state = snap;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn fast_forward_phase2_symmetric(
    sup: &mut PobSupervisor,
    ctx: &AttrDeltaContext<'_>,
    generic_nodes: &[GenericAttrNode],
    loaded_base: &BTreeMap<u32, AttributeChoice>,
    assignments: &mut BTreeMap<u32, AttributeChoice>,
    state: &mut EvalSnapshot,
    changes_made: &mut usize,
    weapon_set: u8,
    from_attr: AttributeChoice,
    to_attr: AttributeChoice,
    locked_deficit: f64,
    locked_warnings: usize,
) -> Result<()> {
    let min_surplus = state.deficits.min_affected_surplus(weapon_set, from_attr);
    if min_surplus < 5.0 {
        return Ok(());
    }
    let avail: Vec<GenericAttrNode> = generic_nodes
        .iter()
        .copied()
        .filter(|n| n.weapon_set == weapon_set && assignments.get(&n.node_id) == Some(&from_attr))
        .collect();
    let k_max = ((min_surplus / 5.0).floor() as usize).min(avail.len());
    if k_max == 0 {
        return Ok(());
    }
    let trials: Vec<Vec<(GenericAttrNode, AttributeChoice)>> = (1..=k_max)
        .map(|j| avail[..j].iter().map(|&n| (n, to_attr)).collect())
        .collect();
    let snaps =
        eval_attr_trials_batched(sup, ctx, generic_nodes, loaded_base, assignments, &trials)?;
    for (idx, snap) in snaps.into_iter().enumerate() {
        if state.deficits.min_affected_surplus(weapon_set, from_attr) < 5.0
            || snap.deficits.total_deficit > locked_deficit + ATTR_EPS
            || snap.deficits.req_warning_count > locked_warnings
            || compare_objective_metrics(&snap.metrics, &state.metrics) != Ordering::Greater
        {
            break;
        }
        assignments.insert(avail[idx].node_id, to_attr);
        *changes_made += 1;
        *state = snap;
    }
    Ok(())
}
