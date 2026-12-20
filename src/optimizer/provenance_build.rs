use std::collections::{BTreeMap, BTreeSet};

use crate::buildspec::BuildSpec;
use crate::config::utc_now_iso8601;
use crate::guardrails::FindingSeverity;
use crate::tree::{EngineTreeGrants, PassiveGraph, SteinerBackbone, WeaponSetSplitReport};

use super::anoint::AnointRecommendation;
use super::attrs::AttributeSolverResult;
use super::finalize::FinalAuditOutcome;
use super::greedy_fast::collect_connected_subset;
use super::greedy_report::{GreedyFillResult, GreedyStepRecord};
use super::provenance::{
    AnointPick, AttributeBy, NodeReason, POE2LAB_GIT_REV, PROVENANCE_SCHEMA, PerPointGains,
    PickProvenance, ProvenanceRun, ReasonKind, RunAudit, RunAuditError, RunOptions, RunTool,
    WsMove, allocated_weapon_sets, round_decimals, spec_node_attribute,
};
use super::stages::{TreeStagesConfig, TreeStagesHeader};
use super::types::{AscendancyMode, AscendancyStageReport};

impl RunAudit {
    pub(super) fn from_final(outcome: &FinalAuditOutcome) -> Self {
        let m = &outcome.objective.final_metrics;
        let budget = &outcome.final_audit.tree_legality.budget;
        let mut errors: Vec<RunAuditError> = Vec::new();
        let mut index: BTreeMap<(u8, String), usize> = BTreeMap::new();
        for f in &outcome.final_audit.findings {
            if f.severity != FindingSeverity::Error {
                continue;
            }
            let key = (f.pass, f.code.clone());
            if let Some(&pos) = index.get(&key) {
                errors[pos].count += 1;
            } else {
                index.insert(key, errors.len());
                errors.push(RunAuditError {
                    pass: f.pass,
                    code: f.code.clone(),
                    count: 1,
                });
            }
        }
        Self {
            passed: outcome.passed,
            audit_passed: outcome.audit_passed,
            clear_dps_floor_met: outcome.clear_dps_floor_met,
            clear_dps: round_decimals(m.clear_primary_dps, 1),
            clear_dps_floor: round_decimals(m.clear_dps_floor, 1),
            full_dps: round_decimals(m.boss_full_dps, 1),
            total_ehp: round_decimals(m.total_ehp, 1),
            points: budget.total_points_used,
            points_cap: budget.total_points_cap,
            errors,
        }
    }
}

impl AnointPick {
    pub(super) fn from_recommendation(rec: &AnointRecommendation) -> Self {
        Self {
            node_id: rec.node_id,
            name: rec.name.clone(),
            rank: rec.rank,
            full_dps_pct: rec.full_dps.pct.map(|v| round_decimals(v, 2)),
            total_ehp_pct: rec.total_ehp.pct.map(|v| round_decimals(v, 2)),
        }
    }
}

pub(super) fn provenance_run(
    tool: RunTool,
    input: &str,
    header: &TreeStagesHeader,
    cfg: &TreeStagesConfig<'_>,
    apply_top_anoint: bool,
) -> ProvenanceRun {
    ProvenanceRun {
        tool,
        created_at: utc_now_iso8601(),
        input: input.to_string(),
        seed: cfg.seed,
        exploration_noise: cfg.exploration_noise,
        profile: header.effective_profile_name.clone(),
        milestone: header.effective_milestone.clone(),
        poe2lab_rev: POE2LAB_GIT_REV.to_string(),
        upstream: header.upstream.clone(),
        pob2_version: header.worker_hello.as_ref().map(|h| h.pob2_version.clone()),
        options: RunOptions {
            extra_required: cfg.extra_required.to_vec(),
            blocked_nodes: cfg.blocked_nodes.iter().copied().collect(),
            ascendancy_mode: cfg.ascendancy_mode,
            max_bundle_cost: cfg.max_bundle_cost,
            max_candidates_per_step: cfg.max_candidates_per_step,
            max_main_points: cfg.max_main_points,
            allow_keystones: cfg.allow_keystones,
            fill_remaining_small_nodes: cfg.fill_remaining_small_nodes,
            benchmark_jewel: cfg.benchmark_jewel.map(ToString::to_string),
            strict_ws_pool: cfg.strict_ws_pool,
            allow_unverified: cfg.allow_unverified,
            run_weapon_set_split: cfg.run_weapon_set_split,
            apply_top_anoint,
        },
        audit: None,
        anoint: None,
    }
}

pub(super) struct ProvenanceInputs<'a> {
    pub graph: &'a PassiveGraph,
    pub run: ProvenanceRun,
    pub base_spec: &'a BuildSpec,
    pub extra_required: &'a [u32],
    pub ascendancy: &'a AscendancyStageReport,
    pub backbone: &'a SteinerBackbone,
    pub greedy_fill: Option<&'a GreedyFillResult>,
    pub attributes: Option<&'a AttributeSolverResult>,
    pub weapon_set_split: Option<&'a WeaponSetSplitReport>,
    pub final_spec: &'a BuildSpec,
    pub strict_ws_pool: bool,
}

