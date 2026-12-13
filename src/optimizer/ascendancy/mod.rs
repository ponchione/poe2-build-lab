mod branches;
mod enumerate;
mod phase_b;
mod scoring;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use anyhow::{Context, Result, bail};

use crate::buildspec::BuildSpec;
use crate::db::{CoverageOverallStatus, IndexDb, summarize_coverage};
use crate::guardrails::{GuardrailProfile, MilestoneProfile, OutputKeyRegistry};
use crate::pob::PobSupervisor;
use crate::tree::{AscendancyTreeInfo, PassiveGraph, SteinerOptions, solve_steiner_backbone};

use super::greedy;
use super::types::{AscendancyMode, AscendancyStageOptions, AscendancyStageReport};
use enumerate::enumerate_ascendancy_candidates_with_locks;
use scoring::{AscScoringContext, score_ascendancy_candidates};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct AscCandidate {
    pub nodes: Vec<u32>,
    pub variants: BTreeMap<u32, u32>,
    pub points_used: u32,
}

/// Resolves Stage 1 Ascendancy (§6.10 step 1):
/// - `FromSpec`: validates and preserves the spec's existing ascendancy allocation + any required
///   ascendancy nodes.
/// - `Enumerate`: enumerates maximal legal connected ascendancy subtrees up to `milestone.ascendancy_points`
///   containing all required ascendancy terminals, scores them in PoB2, and updates `spec` with the
///   highest-scoring legal allocation.
#[allow(clippy::too_many_arguments)]
pub fn resolve_ascendancy_stage(
    graph: &PassiveGraph,
    db: &IndexDb,
    spec: &mut BuildSpec,
    milestone: &MilestoneProfile,
    guardrail_profile: &GuardrailProfile,
    keys: &OutputKeyRegistry,
    sup: &mut PobSupervisor,
    opts: &AscendancyStageOptions,
) -> Result<AscendancyStageReport> {
    let started = Instant::now();
    let milestone_ctx = milestone.to_milestone_context();
    let asc_cap = u32::from(milestone.ascendancy_points.min(8));

    if spec.character.ascendancy.trim().is_empty() {
        return Ok(AscendancyStageReport {
            mode: opts.mode,
            ascendancy_id: String::new(),
            ascendancy_name: None,
            points_cap: asc_cap,
            points_used: 0,
            selected_nodes: Vec::new(),
            selected_variants: BTreeMap::new(),
            candidates_enumerated: 0,
            candidates_evaluated: 0,
            skipped_unverified_nodes: 0,
            duration_ms: started.elapsed().as_millis() as u64,
            notes: vec!["character has no ascendancy selected; skipped Stage 1".to_string()],
        });
    }

    let class_info = graph
        .class(&spec.character.class)
        .ok_or_else(|| anyhow::anyhow!("unknown class '{}'", spec.character.class))?;
    let asc_info = graph
        .ascendancy(&spec.character.ascendancy)
        .ok_or_else(|| anyhow::anyhow!("unknown ascendancy '{}'", spec.character.ascendancy))?;
    if asc_info.class_name != class_info.name {
        bail!(
            "ascendancy '{}' belongs to class '{}', not '{}'",
            asc_info.id,
            asc_info.class_name,
            class_info.name
        );
    }

    if opts.mode == AscendancyMode::FromSpec || asc_cap == 0 {
        let mut selected_nodes: Vec<u32> = spec
            .tree
            .nodes
            .iter()
            .copied()
            .filter(|&nid| {
                graph.node(nid).is_some_and(|n| {
                    !n.is_unallocatable()
                        && !n.is_blighted
                        && !n.is_ascendancy_start
                        && graph.node_belongs_to_ascendancy(n, asc_info)
                })
            })
            .collect();
        selected_nodes.sort_unstable();
        selected_nodes.dedup();
        let points_used = ascendancy_point_cost(graph, &selected_nodes);
        let selected_variants: BTreeMap<u32, u32> = spec
            .tree
            .variants
            .iter()
            .filter(|&(&nid, _)| selected_nodes.contains(&nid))
            .map(|(&k, &v)| (k, v))
            .collect();
        let mut notes = Vec::new();
        if opts.mode == AscendancyMode::Enumerate && asc_cap == 0 {
            notes.push(format!(
                "milestone '{}' allows 0 ascendancy points; skipped ascendancy enumeration",
                milestone.name
            ));
        }
        return Ok(AscendancyStageReport {
            mode: opts.mode,
            ascendancy_id: asc_info.id.clone(),
            ascendancy_name: Some(asc_info.name.clone()),
            points_cap: asc_cap,
            points_used,
            selected_nodes,
            selected_variants,
            candidates_enumerated: 0,
            candidates_evaluated: 0,
            skipped_unverified_nodes: 0,
            duration_ms: started.elapsed().as_millis() as u64,
            notes,
        });
    }

    let mut req_only_spec = spec.clone();
    req_only_spec.tree.nodes.retain(|&nid| {
        graph
            .node(nid)
            .is_none_or(|n| !graph.node_belongs_to_ascendancy(n, asc_info))
    });
    let req_backbone = solve_steiner_backbone(
        graph,
        &req_only_spec,
        &milestone_ctx,
        &SteinerOptions {
            blocked_nodes: opts.blocked_nodes.clone(),
            preserve_existing_ascendancy: false,
            strict_ws_pool: opts.strict_ws_pool,
            enforce_budget: true,
            ..Default::default()
        },
    )
    .context("failed to solve required ascendancy seed for Stage 1 enumeration")?;

    let req_asc_set: BTreeSet<u32> = req_backbone.ascendancy_nodes.iter().copied().collect();
    let (allowed_asc_nodes, skipped_unverified) = collect_eligible_ascendancy_nodes(
        graph,
        db,
        asc_info,
        &req_asc_set,
        &opts.blocked_nodes,
        opts.include_unverified_nodes,
    )?;

    let initial_variants: BTreeMap<u32, u32> = spec
        .tree
        .variants
        .iter()
        .filter(|&(&nid, _)| req_asc_set.contains(&nid))
        .map(|(&k, &v)| (k, v))
        .collect();

    let mut req_seed_variants = initial_variants.clone();
    for &nid in &req_asc_set {
        if let Some(node) = graph.node(nid)
            && node.is_multiple_choice_variant
            && !req_seed_variants.contains_key(&nid)
            && let Some(eff) = node.variant_effects.iter().min_by_key(|e| e.effect_id)
        {
            req_seed_variants.insert(nid, eff.effect_id);
        }
    }

    let candidates = enumerate_ascendancy_candidates_with_locks(
        graph,
        asc_info,
        &req_asc_set,
        &initial_variants,
        &req_seed_variants,
        &allowed_asc_nodes,
        asc_cap,
        opts.max_candidates.max(1),
    );

    let candidates_enumerated = candidates.len();
    let mut notes = Vec::new();
    if candidates.is_empty() {
        notes.push(
            "no legal fully-parsed ascendancy candidates found; kept existing spec ascendancy"
                .to_string(),
        );
        return Ok(AscendancyStageReport {
            mode: opts.mode,
            ascendancy_id: asc_info.id.clone(),
            ascendancy_name: Some(asc_info.name.clone()),
            points_cap: asc_cap,
            points_used: req_backbone.ascendancy_point_cost,
            selected_nodes: req_backbone.ascendancy_nodes,
            selected_variants: req_seed_variants,
            candidates_enumerated: 0,
            candidates_evaluated: 0,
            skipped_unverified_nodes: skipped_unverified,
            duration_ms: started.elapsed().as_millis() as u64,
            notes,
        });
    }

    let base_backbone_spec = req_backbone.apply_to_spec(&req_only_spec, graph);
    let floors = guardrail_profile.survivability_for_milestone(&milestone.name)?;
    let has_claimed_mana =
        greedy::spec_has_claimed_mana_sustain(&base_backbone_spec, guardrail_profile);

    let scoring_ctx = AscScoringContext {
        graph,
        asc_info,
        base_backbone_spec: &base_backbone_spec,
        milestone_ctx: &milestone_ctx,
        guardrail_profile,
        floors,
        keys,
        req_asc_set: &req_asc_set,
        req_seed_variants: &req_seed_variants,
        has_claimed_mana,
        strict_ws_pool: opts.strict_ws_pool,
    };
    let (best_cand, candidates_evaluated) =
        score_ascendancy_candidates(&scoring_ctx, sup, &candidates)?;

    let winner = best_cand.ok_or_else(|| {
        anyhow::anyhow!(
            "Stage 1 ascendancy enumeration failed to evaluate any legal candidate for '{}'",
            asc_info.id
        )
    })?;

    apply_ascendancy_candidate_to_spec(graph, asc_info, spec, winner);

    if skipped_unverified > 0 {
        notes.push(format!(
            "excluded {skipped_unverified} ascendancy node(s) with partial/unparsed PoB2 coverage from enumeration"
        ));
    }

    Ok(AscendancyStageReport {
        mode: opts.mode,
        ascendancy_id: asc_info.id.clone(),
        ascendancy_name: Some(asc_info.name.clone()),
        points_cap: asc_cap,
        points_used: winner.points_used,
        selected_nodes: winner.nodes.clone(),
        selected_variants: winner.variants.clone(),
        candidates_enumerated,
        candidates_evaluated,
        skipped_unverified_nodes: skipped_unverified,
        duration_ms: started.elapsed().as_millis() as u64,
        notes,
    })
}

