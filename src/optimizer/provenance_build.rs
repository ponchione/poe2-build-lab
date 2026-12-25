use std::collections::{BTreeMap, BTreeSet};

use crate::buildspec::{AttributeOverrides, BuildSpec};
use crate::config::utc_now_iso8601;
use crate::pob::headline::round_to;
use crate::tree::{EngineTreeGrants, PassiveGraph, SteinerBackbone, WeaponSetSplitReport};

use super::attr_prune_types::{AttrPruneReport, AttrPruneVerdict};
use super::attrs::AttributeSolverResult;
use super::greedy_fast::collect_connected_subset;
use super::greedy_report::{GreedyFillResult, GreedyStepRecord};
use super::greedy_support::{main_tree_roots, set0_main_nodes};
use super::provenance::{
    AttributeBy, DroppedPick, NodeReason, POE2LAB_GIT_REV, PROVENANCE_SCHEMA, PerPointGains,
    PickProvenance, ProvenanceRun, ReasonKind, RunOptions, RunTool, WsMove, allocated_weapon_sets,
    override_node_attribute, spec_node_attribute,
};
use super::stages::{TreeStagesConfig, TreeStagesHeader};
use super::types::{AscendancyMode, AscendancyStageReport};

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
        seed: cfg.search.seed,
        exploration_noise: cfg.search.exploration_noise,
        profile: header.effective_profile_name.clone(),
        milestone: header.effective_milestone.clone(),
        poe2lab_rev: POE2LAB_GIT_REV.to_string(),
        upstream: header.upstream.clone(),
        pob2_version: header.worker_hello.as_ref().map(|h| h.pob2_version.clone()),
        options: RunOptions {
            extra_required: cfg.search.extra_required.to_vec(),
            blocked_nodes: cfg.search.blocked_nodes.iter().copied().collect(),
            ascendancy_mode: cfg.search.ascendancy_mode,
            max_bundle_cost: cfg.search.max_bundle_cost,
            max_candidates_per_step: cfg.search.max_candidates_per_step,
            max_main_points: cfg.search.max_main_points,
            allow_keystones: cfg.search.allow_keystones,
            fill_remaining_small_nodes: cfg.search.fill_remaining_small_nodes,
            benchmark_jewel: cfg.search.benchmark_jewel.clone(),
            strict_ws_pool: cfg.search.strict_ws_pool,
            allow_unverified: cfg.search.allow_unverified,
            run_weapon_set_split: cfg.run_weapon_set_split,
            apply_top_anoint,
        },
        audit: None,
        anoint: None,
        dropped: Vec::new(),
        staged: Vec::new(),
        staged_attribute_flips: Vec::new(),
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
    pub attr_prune: Option<&'a AttrPruneReport>,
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
    refill_attrs: Option<&AttributeOverrides>,
) -> AttributeBy {
    if inp
        .run
        .staged_attribute_flips
        .iter()
        .rev()
        .any(|f| f.node == node_id && f.to == final_attr)
    {
        return AttributeBy::Staged;
    }
    if let Some(attr_res) = inp.attributes {
        if spec_node_attribute(&attr_res.spec, node_id) != Some(final_attr) {
            return AttributeBy::StarterReconcile;
        }
        if let Some(ra) = refill_attrs {
            return if override_node_attribute(ra, node_id) == Some(final_attr) {
                AttributeBy::Greedy
            } else {
                AttributeBy::Attributes
            };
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
        ..Default::default()
    }
}

struct StepEntry<'a> {
    rec: &'a GreedyStepRecord,
    replaces: Option<u32>,
    refill_attrs: Option<&'a AttributeOverrides>,
}

fn collect_dropped_and_refills<'a>(
    prune: &'a AttrPruneReport,
    last_greedy: &mut BTreeMap<u32, StepEntry<'a>>,
) -> Vec<DroppedPick> {
    let mut dropped = Vec::new();
    for t in &prune.trials {
        if t.verdict != AttrPruneVerdict::Accepted {
            continue;
        }
        let mut refill_targets = Vec::new();
        for step in &t.refill_steps {
            if !refill_targets.contains(&step.target_node_id) {
                refill_targets.push(step.target_node_id);
            }
            for &nid in &step.added_nodes {
                last_greedy.insert(
                    nid,
                    StepEntry {
                        rec: step,
                        replaces: Some(t.node_id),
                        refill_attrs: Some(&t.refill_attributes),
                    },
                );
            }
        }
        let cand = prune.candidates.iter().find(|c| c.node_id == t.node_id);
        dropped.push(DroppedPick {
            node_id: t.node_id,
            name: cand
                .map(|c| c.name.clone())
                .unwrap_or_else(|| format!("Node #{}", t.node_id)),
            step: cand.map(|c| c.step).unwrap_or(0),
            terms: cand.map(|c| c.terms.clone()).unwrap_or_default(),
            removed_nodes: t.removed_nodes.clone(),
            freed_points: t.freed_points,
            refill_targets,
            full_dps_pct: t.full_dps_pct,
            total_ehp_pct: t.total_ehp_pct,
        });
    }
    dropped
}

