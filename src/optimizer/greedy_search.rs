use std::cmp::Ordering;
use std::collections::BTreeSet;

use crate::buildspec::BuildSpec;
use crate::tree::PassiveGraph;

use super::greedy::{CandidateTargetKind, PathBundle, ScoredBundle, finite_delta};
use super::greedy_fast::BaseRawScalarSnapshot;
use super::objective::{ObjectiveMetrics, SCORE_EPS};

pub(crate) fn is_better_objective(cand: &ObjectiveMetrics, inc: &ObjectiveMetrics) -> bool {
    if cand.feasible != inc.feasible {
        return cand.feasible;
    }
    if !cand.feasible {
        if cand.barrier_violation + 1e-6 < inc.barrier_violation {
            return true;
        }
        if inc.barrier_violation + 1e-6 < cand.barrier_violation {
            return false;
        }
    }
    let dps_tol = inc.boss_full_dps.abs() * 1e-4 + 1e-3;
    let dps_diff = finite_delta(cand.boss_full_dps, inc.boss_full_dps);
    if dps_diff > dps_tol {
        return true;
    }
    if dps_diff < -dps_tol {
        return false;
    }
    finite_delta(cand.total_ehp, inc.total_ehp) > inc.total_ehp.abs() * 1e-4 + 1e-2
}

pub(crate) fn classify_candidate_tier(
    base: &ObjectiveMetrics,
    cand: &ObjectiveMetrics,
    barrier_red_pp: f64,
    dps_gain_pp: f64,
    ehp_gain_pp: f64,
) -> u8 {
    if base.feasible {
        if !cand.feasible {
            0
        } else if dps_gain_pp > SCORE_EPS {
            4
        } else if dps_gain_pp >= -SCORE_EPS && ehp_gain_pp > SCORE_EPS {
            2
        } else {
            0
        }
    } else if cand.feasible {
        5
    } else if barrier_red_pp > (base.barrier_violation * 0.002).clamp(SCORE_EPS, 0.002) {
        4
    } else if cand.barrier_violation > base.barrier_violation + SCORE_EPS {
        0
    } else if dps_gain_pp > SCORE_EPS {
        3
    } else if (dps_gain_pp >= -SCORE_EPS && ehp_gain_pp > SCORE_EPS) || barrier_red_pp > SCORE_EPS {
        1
    } else {
        0
    }
}

pub(crate) fn cmp_f64_desc_safe(a: f64, b: f64) -> Ordering {
    let fa = if a.is_nan() { f64::NEG_INFINITY } else { a };
    let fb = if b.is_nan() { f64::NEG_INFINITY } else { b };
    fa.total_cmp(&fb)
}

pub(crate) fn cmp_f64_with_eps(a: f64, b: f64, eps: f64) -> Ordering {
    let (fa, fb) = (
        if a.is_nan() { f64::NEG_INFINITY } else { a },
        if b.is_nan() { f64::NEG_INFINITY } else { b },
    );
    if (fa - fb).abs() <= eps {
        Ordering::Equal
    } else {
        fa.total_cmp(&fb)
    }
}

fn union_path_bundle(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    primary: &PathBundle,
    extras: &[&PathBundle],
    remaining: u32,
    max_union_cost: u32,
) -> Option<PathBundle> {
    let mut nodes: BTreeSet<u32> = primary.nodes.iter().copied().collect();
    let mut socket_ids: BTreeSet<u32> = primary.benchmark_socket_id.into_iter().collect();
    for b in extras {
        nodes.extend(b.nodes.iter().copied());
        if let Some(sid) = b.benchmark_socket_id {
            socket_ids.insert(sid);
        }
    }
    if socket_ids.len() > 1 {
        return None;
    }
    let sorted_nodes: Vec<u32> = nodes.into_iter().collect();
    let is_paid = |&&nid: &&u32| {
        graph
            .node(nid)
            .is_some_and(|n| !n.is_free && !n.is_start_node())
    };
    let point_cost = sorted_nodes.iter().filter(is_paid).count() as u32;
    if point_cost == 0 || point_cost > remaining || point_cost > max_union_cost {
        return None;
    }
    let generic_attribute_nodes = sorted_nodes
        .iter()
        .copied()
        .filter(|&nid| graph.node(nid).is_some_and(|n| n.is_generic_attribute))
        .collect();
    let benchmark_socket_id = socket_ids
        .into_iter()
        .next()
        .filter(|sid| !spec.tree.jewels.contains_key(sid));
    Some(PathBundle {
        target_node_id: primary.target_node_id,
        target_name: primary.target_name.clone(),
        target_kind: primary.target_kind,
        nodes: sorted_nodes,
        generic_attribute_nodes,
        point_cost,
        benchmark_socket_id,
    })
}

