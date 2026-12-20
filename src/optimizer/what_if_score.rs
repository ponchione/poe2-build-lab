use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;

use crate::buildspec::BuildSpec;
use crate::guardrails::{GuardrailProfile, OutputKeyRegistry, SurvivabilityFloors};
use crate::pob::DeltaResult;
use crate::tree::{PassiveGraph, TreeValidationReport};

use super::objective::{
    ObjectiveFlags, ObjectiveMetrics, ObjectiveOutputs, evaluate_outputs_objective_fast,
};
use super::what_if::{WhatIfBase, WhatIfRow};
use super::what_if_patch::{NodePatch, PreparedPatch};

const DELTA_KEYS: &[&str] = &[
    "Life",
    "EnergyShield",
    "Mana",
    "ManaUnreserved",
    "SpiritUnreserved",
    "ManaRegenRecovery",
    "LifeRegenRecovery",
    "PhysicalMaximumHitTaken",
    "FireMaximumHitTaken",
    "ColdMaximumHitTaken",
    "LightningMaximumHitTaken",
    "ChaosMaximumHitTaken",
    "FireResist",
    "ColdResist",
    "LightningResist",
    "ChaosResist",
    "Str",
    "Dex",
    "Int",
];
const ATTR_KEYS: &[(&str, &str, &str, &str)] = &[
    ("str", "Str", "ReqStr", "ReqStrString"),
    ("dex", "Dex", "ReqDex", "ReqDexString"),
    ("int", "Int", "ReqInt", "ReqIntString"),
];

pub(super) struct ScoredDelta<'a> {
    pub(super) res: &'a DeltaResult,
    pub(super) metrics: ObjectiveMetrics,
    pub(super) attrs: BTreeMap<String, [i64; 2]>,
    pub(super) warnings: BTreeSet<String>,
}

fn round_dp(v: f64, places: i32) -> f64 {
    let scale = 10_f64.powi(places);
    let r = (v * scale).round() / scale;
    if r == 0.0 { 0.0 } else { r }
}

fn pct_change(cand: f64, base: f64) -> f64 {
    if !cand.is_finite() || !base.is_finite() || base.abs() <= 1e-9 {
        0.0
    } else {
        round_dp((cand - base) / base * 100.0, 2)
    }
}

fn extract_attrs(res: &DeltaResult) -> BTreeMap<String, [i64; 2]> {
    let mut map = BTreeMap::new();
    for &(short, val_key, req_key, req_fb) in ATTR_KEYS {
        let val = res.get_f64(val_key).unwrap_or(0.0).round() as i64;
        let req = res
            .get_f64(req_key)
            .or_else(|| res.get_f64(req_fb))
            .unwrap_or(0.0)
            .round() as i64;
        map.insert(short.to_string(), [val, req]);
    }
    map
}

fn collect_names(graph: &PassiveGraph, ids: &[u32], fallback_root: Option<u32>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for &nid in ids {
        if let Some(n) = graph.node(nid)
            && (n.is_notable || n.is_keystone)
            && !n.name.is_empty()
            && seen.insert(n.name.clone())
        {
            out.push(n.name.clone());
        }
    }
    if out.is_empty()
        && let Some(root) = fallback_root
        && let Some(n) = graph.node(root)
        && !n.name.is_empty()
    {
        out.push(n.name.clone());
    }
    out
}

pub(super) fn score_delta<'a>(
    dr: &'a DeltaResult,
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    keys: &OutputKeyRegistry,
    flags: ObjectiveFlags,
) -> Result<ScoredDelta<'a>> {
    let metrics = evaluate_outputs_objective_fast(
        spec,
        profile,
        floors,
        keys,
        ObjectiveOutputs::from_delta(dr),
        flags,
    )?;
    let warnings = dr
        .requirement_warnings
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .cloned()
        .collect();
    Ok(ScoredDelta {
        res: dr,
        metrics,
        attrs: extract_attrs(dr),
        warnings,
    })
}

pub(super) fn build_base_block(
    base_validation: &TreeValidationReport,
    primary_base: &ScoredDelta<'_>,
) -> WhatIfBase {
    let m = &primary_base.metrics;
    let mut base_terms = BTreeMap::new();
    for (name, v) in [
        ("resist", m.resist_deficit),
        ("max_hit", m.max_hit_deficit),
        ("recovery", m.recovery_deficit),
        ("resource", m.resource_deficit),
        ("clear", m.clear_dps_deficit),
    ] {
        if v.abs() > 0.0005 {
            base_terms.insert(name.to_string(), round_dp(v, 3));
        }
    }
    WhatIfBase {
        points: base_validation.budget.total_points_used,
        points_cap: base_validation.budget.total_points_cap,
        asc_points: base_validation.budget.ascendancy_points_used,
        full_dps: round_dp(primary_base.res.get_f64("FullDPS").unwrap_or(0.0), 1),
        total_ehp: round_dp(primary_base.res.get_f64("TotalEHP").unwrap_or(0.0), 1),
        attrs: primary_base.attrs.clone(),
        warnings: primary_base
            .res
            .requirement_warnings
            .clone()
            .unwrap_or_default(),
        terms: base_terms,
        feasible: primary_base.metrics.feasible,
    }
}