pub(super) fn build_pick_provenance(mut inp: ProvenanceInputs<'_>) -> PickProvenance {
    let allocated = allocated_weapon_sets(inp.final_spec);
    let base_req: BTreeSet<u32> = inp.base_spec.tree.required.iter().copied().collect();
    let all_req: BTreeSet<u32> = base_req.iter().chain(inp.extra_required).copied().collect();
    let backbone_main: BTreeSet<u32> = inp.backbone.main_nodes.iter().copied().collect();

    let mut last_greedy: BTreeMap<u32, StepEntry<'_>> = BTreeMap::new();
    if let Some(fill) = inp.greedy_fill {
        for step in &fill.steps {
            for &nid in &step.added_nodes {
                last_greedy.insert(
                    nid,
                    StepEntry {
                        rec: step,
                        replaces: None,
                        refill_attrs: None,
                    },
                );
            }
        }
    }
    if let Some(prune) = inp.attr_prune {
        inp.run.dropped = collect_dropped_and_refills(prune, &mut last_greedy);
    }

    let mut ws_added: BTreeMap<u32, WsMove> = BTreeMap::new();
    let mut ws_moved: BTreeMap<u32, WsMove> = BTreeMap::new();
    if let Some(split) = inp.weapon_set_split {
        for m in &split.moves {
            let pct = round_to(m.net_dps_gain_pct, 2);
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

    let set0_main = set0_main_nodes(inp.graph, inp.final_spec);
    let grants = EngineTreeGrants::infer_from_tree_with_strict(
        inp.graph,
        inp.final_spec,
        inp.strict_ws_pool,
    );
    let main_roots = main_tree_roots(inp.graph, inp.final_spec, &grants);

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
        let greedy_entry = last_greedy.get(&nid);

        let attach_attr = |reason: &mut NodeReason| {
            if is_generic && let Some(code) = spec_node_attribute(inp.final_spec, nid) {
                reason.attribute = Some(code.to_string());
                reason.attribute_by = Some(classify_attribute_by(
                    &inp,
                    nid,
                    code,
                    greedy_entry.is_some(),
                    greedy_entry.and_then(|e| e.refill_attrs),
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

        let mut reason = if is_asc {
            let mut r = base_reason(name, ReasonKind::Ascendancy, ws);
            r.source = Some(asc_source.to_string());
            r
        } else if all_req.contains(&nid) {
            let mut r = base_reason(name, ReasonKind::Required, ws);
            let source = if base_req.contains(&nid) {
                "spec"
            } else {
                "cli"
            };
            r.source = Some(source.to_string());
            attach_serves(&mut r);
            r
        } else if is_free {
            base_reason(name, ReasonKind::Quest, ws)
        } else if ws > 0
            && let Some(m) = ws_added.get(&nid)
            && m.to_ws == ws
        {
            let mut r = base_reason(name, ReasonKind::WsSplit, ws);
            r.ws_move = Some(m.clone());
            r
        } else if let Some(entry) = greedy_entry {
            let step = entry.rec;
            let mut r = if step.target_node_id == nid {
                let mut r = base_reason(name, ReasonKind::Greedy, ws);
                r.target_kind = Some(step.target_kind);
                r.tier = Some(step.priority_tier);
                r.cost = Some(step.point_cost);
                r.per_pt = Some(PerPointGains {
                    barrier: round_to(step.barrier_reduction_per_point, 4),
                    dps: round_to(step.dps_gain_per_point, 1),
                    ehp: round_to(step.ehp_gain_per_point, 1),
                });
                r.terms = step.terms.clone();
                r
            } else {
                let mut r = base_reason(name, ReasonKind::Travel, ws);
                r.target = Some(step.target_node_id);
                attach_serves(&mut r);
                r
            };
            r.source = entry.replaces.map(|_| "attr_prune".to_string());
            r.replaces = entry.replaces;
            r.step = Some(step.step);
            r.ws_move = ws_moved.get(&nid).cloned();
            r
        } else if backbone_main.contains(&nid) {
            let mut r = base_reason(name, ReasonKind::Backbone, ws);
            attach_serves(&mut r);
            r
        } else {
            base_reason(name, ReasonKind::Unexplained, ws)
        };
        attach_attr(&mut reason);
        nodes.insert(nid, reason);
    }

    PickProvenance {
        schema: PROVENANCE_SCHEMA,
        run: inp.run,
        nodes,
    }
}