fn shared_node_count(a: &[u32], b: &[u32]) -> usize {
    let (mut i, mut j, mut shared) = (0usize, 0usize, 0usize);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            Ordering::Equal => {
                shared += 1;
                i += 1;
                j += 1;
            }
            Ordering::Less => i += 1,
            Ordering::Greater => j += 1,
        }
    }
    shared
}

pub(crate) fn build_cluster_union_bundles(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    base: &ObjectiveMetrics,
    scored: &[ScoredBundle],
    best_single: Option<&ScoredBundle>,
    remaining: u32,
) -> Vec<PathBundle> {
    if remaining < 6 || scored.len() < 2 {
        return Vec::new();
    }
    let max_union_cost = remaining.min(20);
    let solving_barrier = !base.feasible;
    let base_rate = best_single.map_or(0.0, |b| {
        if solving_barrier {
            if b.metrics.feasible {
                f64::INFINITY
            } else {
                b.barrier_reduction_per_point
            }
        } else {
            b.dps_gain_per_point
        }
    });
    if !base_rate.is_finite() {
        return Vec::new();
    }

    let gain_of = |s: &ScoredBundle| -> f64 {
        let c = s.bundle.point_cost.max(1) as f64;
        if solving_barrier {
            s.barrier_reduction_per_point * c
        } else {
            s.dps_gain_per_point * c
        }
    };

    let mut positive: Vec<(usize, f64)> = scored
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            if s.priority_tier == 0
                || s.bundle.point_cost < 3
                || s.bundle.target_kind == CandidateTargetKind::Keystone
            {
                return None;
            }
            let g = gain_of(s);
            (g > SCORE_EPS).then_some((i, g))
        })
        .collect();
    positive.sort_by(|a, b| {
        cmp_f64_desc_safe(b.1, a.1).then_with(|| {
            scored[a.0]
                .bundle
                .target_node_id
                .cmp(&scored[b.0].bundle.target_node_id)
        })
    });
    positive.truncate(28);

    let mut ranked: Vec<(f64, PathBundle)> = Vec::new();
    let mut seen_sets: BTreeSet<Vec<u32>> = BTreeSet::new();
    for p_idx in 0..positive.len() {
        let (i, gi) = positive[p_idx];
        let bi = &scored[i].bundle;
        if bi.point_cost < 4 {
            continue;
        }
        let mut best_partner: Option<(usize, f64, PathBundle)> = None;
        for &(j, gj) in positive.iter().skip(p_idx + 1) {
            let bj = &scored[j].bundle;
            let shared = shared_node_count(&bi.nodes, &bj.nodes);
            if shared < 2 || shared == bi.nodes.len() || shared == bj.nodes.len() {
                continue;
            }
            let Some(ub) = union_path_bundle(graph, spec, bi, &[bj], remaining, max_union_cost)
            else {
                continue;
            };
            let est_rate = (gi + gj) / (ub.point_cost.max(1) as f64);
            if est_rate > base_rate * 1.02 && best_partner.as_ref().is_none_or(|p| est_rate > p.1) {
                best_partner = Some((j, est_rate, ub));
            }
        }
        let Some((j, pair_rate, pair_bundle)) = best_partner else {
            continue;
        };
        let bj = &scored[j].bundle;
        let gj = gain_of(&scored[j]);
        let mut best_triple: Option<(f64, PathBundle)> = None;
        for &(k, gk) in &positive {
            if k == i || k == j {
                continue;
            }
            let bk = &scored[k].bundle;
            if shared_node_count(&pair_bundle.nodes, &bk.nodes) < 2 {
                continue;
            }
            let Some(tb) = union_path_bundle(graph, spec, bi, &[bj, bk], remaining, max_union_cost)
            else {
                continue;
            };
            if tb.nodes.len() <= pair_bundle.nodes.len() {
                continue;
            }
            let est3 = (gi + gj + gk) / (tb.point_cost.max(1) as f64);
            if est3 > pair_rate * 1.02 && best_triple.as_ref().is_none_or(|t| est3 > t.0) {
                best_triple = Some((est3, tb));
            }
        }
        if seen_sets.insert(pair_bundle.nodes.clone()) {
            ranked.push((pair_rate, pair_bundle));
        }
        if let Some((r3, b3)) = best_triple
            && seen_sets.insert(b3.nodes.clone())
        {
            ranked.push((r3, b3));
        }
    }

    ranked.sort_by(|a, b| {
        cmp_f64_desc_safe(b.0, a.0)
            .then_with(|| a.1.target_node_id.cmp(&b.1.target_node_id))
            .then_with(|| a.1.nodes.cmp(&b.1.nodes))
    });
    ranked.truncate(12);
    ranked.into_iter().map(|(_, b)| b).collect()
}