fn build_row(base: &ScoredDelta<'_>, cand: &ScoredDelta<'_>, mut row: WhatIfRow) -> WhatIfRow {
    let base_dps = base.res.get_f64("FullDPS").unwrap_or(0.0);
    let cand_dps = cand.res.get_f64("FullDPS").unwrap_or(0.0);
    let base_ehp = base.res.get_f64("TotalEHP").unwrap_or(0.0);
    let cand_ehp = cand.res.get_f64("TotalEHP").unwrap_or(0.0);
    row.dps_pct = pct_change(cand_dps, base_dps);
    row.ehp_pct = pct_change(cand_ehp, base_ehp);
    row.per_pt = if row.points == 0 {
        0.0
    } else {
        round_dp((row.dps_pct + row.ehp_pct) / row.points as f64, 2)
    };
    for &key in DELTA_KEYS {
        let bv = base.res.get_f64(key).unwrap_or(0.0);
        let cv = cand.res.get_f64(key).unwrap_or(0.0);
        if bv.is_finite() && cv.is_finite() {
            let delta = cv - bv;
            if delta.abs() > 0.05 {
                row.d.insert(key.to_string(), round_dp(delta, 1));
            }
        }
    }
    let mut attr_worsened = false;
    for (k, &[cv, cr]) in &cand.attrs {
        if cv < cr {
            row.attrs.insert(k.clone(), [cv, cr]);
            let [bv, br] = base.attrs[k];
            if (cr - cv) > (br - bv) {
                attr_worsened = true;
            }
        }
    }
    if let Some(warns) = &cand.res.requirement_warnings {
        for w in warns {
            if !base.warnings.contains(w) && !row.warnings.contains(w) {
                row.warnings.push(w.clone());
            }
        }
    }
    row.terms = base.metrics.barrier_term_changes(&cand.metrics);
    let term_worsened = row.terms.values().any(|&d| d > 0.0);
    row.breaks = !row.warnings.is_empty() || attr_worsened || term_worsened;
    row
}

pub(super) fn build_patch_row(
    graph: &PassiveGraph,
    req_set: &BTreeSet<u32>,
    base_validation: &TreeValidationReport,
    patch: &NodePatch,
    prep: &PreparedPatch,
    base: &ScoredDelta<'_>,
    cand: &ScoredDelta<'_>,
) -> WhatIfRow {
    let add_ids: Vec<u32> = patch.add.iter().map(|a| a.id).collect();
    let add_set: BTreeSet<u32> = add_ids.iter().copied().collect();
    let mut all_ids = add_ids.clone();
    all_ids.extend(patch.remove.iter().copied());
    all_ids.extend(prep.cascade.iter().copied());
    let required: Vec<u32> = patch
        .remove
        .iter()
        .chain(prep.cascade.iter())
        .copied()
        .filter(|id| req_set.contains(id) && !add_set.contains(id))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let violations: Vec<String> = prep
        .validation
        .violations
        .iter()
        .map(|v| {
            if v.node_ids.is_empty() {
                v.code.as_str().to_string()
            } else {
                format!("{} {:?}", v.code.as_str(), v.node_ids)
            }
        })
        .collect();
    let row = WhatIfRow {
        label: patch.label.clone(),
        add: add_ids,
        remove: patch.remove.clone(),
        cascade: prep.cascade.clone(),
        required,
        names: collect_names(graph, &all_ids, None),
        points: prep.validation.budget.total_points_used as i64
            - base_validation.budget.total_points_used as i64,
        asc_points: prep.validation.budget.ascendancy_points_used as i64
            - base_validation.budget.ascendancy_points_used as i64,
        legal: prep.validation.legal,
        violations,
        ..Default::default()
    };
    build_row(base, cand, row)
}

pub(super) fn build_branch_row(
    graph: &PassiveGraph,
    req_set: &BTreeSet<u32>,
    root_node_id: u32,
    node_ids: &[u32],
    point_cost: u32,
    base: &ScoredDelta<'_>,
    cand: &ScoredDelta<'_>,
) -> WhatIfRow {
    let required: Vec<u32> = node_ids
        .iter()
        .copied()
        .filter(|id| req_set.contains(id))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let row = WhatIfRow {
        root: Some(root_node_id),
        remove: node_ids.to_vec(),
        required,
        names: collect_names(graph, node_ids, Some(root_node_id)),
        points: -(point_cost as i64),
        legal: true,
        ..Default::default()
    };
    build_row(base, cand, row)
}