fn compute_serves(
    graph: &PassiveGraph,
    roots: &BTreeSet<u32>,
    set0_main: &BTreeSet<u32>,
    required: &BTreeSet<u32>,
    node_id: u32,
) -> (Vec<u32>, Option<usize>) {
    if roots.is_empty() || !set0_main.contains(&node_id) {
        return (Vec::new(), None);
    }
    let mut set0_wo = set0_main.clone();
    set0_wo.remove(&node_id);
    let conn = collect_connected_subset(graph, roots, &set0_wo);
    let served: Vec<u32> = set0_wo
        .difference(&conn)
        .copied()
        .filter(|&nid| {
            required.contains(&nid)
                || graph
                    .node(nid)
                    .is_some_and(|n| n.is_notable || n.is_keystone || n.is_jewel_socket)
        })
        .collect();
    if served.is_empty() {
        (Vec::new(), None)
    } else if served.len() <= 4 {
        (served, None)
    } else {
        (Vec::new(), Some(served.len()))
    }
}

fn classify_attribute_by(
    inp: &ProvenanceInputs<'_>,
    node_id: u32,
    final_attr: &str,
    in_greedy: bool,
) -> AttributeBy {
    if let Some(attr_res) = inp.attributes {
        if spec_node_attribute(&attr_res.spec, node_id) != Some(final_attr) {
            return AttributeBy::StarterReconcile;
        }
        if inp
            .greedy_fill
            .is_some_and(|g| spec_node_attribute(&g.spec, node_id) != Some(final_attr))
        {
            return AttributeBy::Attributes;
        }
    }
    if in_greedy {
        AttributeBy::Greedy
    } else if spec_node_attribute(inp.base_spec, node_id) == Some(final_attr) {
        AttributeBy::Plan
    } else {
        AttributeBy::Default
    }
}

fn insert_ws_nodes(
    map: &mut BTreeMap<u32, WsMove>,
    nodes: &[u32],
    to_ws: Option<u8>,
    round: usize,
    net_dps_gain_pct: f64,
) {
    let Some(ws) = to_ws else { return };
    let mv = WsMove {
        round,
        to_ws: ws,
        net_dps_gain_pct,
    };
    for &nid in nodes {
        map.insert(nid, mv.clone());
    }
}

fn base_reason(name: String, kind: ReasonKind, weapon_set: u8) -> NodeReason {
    NodeReason {
        name,
        kind,
        weapon_set,
        source: None,
        step: None,
        target: None,
        target_kind: None,
        tier: None,
        cost: None,
        per_pt: None,
        terms: BTreeMap::new(),
        serves: Vec::new(),
        serves_count: None,
        attribute: None,
        attribute_by: None,
        ws_move: None,
    }
}