pub(crate) struct CliffBridgeCtx<'a> {
    pub(crate) graph: &'a PassiveGraph,
    pub(crate) spec: &'a BuildSpec,
    pub(crate) base: &'a ObjectiveMetrics,
    pub(crate) base_raw: &'a BaseRawScalarSnapshot,
    pub(crate) scored: &'a [ScoredBundle],
    pub(crate) raw_snaps: &'a [BaseRawScalarSnapshot],
    pub(crate) best_single: Option<&'a ScoredBundle>,
    pub(crate) remaining: u32,
}

pub(crate) fn build_cliff_bridge_bundles(ctx: &CliffBridgeCtx<'_>) -> Vec<PathBundle> {
    if !ctx.base.feasible || ctx.remaining < 2 || ctx.scored.len() != ctx.raw_snaps.len() {
        return Vec::new();
    }
    let best_dps_pp = ctx
        .best_single
        .map_or(0.0, |b| b.dps_gain_per_point.max(0.0));
    let mut blocked: Vec<(usize, f64)> = ctx
        .scored
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let max_bar = if s.bundle.target_kind == CandidateTargetKind::Keystone
                || s.dps_gain_per_point > best_dps_pp * 1.50
            {
                2.50
            } else {
                0.60
            };
            if s.priority_tier != 0
                || s.metrics.feasible
                || s.metrics.barrier_violation > max_bar
                || s.bundle.point_cost >= ctx.remaining
            {
                return None;
            }
            let threshold = if best_dps_pp > SCORE_EPS {
                best_dps_pp * 1.10
            } else {
                SCORE_EPS
            };
            (s.dps_gain_per_point > threshold).then_some((i, s.dps_gain_per_point))
        })
        .collect();
    if blocked.is_empty() {
        return Vec::new();
    }
    blocked.sort_by(|a, b| {
        cmp_f64_desc_safe(b.1, a.1).then_with(|| {
            ctx.scored[a.0]
                .bundle
                .target_node_id
                .cmp(&ctx.scored[b.0].bundle.target_node_id)
        })
    });
    blocked.truncate(4);

    let max_bridge_cost = ctx.remaining.min(18);
    let mut out: Vec<PathBundle> = Vec::new();
    let mut seen: BTreeSet<Vec<u32>> = BTreeSet::new();

    for (b_idx, _) in blocked {
        let blocker = &ctx.scored[b_idx];
        let bm = &blocker.metrics;
        let needs = (
            bm.recovery_deficit > SCORE_EPS,
            bm.resource_deficit > SCORE_EPS,
            bm.str_deficit > SCORE_EPS || bm.dex_deficit > SCORE_EPS || bm.int_deficit > SCORE_EPS,
            bm.resist_deficit > SCORE_EPS,
            bm.max_hit_deficit > SCORE_EPS,
        );
        let allow_ks_repair = blocker.bundle.target_kind == CandidateTargetKind::Keystone;
        let mut repairs: Vec<(usize, f64)> = ctx
            .scored
            .iter()
            .zip(ctx.raw_snaps.iter())
            .enumerate()
            .filter_map(|(j, (cand, raw))| {
                if j == b_idx
                    || cand.bundle.point_cost > 10
                    || (!allow_ks_repair
                        && cand.bundle.target_kind == CandidateTargetKind::Keystone)
                {
                    return None;
                }
                let score =
                    repair_headroom_score(ctx.base, ctx.base_raw, &cand.metrics, raw, needs);
                let rate = score / (cand.bundle.point_cost.max(1) as f64);
                (rate > SCORE_EPS).then_some((j, rate))
            })
            .collect();
        repairs.sort_by(|a, b| {
            cmp_f64_desc_safe(b.1, a.1).then_with(|| {
                ctx.scored[a.0]
                    .bundle
                    .target_node_id
                    .cmp(&ctx.scored[b.0].bundle.target_node_id)
            })
        });
        repairs.truncate(3);

        for (r_idx, _) in repairs {
            let Some(ub) = union_path_bundle(
                ctx.graph,
                ctx.spec,
                &blocker.bundle,
                &[&ctx.scored[r_idx].bundle],
                ctx.remaining,
                max_bridge_cost,
            ) else {
                continue;
            };
            if seen.insert(ub.nodes.clone()) {
                out.push(ub);
                if out.len() >= 12 {
                    return out;
                }
            }
        }
    }
    out
}

