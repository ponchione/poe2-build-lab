use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};

use crate::buildspec::BuildSpec;
use crate::guardrails::{
    GuardrailProfile, OutputKeyRegistry, SurvivabilityFloors, primary_skill_group_for_ws,
};
use crate::pob::{AttributeChoice, DeltaNodeAdd, DeltaOverride, DeltaResult, PobSupervisor};

use super::attrs::{assemble_deficit_snapshot, build_ws_attr_state};
use super::attrs_types::{
    ATTR_EPS, EvalSnapshot, GenericAttrNode, SymmetricSolveState, SymmetricStepMove,
    compare_objective_metrics,
};
use super::greedy::{
    ObjectiveFlags, ObjectiveOutputs, delta_combined_or_minion_dps,
    evaluate_outputs_objective_fast, find_clear_primary_group, spec_has_claimed_life_sustain,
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
    pub(crate) has_claimed_life: bool,
    pub(crate) clear_ratio: Option<f64>,
    pub(crate) include_minion: bool,
}

pub(crate) struct AttrDeltaParams<'a> {
    pub(crate) boss_spec: &'a BuildSpec,
    pub(crate) used_ws: &'a [u8],
    pub(crate) profile: &'a GuardrailProfile,
    pub(crate) floors: &'a SurvivabilityFloors,
    pub(crate) keys: &'a OutputKeyRegistry,
    pub(crate) has_claimed_mana: bool,
    pub(crate) clear_ratio: Option<f64>,
    pub(crate) include_minion: bool,
}