pub(super) fn build_pick_provenance(inp: ProvenanceInputs<'_>) -> PickProvenance {
    let allocated = allocated_weapon_sets(inp.final_spec);
    let base_req: BTreeSet<u32> = inp.base_spec.tree.required.iter().copied().collect();
    let extra_req: BTreeSet<u32> = inp.extra_required.iter().copied().collect();
    let all_req: BTreeSet<u32> = base_req.union(&extra_req).copied().collect();
    let backbone_main: BTreeSet<u32> = inp.backbone.main_nodes.iter().copied().collect();

    let mut last_greedy: BTreeMap<u32, &GreedyStepRecord> = BTreeMap::new();
    if let Some(fill) = inp.greedy_fill {
        for step in &fill.steps {
            for &nid in &step.added_nodes {
                last_greedy.insert(nid, step);
            }
        }
    }

    let mut ws_added: BTreeMap<u32, WsMove> = BTreeMap::new();
    let mut ws_moved: BTreeMap<u32, WsMove> = BTreeMap::new();
    if let Some(split) = inp.weapon_set_split {
        for m in &split.moves {
            let pct = round_decimals(m.net_dps_gain_pct, 2);
            insert_ws_nodes(&mut ws_added, &m.added_nodes, m.added_to_ws, m.round, pct);
            insert_ws_nodes(&mut ws_moved, &m.moved_nodes, m.moved_to_ws, m.round, pct);
            insert_ws_nodes(
                &mut ws_moved,
                &m.secondary_moved_nodes,
                m.secondary_moved_to_ws,
                m.round,
                pct,
            );
        }
    }

    let set0_main: BTreeSet<u32> = allocated
        .iter()
        .filter(|(nid, ws)| {
            **ws == 0
                && inp.graph.node(**nid).is_some_and(|n| {
                    n.ascendancy_id.is_none() && !n.is_start_node() && !n.is_blighted
                })
        })
        .map(|(&nid, _)| nid)
        .collect();
    let grants = EngineTreeGrants::infer_from_tree_with_strict(
        inp.graph,
        inp.final_spec,
        inp.strict_ws_pool,
    );
    let main_roots: BTreeSet<u32> = inp
        .graph
        .class(&inp.final_spec.character.class)
        .map(|c| {
            inp.graph
                .main_roots(c.start_node_id, &grants.alternate_class_start_nodes)
                .into_iter()
                .collect()
        })
        .unwrap_or_default();

    let asc_id =
        (!inp.ascendancy.ascendancy_id.is_empty()).then_some(inp.ascendancy.ascendancy_id.as_str());
    let cls_opt = (!inp.final_spec.character.class.trim().is_empty())
        .then_some(inp.final_spec.character.class.as_str());
    let asc_source = match inp.ascendancy.mode {
        AscendancyMode::FromSpec => "from_spec",
        AscendancyMode::Enumerate => "enumerate",
    };

    let mut nodes = BTreeMap::new();
    for (&nid, &ws) in &allocated {
        let resolved = inp.graph.resolve_node_ref(nid, cls_opt, asc_id);
        let name = resolved
            .or_else(|| inp.graph.node(nid))
            .map(|n| n.name.clone())
            .unwrap_or_else(|| format!("Node #{nid}"));
        let is_asc = resolved.is_some_and(|n| n.ascendancy_id.is_some());
        let is_free = resolved.is_some_and(|n| n.is_free && n.ascendancy_id.is_none());
        let is_landmark =
            resolved.is_some_and(|n| n.is_notable || n.is_keystone || n.is_jewel_socket);
        let is_generic = resolved.is_some_and(|n| n.is_generic_attribute);
        let greedy_step = last_greedy.get(&nid).copied();

        let attach_attr = |reason: &mut NodeReason| {
            if is_generic && let Some(code) = spec_node_attribute(inp.final_spec, nid) {
                reason.attribute = Some(code.to_string());
                reason.attribute_by = Some(classify_attribute_by(
                    &inp,
                    nid,
                    code,
                    greedy_step.is_some(),
                ));
            }
        };
        let attach_serves = |reason: &mut NodeReason| {
            if ws == 0 && !is_landmark {
                let (serves, serves_count) =
                    compute_serves(inp.graph, &main_roots, &set0_main, &all_req, nid);
                reason.serves = serves;
                reason.serves_count = serves_count;
            }
        };

        let reason = if is_asc {
            let mut r = base_reason(name, ReasonKind::Ascendancy, ws);
            r.source = Some(asc_source.to_string());
            r
        } else if base_req.contains(&nid) {
            let mut r = base_reason(name, ReasonKind::Required, ws);
            r.source = Some("spec".to_string());
            attach_serves(&mut r);
            attach_attr(&mut r);
            r
        } else if extra_req.contains(&nid) {
            let mut r = base_reason(name, ReasonKind::Required, ws);
            r.source = Some("cli".to_string());
            attach_serves(&mut r);
            attach_attr(&mut r);
            r
        } else if is_free {
            base_reason(name, ReasonKind::Quest, ws)
        } else if ws > 0
            && let Some(m) = ws_added.get(&nid)
            && m.to_ws == ws
        {
            let mut r = base_reason(name, ReasonKind::WsSplit, ws);
            r.ws_move = Some(m.clone());
            attach_attr(&mut r);
            r
        } else if let Some(step) = greedy_step {
            if step.target_node_id == nid {
                let mut r = base_reason(name, ReasonKind::Greedy, ws);
                r.step = Some(step.step);
                r.target_kind = Some(step.target_kind);
                r.tier = Some(step.priority_tier);
                r.cost = Some(step.point_cost);
                r.per_pt = Some(PerPointGains {
                    barrier: round_decimals(step.barrier_reduction_per_point, 4),
                    dps: round_decimals(step.dps_gain_per_point, 1),
                    ehp: round_decimals(step.ehp_gain_per_point, 1),
                });
                r.terms = step.terms.clone();
                r.ws_move = ws_moved.get(&nid).cloned();
                r
            } else {
                let mut r = base_reason(name, ReasonKind::Travel, ws);
                r.step = Some(step.step);
                r.target = Some(step.target_node_id);
                attach_serves(&mut r);
                attach_attr(&mut r);
                r.ws_move = ws_moved.get(&nid).cloned();
                r
            }
        } else if backbone_main.contains(&nid) {
            let mut r = base_reason(name, ReasonKind::Backbone, ws);
            attach_serves(&mut r);
            attach_attr(&mut r);
            r
        } else {
            base_reason(name, ReasonKind::Unexplained, ws)
        };
        nodes.insert(nid, reason);
    }

    PickProvenance {
        schema: PROVENANCE_SCHEMA,
        run: inp.run,
        nodes,
    }
}