pub(super) fn ascendancy_point_cost(graph: &PassiveGraph, nodes: &[u32]) -> u32 {
    nodes
        .iter()
        .filter(|&&nid| {
            graph
                .node(nid)
                .is_some_and(|n| !n.is_free && !n.is_multiple_choice_option && !n.is_start_node())
        })
        .count() as u32
}

fn collect_eligible_ascendancy_nodes(
    graph: &PassiveGraph,
    db: &IndexDb,
    asc: &AscendancyTreeInfo,
    required: &BTreeSet<u32>,
    blocked: &BTreeSet<u32>,
    include_unverified: bool,
) -> Result<(BTreeSet<u32>, usize)> {
    let mut allowed = BTreeSet::new();
    let mut skipped_unverified = 0usize;
    allowed.insert(asc.start_node_id);

    for (&nid, node) in graph.nodes() {
        if nid == asc.start_node_id || !graph.node_belongs_to_ascendancy(node, asc) {
            continue;
        }
        if node.is_unallocatable() || node.is_blighted || blocked.contains(&nid) {
            continue;
        }
        if required.contains(&nid) {
            allowed.insert(nid);
            continue;
        }
        if !include_unverified {
            let id_str = nid.to_string();
            let mut cov = db.entity_coverage("passive", &id_str, &asc.id)?;
            if cov.is_empty() {
                cov = db.entity_coverage("passive", &id_str, "")?;
            }
            let (status, _) = summarize_coverage(&cov);
            if !matches!(
                status,
                CoverageOverallStatus::Full | CoverageOverallStatus::NoLines
            ) {
                skipped_unverified += 1;
                continue;
            }
        }
        allowed.insert(nid);
    }

    Ok((allowed, skipped_unverified))
}

pub(super) fn apply_ascendancy_candidate_to_spec(
    graph: &PassiveGraph,
    asc: &AscendancyTreeInfo,
    spec: &mut BuildSpec,
    cand: &AscCandidate,
) {
    spec.tree.nodes.retain(|&nid| {
        graph
            .node(nid)
            .is_none_or(|n| !graph.node_belongs_to_ascendancy(n, asc))
    });
    spec.tree.nodes.extend(cand.nodes.iter().copied());
    spec.tree.nodes.sort_unstable();
    spec.tree.nodes.dedup();

    spec.tree.variants.retain(|&nid, _| {
        graph
            .node(nid)
            .is_none_or(|n| !graph.node_belongs_to_ascendancy(n, asc))
    });
    spec.tree
        .variants
        .extend(cand.variants.iter().map(|(&k, &v)| (k, v)));
}