impl<'a> AttrDeltaContext<'a> {
    pub(crate) fn new(p: AttrDeltaParams<'a>) -> Self {
        let primary_ws = if p.used_ws.contains(&p.boss_spec.character.weapon_set) {
            p.boss_spec.character.weapon_set
        } else {
            p.used_ws[0]
        };
        let clear_extra = if p.boss_spec.objective.clear_dps_floor > 0.0
            && let Some((clear_group, clear_ws)) = find_clear_primary_group(p.boss_spec)
        {
            let already_in_ws = p.used_ws.iter().any(|&ws| {
                ws == clear_ws && primary_skill_group_for_ws(p.boss_spec, ws) == clear_group
            });
            if already_in_ws {
                None
            } else {
                Some((clear_group, clear_ws))
            }
        } else {
            None
        };
        let has_claimed_life = spec_has_claimed_life_sustain(p.boss_spec, p.profile);
        Self {
            boss_spec: p.boss_spec,
            used_ws: p.used_ws,
            primary_ws,
            clear_extra,
            profile: p.profile,
            floors: p.floors,
            keys: p.keys,
            has_claimed_mana: p.has_claimed_mana,
            has_claimed_life,
            clear_ratio: p.clear_ratio,
            include_minion: p.include_minion,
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
    let mut primary_res: Option<&DeltaResult> = None;
    let mut shared_clear_res: Option<&DeltaResult> = None;

    for (&(ws, group_idx), res) in ws_groups.iter().zip(ws_results.iter()) {
        if ws == ctx.primary_ws {
            primary_res = Some(res);
        }
        if clear_info == Some((group_idx, ws)) {
            shared_clear_res = Some(res);
        }
        per_weapon_set.insert(
            ws,
            build_ws_attr_state(
                ws,
                |k| ctx.keys.require_delta_f64(res, k),
                |p, fb| ctx.keys.require_delta_f64_with_fallback(res, p, fb),
                res.requirement_warnings.as_deref().unwrap_or(&[]),
            )?,
        );
    }

    let deficits = assemble_deficit_snapshot(per_weapon_set);

    let clear_none_est = if let Some(cr) = clear_extra_res.or(shared_clear_res) {
        let boss_clear = delta_combined_or_minion_dps(ctx.keys, cr)?;
        Some(boss_clear * ctx.clear_ratio.unwrap_or(1.0))
    } else {
        None
    };

    let primary_delta = primary_res.expect("primary weapon set evaluated in delta batch");
    let metrics = evaluate_outputs_objective_fast(
        ctx.boss_spec,
        ctx.profile,
        ctx.floors,
        ctx.keys,
        ObjectiveOutputs {
            outputs: &primary_delta.outputs,
            non_finite: &primary_delta.non_finite_outputs,
            minion_outputs: primary_delta.minion_outputs.as_ref(),
        },
        ObjectiveFlags {
            clear_primary_dps_none: clear_none_est,
            has_claimed_mana_sustain: ctx.has_claimed_mana,
            has_claimed_life_sustain: ctx.has_claimed_life,
            keys_validated: true,
        },
    )?;

    Ok(EvalSnapshot { deficits, metrics })
}

fn symmetric_avail(
    solve: &SymmetricSolveState<'_>,
    ws: u8,
    from_attr: AttributeChoice,
) -> Vec<GenericAttrNode> {
    solve
        .generic_nodes
        .iter()
        .copied()
        .filter(|n| n.weapon_set == ws && solve.assignments.get(&n.node_id) == Some(&from_attr))
        .collect()
}

fn eval_prefix_trials(
    sup: &mut PobSupervisor,
    ctx: &AttrDeltaContext<'_>,
    solve: &SymmetricSolveState<'_>,
    avail: &[GenericAttrNode],
    to_attr: AttributeChoice,
    lens: &[usize],
) -> Result<Vec<EvalSnapshot>> {
    let trials: Vec<Vec<(GenericAttrNode, AttributeChoice)>> = lens
        .iter()
        .map(|&j| avail[..j].iter().map(|&n| (n, to_attr)).collect())
        .collect();
    eval_attr_trials_batched(
        sup,
        ctx,
        solve.generic_nodes,
        solve.loaded_base,
        solve.assignments,
        &trials,
    )
}

fn commit_prefix(
    solve: &mut SymmetricSolveState<'_>,
    avail: &[GenericAttrNode],
    count: usize,
    to_attr: AttributeChoice,
    snap: EvalSnapshot,
) {
    for &n in &avail[..count] {
        solve.assignments.insert(n.node_id, to_attr);
        *solve.changes_made += 1;
    }
    *solve.state = snap;
}

pub(crate) fn fast_forward_phase1_symmetric(
    sup: &mut PobSupervisor,
    ctx: &AttrDeltaContext<'_>,
    solve: &mut SymmetricSolveState<'_>,
    mv: SymmetricStepMove,
) -> Result<()> {
    let step_loss = mv.step_from_loss.clamp(1.0, 200.0);
    let step_gain = mv.step_to_gain.clamp(1.0, 200.0);
    let deficit = solve
        .state
        .deficits
        .affected_deficit(mv.weapon_set, mv.to_attr);
    let min_surplus = solve
        .state
        .deficits
        .min_affected_surplus(mv.weapon_set, mv.from_attr);
    if deficit <= ATTR_EPS || min_surplus < step_loss - ATTR_EPS {
        return Ok(());
    }
    let avail = symmetric_avail(solve, mv.weapon_set, mv.from_attr);
    let k = ((deficit / step_gain).ceil() as usize)
        .min((min_surplus / step_loss).floor() as usize)
        .min(avail.len());
    if k == 0 {
        return Ok(());
    }
    let surp = |s: &EvalSnapshot| s.deficits.min_affected_surplus(mv.weapon_set, mv.from_attr);
    let def = |s: &EvalSnapshot| s.deficits.affected_deficit(mv.weapon_set, mv.to_attr);
    if k >= 2 {
        let snaps = eval_prefix_trials(sup, ctx, solve, &avail, mv.to_attr, &[k - 1, k])?;
        if def(&snaps[0]) > ATTR_EPS
            && surp(&snaps[0]) >= step_loss - ATTR_EPS
            && snaps[1].deficits.total_deficit + ATTR_EPS < snaps[0].deficits.total_deficit
        {
            commit_prefix(solve, &avail, k, mv.to_attr, snaps[1].clone());
            return Ok(());
        }
    }
    let lens: Vec<usize> = (1..=k).collect();
    for (idx, snap) in eval_prefix_trials(sup, ctx, solve, &avail, mv.to_attr, &lens)?
        .into_iter()
        .enumerate()
    {
        if def(solve.state) <= ATTR_EPS
            || surp(solve.state) < step_loss - ATTR_EPS
            || snap.deficits.total_deficit + ATTR_EPS >= solve.state.deficits.total_deficit
        {
            break;
        }
        commit_prefix(solve, &avail[idx..], 1, mv.to_attr, snap);
    }
    Ok(())
}

pub(crate) fn fast_forward_phase2_symmetric(
    sup: &mut PobSupervisor,
    ctx: &AttrDeltaContext<'_>,
    solve: &mut SymmetricSolveState<'_>,
    mv: SymmetricStepMove,
    locked_deficit: f64,
    locked_warnings: usize,
) -> Result<()> {
    let step_loss = mv.step_from_loss.clamp(1.0, 200.0);
    let surp = |s: &EvalSnapshot| s.deficits.min_affected_surplus(mv.weapon_set, mv.from_attr);
    let min_surplus = surp(solve.state);
    if min_surplus < step_loss - ATTR_EPS {
        return Ok(());
    }
    let avail = symmetric_avail(solve, mv.weapon_set, mv.from_attr);
    let k_max = ((min_surplus / step_loss).floor() as usize).min(avail.len());
    if k_max == 0 {
        return Ok(());
    }
    let valid_step = |snap: &EvalSnapshot, prev: &EvalSnapshot| -> bool {
        snap.deficits.total_deficit <= locked_deficit + ATTR_EPS
            && snap.deficits.req_warning_count <= locked_warnings
            && compare_objective_metrics(&snap.metrics, &prev.metrics) == Ordering::Greater
    };
    if k_max >= 2 {
        let snaps = eval_prefix_trials(sup, ctx, solve, &avail, mv.to_attr, &[k_max - 1, k_max])?;
        if valid_step(&snaps[0], solve.state)
            && valid_step(&snaps[1], &snaps[0])
            && surp(&snaps[0]) >= step_loss - ATTR_EPS
        {
            commit_prefix(solve, &avail, k_max, mv.to_attr, snaps[1].clone());
            return Ok(());
        }
    }
    let (mut lo, mut hi, mut best_snap) = (0usize, k_max, None);
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let prev_idx = mid - 1;
        let query = if prev_idx == 0 {
            &[mid][..]
        } else {
            &[prev_idx, mid][..]
        };
        let snaps = eval_prefix_trials(sup, ctx, solve, &avail, mv.to_attr, query)?;
        let (prev_s, mid_s) = if prev_idx == 0 {
            (solve.state as &EvalSnapshot, &snaps[0])
        } else {
            (&snaps[0], &snaps[1])
        };
        if valid_step(mid_s, prev_s) && surp(prev_s) >= step_loss - ATTR_EPS {
            lo = mid;
            best_snap = Some(mid_s.clone());
        } else {
            hi = mid - 1;
        }
    }
    if let Some(snap) = best_snap {
        commit_prefix(solve, &avail, lo, mv.to_attr, snap);
    }
    Ok(())
}
