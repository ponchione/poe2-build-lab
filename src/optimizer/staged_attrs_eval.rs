use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};

use crate::buildspec::{BuildSpec, buildspec_to_xml};
use crate::guardrails::{
    AuditContext, AuditFinding, AuditOptions, AuditReport, FindingSeverity, MilestoneStageContext,
    WeaponSetResourceReport, active_weapon_sets_for_spec, audit_spec_with_eval_and_context,
    derive_milestone_variant,
};
use crate::pob::{AttributeChoice, PobSupervisor};

use super::attrs::{AttrEvalCtx, evaluate_initial_attr_state};
use super::attrs_delta::{AttrDeltaContext, AttrDeltaParams, eval_attr_trials_batched};
use super::attrs_types::{
    ATTR_EPS, GenericAttrNode, attr_rank, build_assignment_map, collect_allocated_generic_nodes,
    compare_objective_metrics,
};
use super::greedy::{
    ObjectiveMetrics, boss_scoring_spec, spec_has_claimed_life_sustain,
    spec_has_claimed_mana_sustain,
};
use super::output_proj::validate_objective_keys;
use super::staged_attrs::StagedAttrRepairParams;
use super::staged_audit::ATTRIBUTE_REQUIREMENT_CODES;

const ALL_ATTRS: [AttributeChoice; 3] = [
    AttributeChoice::Strength,
    AttributeChoice::Dexterity,
    AttributeChoice::Intelligence,
];

pub(super) fn attr_code(attr: AttributeChoice) -> &'static str {
    match attr {
        AttributeChoice::Strength => "str",
        AttributeChoice::Dexterity => "dex",
        AttributeChoice::Intelligence => "int",
    }
}

