use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::config::UpstreamPins;
use crate::eval::InputFormat;
use crate::guardrails::{
    AuditReport, AuditResources, CANONICAL_MILESTONES, canonical_milestone_index,
};
use crate::pob::{AttributeChoice, PobSupervisor};

use super::attrs_types::{GenericAttrNode, build_assignment_map, collect_allocated_generic_nodes};
use super::greedy::ObjectiveMetrics;
use super::staged_attrs_eval::{
    AttrDeficitSummary, apply_attr_flip, attr_code, attr_index, audit_derived_act, audit_milestone,
    extract_attr_deficits, rank_candidates_for_target,
};
use super::staged_audit::{ATTRIBUTE_REQUIREMENT_CODES, StagedAudit};

/// Generic attribute node flip accepted so an earlier staged milestone meets its attribute requirements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedAttributeFlip {
    pub node: u32,
    pub from: String,
    pub to: String,
    pub act: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requirement: Option<String>,
}

pub(super) struct StagedAttrRepairParams<'a> {
    pub res: AuditResources<'a>,
    pub source: &'a str,
    pub input_format: InputFormat,
    pub profile: &'a str,
    pub target_milestone: &'a str,
    pub strict_ws_pool: bool,
    pub upstream: &'a UpstreamPins,
    pub kept_attribute_nodes: &'a BTreeSet<u32>,
}

pub(super) struct StagedAttrRepairOutcome {
    pub spec: BuildSpec,
    pub flips: Vec<StagedAttributeFlip>,
}

pub(super) fn staged_audits_need_attr_repair(staged: &[StagedAudit]) -> bool {
    staged.iter().any(|s| {
        s.errors
            .iter()
            .any(|e| ATTRIBUTE_REQUIREMENT_CODES.contains(&e.code.as_str()))
    })
}

pub(super) fn format_staged_repair_note(
    flips: &[StagedAttributeFlip],
    target_milestone: &str,
    before: &ObjectiveMetrics,
    after: &ObjectiveMetrics,
) -> String {
    let mut acts: Vec<&str> = Vec::new();
    for flip in flips {
        if !acts.contains(&flip.act.as_str()) {
            acts.push(flip.act.as_str());
        }
    }
    let noun = if flips.len() == 1 { "node" } else { "nodes" };
    let pct = |a: f64, b: f64| {
        if a.abs() <= 1e-9 || !a.is_finite() || !b.is_finite() {
            "n/a".to_string()
        } else {
            format!("{:+.1}%", ((b - a) / a) * 100.0)
        }
    };
    format!(
        "Stage 7c flipped {} generic attribute {noun} for {}: {} FullDPS {}, TotalEHP {}",
        flips.len(),
        acts.join(", "),
        target_milestone,
        pct(before.boss_full_dps, after.boss_full_dps),
        pct(before.total_ehp, after.total_ehp),
    )
}