fn repair_headroom_score(
    base: &ObjectiveMetrics,
    base_raw: &BaseRawScalarSnapshot,
    cand: &ObjectiveMetrics,
    raw: &BaseRawScalarSnapshot,
    needs: (bool, bool, bool, bool, bool),
) -> f64 {
    let (need_rec, need_res, need_attr, need_resist, need_mh) = needs;
    let mut score = 0.0;
    if need_rec {
        let rec = |r: &BaseRawScalarSnapshot| {
            r.life_regen + r.es_regen + r.life_recoup + r.es_recoup + r.es_recharge * 0.25
        };
        let dr = (rec(raw) / (cand.life + cand.energy_shield).max(100.0))
            - (rec(base_raw) / (base.life + base.energy_shield).max(100.0));
        score += if dr > 1e-6 { dr * 100.0 } else { 0.0 };
    }
    if need_res && !need_attr {
        let dn = (raw.mana_regen + raw.mana_leech - raw.mana_cost)
            - (base_raw.mana_regen + base_raw.mana_leech - base_raw.mana_cost);
        score += if dn > 1e-6 {
            dn / base_raw.mana_cost.max(10.0)
        } else {
            0.0
        };
    }
    if need_attr {
        score += ((raw.str_val - base_raw.str_val).max(0.0)
            + (raw.dex_val - base_raw.dex_val).max(0.0)
            + (raw.int_val - base_raw.int_val).max(0.0))
            / 50.0;
    }
    if need_resist {
        score += ((raw.fire_res - base_raw.fire_res).max(0.0)
            + (raw.cold_res - base_raw.cold_res).max(0.0)
            + (raw.light_res - base_raw.light_res).max(0.0)
            + (raw.chaos_res - base_raw.chaos_res).max(0.0))
            / 25.0;
    }
    if need_mh {
        score += ((cand.phys_max_hit - base.phys_max_hit).max(0.0) / base.phys_max_hit.max(100.0)
            + (cand.min_elem_max_hit - base.min_elem_max_hit).max(0.0)
                / base.min_elem_max_hit.max(100.0))
            * 10.0;
    }
    score
}