pub(super) fn attr_index(attr: AttributeChoice) -> usize {
    match attr {
        AttributeChoice::Strength => 0,
        AttributeChoice::Dexterity => 1,
        AttributeChoice::Intelligence => 2,
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct AttrDeficitSummary {
    shortfalls: [f64; 3],
    warnings: [usize; 3],
    pub(super) req_names: [Option<String>; 3],
    total_attr_errors: usize,
}

impl AttrDeficitSummary {
    pub(super) fn has_any(&self) -> bool {
        self.shortfalls.iter().any(|&v| v > ATTR_EPS)
            || self.warnings.iter().any(|&v| v > 0)
            || self.total_attr_errors > 0
    }

    pub(super) fn ordered_attrs(&self) -> Vec<AttributeChoice> {
        let mut attrs: Vec<AttributeChoice> = ALL_ATTRS
            .into_iter()
            .filter(|&a| {
                let i = attr_index(a);
                self.shortfalls[i] > ATTR_EPS || self.warnings[i] > 0
            })
            .collect();
        attrs.sort_by(|&a, &b| {
            let (ia, ib) = (attr_index(a), attr_index(b));
            self.shortfalls[ib]
                .total_cmp(&self.shortfalls[ia])
                .then_with(|| self.warnings[ib].cmp(&self.warnings[ia]))
                .then_with(|| attr_rank(a).cmp(&attr_rank(b)))
        });
        attrs
    }

    pub(super) fn improved_for(&self, prev: &Self, attr: AttributeChoice) -> bool {
        let i = attr_index(attr);
        self.shortfalls[i] + ATTR_EPS < prev.shortfalls[i]
            || (self.shortfalls[i] <= prev.shortfalls[i] + ATTR_EPS
                && self.warnings[i] < prev.warnings[i])
    }

    pub(super) fn other_regressed_vs(&self, prev: &Self, target: AttributeChoice) -> bool {
        ALL_ATTRS.into_iter().filter(|&a| a != target).any(|a| {
            let i = attr_index(a);
            self.shortfalls[i] > prev.shortfalls[i] + ATTR_EPS
                || self.warnings[i] > prev.warnings[i]
        })
    }

    pub(super) fn regressed_vs(&self, prev: &Self) -> bool {
        (0..3).any(|i| {
            self.shortfalls[i] > prev.shortfalls[i] + ATTR_EPS
                || self.warnings[i] > prev.warnings[i]
        }) || self.total_attr_errors > prev.total_attr_errors
    }
}

fn parse_warning_attr_and_name(warning: &str) -> Option<(AttributeChoice, Option<String>)> {
    let lower = warning.to_ascii_lowercase();
    for (attr, needle) in [
        (AttributeChoice::Strength, "strength requirement"),
        (AttributeChoice::Dexterity, "dexterity requirement"),
        (AttributeChoice::Intelligence, "intelligence requirement"),
    ] {
        if let Some(pos) = lower.find(needle) {
            let start = pos + needle.len();
            let name = lower[start..].strip_prefix(" of ").and_then(|_| {
                let raw = warning[start + 4..].trim().trim_end_matches('.');
                (!raw.is_empty()).then(|| raw.to_string())
            });
            return Some((attr, name));
        }
    }
    None
}

fn accumulate_ws_reports(
    summary: &mut AttrDeficitSummary,
    ws_reports: &[WeaponSetResourceReport],
) -> [usize; 3] {
    let mut warn_counts = [0usize; 3];
    for ws in ws_reports {
        summary.shortfalls[0] = summary.shortfalls[0].max((ws.req_str - ws.str_val).max(0.0));
        summary.shortfalls[1] = summary.shortfalls[1].max((ws.req_dex - ws.dex_val).max(0.0));
        summary.shortfalls[2] = summary.shortfalls[2].max((ws.req_int - ws.int_val).max(0.0));
        for warn in &ws.requirement_warnings {
            if let Some((attr, name)) = parse_warning_attr_and_name(warn) {
                let i = attr_index(attr);
                warn_counts[i] += 1;
                if summary.req_names[i].is_none() {
                    summary.req_names[i] = name;
                }
            }
        }
    }
    warn_counts
}

pub(super) fn extract_attr_deficits(report: &AuditReport) -> AttrDeficitSummary {
    let mut summary = AttrDeficitSummary::default();
    let p5_ws = report
        .pass5_resources
        .as_ref()
        .map_or(&[][..], |r| r.weapon_sets.as_slice());
    let p5_warns = accumulate_ws_reports(&mut summary, p5_ws);
    let p3_res = report
        .pass3_starter_gear
        .as_ref()
        .and_then(|p3| p3.resources.as_ref());
    let p3_warns = p3_res.map_or([0; 3], |r| {
        accumulate_ws_reports(&mut summary, &r.weapon_sets)
    });
    for i in 0..3 {
        summary.warnings[i] = p5_warns[i].max(p3_warns[i]);
    }
    let count_errs = |findings: &[AuditFinding]| {
        findings
            .iter()
            .filter(|f| {
                f.severity == FindingSeverity::Error
                    && ATTRIBUTE_REQUIREMENT_CODES.contains(&f.code.as_str())
            })
            .count()
    };
    summary.total_attr_errors =
        count_errs(&report.findings) + p3_res.map_or(0, |r| count_errs(&r.findings));
    summary
}

pub(super) fn apply_attr_flip(
    spec: &BuildSpec,
    node_id: u32,
    to_attr: AttributeChoice,
) -> BuildSpec {
    let mut next = spec.clone();
    next.tree.attributes.str.retain(|&id| id != node_id);
    next.tree.attributes.dex.retain(|&id| id != node_id);
    next.tree.attributes.int.retain(|&id| id != node_id);
    let dest = match to_attr {
        AttributeChoice::Strength => &mut next.tree.attributes.str,
        AttributeChoice::Dexterity => &mut next.tree.attributes.dex,
        AttributeChoice::Intelligence => &mut next.tree.attributes.int,
    };
    dest.push(node_id);
    dest.sort_unstable();
    next
}

pub(super) fn audit_milestone(
    sup: &mut PobSupervisor,
    p: &StagedAttrRepairParams<'_>,
    spec: &BuildSpec,
    milestone: &str,
) -> Result<AuditReport> {
    let opts = AuditOptions {
        profile: Some(p.profile.to_string()),
        milestone: Some(milestone.to_string()),
        strict_ws_pool: p.strict_ws_pool,
        skip_starter_gear: false,
    };
    let ctx = AuditContext {
        upstream: Some(p.upstream),
        export_index: None,
        skip_milestone_db_verify: true,
    };
    Ok(audit_spec_with_eval_and_context(
        sup,
        p.res,
        p.source.to_string(),
        p.input_format,
        spec,
        &opts,
        ctx,
    )
    .with_context(|| format!("staged attribute repair: audit failed for {milestone}"))?
    .report)
}

pub(super) fn audit_derived_act(
    sup: &mut PobSupervisor,
    p: &StagedAttrRepairParams<'_>,
    spec: &BuildSpec,
    act_index: usize,
    act_name: &str,
) -> Result<(AuditReport, BTreeSet<u32>)> {
    let guardrail_profile = p.res.guardrails.get(p.profile)?;
    let milestone_profile = p.res.milestones.get(act_name)?;
    let stage_ctx = MilestoneStageContext::full(
        milestone_profile,
        guardrail_profile,
        p.res.starter_profiles,
        p.res.graph,
        None,
        p.res.db,
        p.strict_ws_pool,
    );
    let staged = derive_milestone_variant(spec, None, &stage_ctx, act_index)
        .with_context(|| format!("staged attribute repair: failed to derive {act_name}"))?;
    let prefix_nodes = collect_allocated_generic_nodes(p.res.graph, &staged.spec)
        .into_iter()
        .map(|n| n.node_id)
        .collect();
    Ok((
        audit_milestone(sup, p, &staged.spec, act_name)?,
        prefix_nodes,
    ))
}

pub(super) fn rank_candidates_for_target(
    sup: &mut PobSupervisor,
    p: &StagedAttrRepairParams<'_>,
    current_spec: &BuildSpec,
    candidates: &[GenericAttrNode],
    to_attr: AttributeChoice,
    alloc_pos: &BTreeMap<u32, usize>,
    clear_floor_met_before: bool,
) -> Result<Vec<GenericAttrNode>> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    validate_objective_keys(p.res.keys)?;
    let milestone_profile = p.res.milestones.get(p.target_milestone)?;
    let milestone_ctx = milestone_profile.to_milestone_context();
    let guardrail_profile = p.res.guardrails.get(p.profile)?;
    let floors = guardrail_profile.survivability_for_milestone(p.target_milestone)?;
    let generic_all = collect_allocated_generic_nodes(p.res.graph, current_spec);
    let assignments = build_assignment_map(current_spec, &generic_all);
    let loaded_base = assignments.clone();
    let used_ws = active_weapon_sets_for_spec(current_spec);
    let has_claimed_mana = spec_has_claimed_mana_sustain(current_spec, guardrail_profile);
    let has_claimed_life = spec_has_claimed_life_sustain(current_spec, guardrail_profile);
    let boss_spec = boss_scoring_spec(current_spec);
    let boss_xml = buildspec_to_xml(&boss_spec, &milestone_ctx)
        .context("staged attribute repair: failed to render target boss XML")?;
    sup.ensure_loaded_xml(&boss_xml)
        .context("staged attribute repair: failed to load target boss XML")?;
    let eval_ctx = AttrEvalCtx {
        boss_spec: &boss_spec,
        used_ws: &used_ws,
        profile: guardrail_profile,
        floors,
        keys: p.res.keys,
        has_claimed_mana,
        has_claimed_life,
    };
    let (base_state, clear_ratio, include_minion) =
        evaluate_initial_attr_state(sup, &eval_ctx, &milestone_ctx)?;
    let delta_ctx = AttrDeltaContext::new(AttrDeltaParams {
        boss_spec: &boss_spec,
        used_ws: &used_ws,
        profile: guardrail_profile,
        floors,
        keys: p.res.keys,
        has_claimed_mana,
        clear_ratio,
        include_minion,
    });
    let trials: Vec<Vec<(GenericAttrNode, AttributeChoice)>> =
        candidates.iter().map(|&n| vec![(n, to_attr)]).collect();
    let snaps = eval_attr_trials_batched(
        sup,
        &delta_ctx,
        candidates,
        &loaded_base,
        &assignments,
        &trials,
    )?;
    let clear_floor = current_spec.objective.clear_dps_floor;
    let mut ranked: Vec<(GenericAttrNode, ObjectiveMetrics)> = candidates
        .iter()
        .copied()
        .zip(snaps)
        .filter(|(_, snap)| {
            snap.deficits.total_deficit <= base_state.deficits.total_deficit + ATTR_EPS
                && snap.deficits.req_warning_count <= base_state.deficits.req_warning_count
                && (!clear_floor_met_before
                    || clear_floor <= 0.0
                    || snap.metrics.clear_primary_dps + 1e-6 >= clear_floor)
        })
        .map(|(node, snap)| (node, snap.metrics))
        .collect();
    ranked.sort_by(|(na, ma), (nb, mb)| {
        compare_objective_metrics(mb, ma)
            .then_with(|| {
                alloc_pos
                    .get(&na.node_id)
                    .copied()
                    .unwrap_or(usize::MAX)
                    .cmp(&alloc_pos.get(&nb.node_id).copied().unwrap_or(usize::MAX))
            })
            .then_with(|| na.node_id.cmp(&nb.node_id))
    });
    Ok(ranked.into_iter().map(|(node, _)| node).collect())
}