pub(super) fn repair_staged_attributes(
    sup: &mut PobSupervisor,
    p: &StagedAttrRepairParams<'_>,
    initial_spec: &BuildSpec,
    initial_target_audit: &AuditReport,
    initial_clear_floor_met: bool,
) -> Result<StagedAttrRepairOutcome> {
    let Some(target_idx) = canonical_milestone_index(p.target_milestone) else {
        return Ok(StagedAttrRepairOutcome {
            spec: initial_spec.clone(),
            flips: Vec::new(),
        });
    };
    let mut current_spec = initial_spec.clone();
    let mut target_passed = initial_target_audit.passed;
    let mut target_deficits = extract_attr_deficits(initial_target_audit);
    let alloc_pos: BTreeMap<u32, usize> = current_spec
        .tree
        .allocation_order
        .iter()
        .enumerate()
        .map(|(i, &id)| (id, i))
        .collect();
    let mut flips = Vec::new();
    let mut act_deficits_by_idx: BTreeMap<usize, AttrDeficitSummary> = BTreeMap::new();
    let mut act_prefix_by_idx: BTreeMap<usize, BTreeSet<u32>> = BTreeMap::new();

    for (act_idx, &act_name) in CANONICAL_MILESTONES[..target_idx].iter().enumerate() {
        if !p.res.milestones.milestones.contains_key(act_name) {
            continue;
        }
        let (act_report, prefix_nodes) =
            audit_derived_act(sup, p, &current_spec, act_idx, act_name)?;
        let mut act_deficits = extract_attr_deficits(&act_report);
        act_prefix_by_idx.insert(act_idx, prefix_nodes);
        act_deficits_by_idx.insert(act_idx, act_deficits.clone());

        while act_deficits.has_any() {
            let generic_all = collect_allocated_generic_nodes(p.res.graph, &current_spec);
            let assignments = build_assignment_map(&current_spec, &generic_all);
            let prefix_nodes = &act_prefix_by_idx[&act_idx];
            let mut accepted = false;
            for to_attr in act_deficits.ordered_attrs() {
                let candidates: Vec<GenericAttrNode> = generic_all
                    .iter()
                    .copied()
                    .filter(|n| {
                        prefix_nodes.contains(&n.node_id)
                            && !p.kept_attribute_nodes.contains(&n.node_id)
                            && assignments.get(&n.node_id) != Some(&to_attr)
                    })
                    .collect();
                let ranked = rank_candidates_for_target(
                    sup,
                    p,
                    &current_spec,
                    &candidates,
                    to_attr,
                    &alloc_pos,
                    initial_clear_floor_met,
                )?;
                for cand in ranked {
                    let from_attr = assignments
                        .get(&cand.node_id)
                        .copied()
                        .unwrap_or(AttributeChoice::Strength);
                    let trial_spec = apply_attr_flip(&current_spec, cand.node_id, to_attr);
                    let act_after = extract_attr_deficits(
                        &audit_derived_act(sup, p, &trial_spec, act_idx, act_name)?.0,
                    );
                    if !act_after.improved_for(&act_deficits, to_attr)
                        || act_after.other_regressed_vs(&act_deficits, to_attr)
                    {
                        continue;
                    }
                    let Some(earlier_updates) = check_earlier_acts(
                        sup,
                        p,
                        &trial_spec,
                        act_idx,
                        cand.node_id,
                        &act_prefix_by_idx,
                        &act_deficits_by_idx,
                    )?
                    else {
                        continue;
                    };
                    let target_after = audit_milestone(sup, p, &trial_spec, p.target_milestone)?;
                    let target_after_deficits = extract_attr_deficits(&target_after);
                    if !target_after.tree_legality.legal
                        || (target_passed && !target_after.passed)
                        || target_after_deficits.regressed_vs(&target_deficits)
                    {
                        continue;
                    }
                    let requirement = act_deficits.req_names[attr_index(to_attr)].clone();
                    current_spec = trial_spec;
                    act_deficits = act_after.clone();
                    act_deficits_by_idx.insert(act_idx, act_after);
                    for (prev_idx, prev_after) in earlier_updates {
                        act_deficits_by_idx.insert(prev_idx, prev_after);
                    }
                    target_passed = target_after.passed;
                    target_deficits = target_after_deficits;
                    flips.push(StagedAttributeFlip {
                        node: cand.node_id,
                        from: attr_code(from_attr).to_string(),
                        to: attr_code(to_attr).to_string(),
                        act: act_name.to_string(),
                        requirement,
                    });
                    accepted = true;
                    break;
                }
                if accepted {
                    break;
                }
            }
            if !accepted {
                break;
            }
        }
    }
    Ok(StagedAttrRepairOutcome {
        spec: current_spec,
        flips,
    })
}

fn check_earlier_acts(
    sup: &mut PobSupervisor,
    p: &StagedAttrRepairParams<'_>,
    trial_spec: &BuildSpec,
    act_idx: usize,
    node_id: u32,
    act_prefix_by_idx: &BTreeMap<usize, BTreeSet<u32>>,
    act_deficits_by_idx: &BTreeMap<usize, AttrDeficitSummary>,
) -> Result<Option<Vec<(usize, AttrDeficitSummary)>>> {
    let mut updates = Vec::new();
    for (prev_idx, &prev_name) in CANONICAL_MILESTONES[..act_idx].iter().enumerate() {
        if !act_prefix_by_idx
            .get(&prev_idx)
            .is_some_and(|nodes| nodes.contains(&node_id))
        {
            continue;
        }
        let prev_after =
            extract_attr_deficits(&audit_derived_act(sup, p, trial_spec, prev_idx, prev_name)?.0);
        if prev_after.regressed_vs(&act_deficits_by_idx[&prev_idx]) {
            return Ok(None);
        }
        updates.push((prev_idx, prev_after));
    }
    Ok(Some(updates))
}
