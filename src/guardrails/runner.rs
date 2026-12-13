use std::collections::BTreeMap;
use std::path::Path;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use rusqlite::OptionalExtension;

use crate::buildspec::{BuildSpec, InputFormat};
use crate::config::{UpstreamPins, WorkspacePaths};
use crate::db::{IndexDb, default_db_path};
use crate::pob::{DeltaOverride, DeltaRequestOptions, EvalOutput, HelloFrame, PobSupervisor};
use crate::tree::{PassiveGraph, TreeValidationReport};

use super::milestone_staging::{canonical_milestone_index, find_sibling_override};
use super::output_keys::OutputKeyRegistry;
use super::pass1_coverage::Pass1CoverageReport;
use super::profiles::{GuardrailsFile, MilestoneProfile, MilestonesFile, StarterGearProfileFile};
use super::types::AuditFinding;
use super::{
    AuditContext, AuditOptions, AuditReport, AuditWithEval, audit_spec_with_eval_and_context,
};

fn is_gem_support_in_db(gem_id: &str, db: &IndexDb) -> Result<bool> {
    let mut stmt = db.connection().prepare_cached(
        "SELECT kind, json_extract(json, '$.is_support') \
         FROM entities WHERE kind IN ('gem', 'support') AND id = ?1 LIMIT 1",
    )?;
    if let Some((kind, is_sup)) = stmt
        .query_row([gem_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<bool>>(1)?))
        })
        .optional()?
    {
        return Ok(kind == "support" || is_sup.unwrap_or(false));
    }
    Ok(gem_id.to_ascii_lowercase().contains("supportgem"))
}

pub(crate) fn enforce_milestone_gem_and_support_caps(
    spec: &BuildSpec,
    milestone: &MilestoneProfile,
    db: &IndexDb,
    findings: &mut Vec<AuditFinding>,
) -> Result<()> {
    for (idx, group) in spec.skills.iter().enumerate() {
        if !group.enabled {
            continue;
        }
        let group_idx = idx + 1;
        let label = group
            .label
            .clone()
            .or_else(|| group.gems.first().map(|g| g.id.clone()))
            .unwrap_or_else(|| format!("Group {group_idx}"));

        let mut support_count = 0usize;
        for gem in &group.gems {
            if !gem.enabled {
                continue;
            }
            if is_gem_support_in_db(&gem.id, db)? {
                support_count += 1;
            }
            if gem.level > milestone.max_gem_level {
                findings.push(AuditFinding::error(
                    0,
                    "GEM_LEVEL_EXCEEDS_MILESTONE",
                    format!(
                        "skill group {group_idx} ('{label}') gem '{}' is level {}, exceeding milestone '{}' max_gem_level {}",
                        gem.id, gem.level, milestone.name, milestone.max_gem_level
                    ),
                ));
            }
        }
        if support_count as u32 > milestone.max_support_gems {
            findings.push(AuditFinding::error(
                0,
                "SUPPORT_COUNT_EXCEEDS_MILESTONE",
                format!(
                    "skill group {group_idx} ('{label}') links {support_count} enabled support gem(s), exceeding milestone '{}' max_support_gems {}",
                    milestone.name, milestone.max_support_gems
                ),
            ));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_illegal_tree_audit(
    source: String,
    input_format: InputFormat,
    profile: String,
    milestone: String,
    upstream: UpstreamPins,
    worker: Option<HelloFrame>,
    tree_legality: TreeValidationReport,
    mut findings: Vec<AuditFinding>,
) -> AuditWithEval {
    for v in &tree_legality.violations {
        findings.push(AuditFinding::error(
            0,
            v.code.as_str(),
            format!("[Tree Rule {}] {}", v.rule, v.message),
        ));
    }
    AuditWithEval {
        report: AuditReport {
            passed: false,
            engine_unverified: false,
            input: source,
            input_format,
            profile,
            milestone,
            upstream,
            worker,
            tree_legality,
            headline_metrics: None,
            burst_metrics: None,
            pass1_coverage: None,
            pass2_config: None,
            pass3_starter_gear: None,
            pass4_survivability: None,
            pass5_resources: None,
            pass6_playability: None,
            findings,
        },
        primary_eval: None,
        applied_state: None,
        headline_spec: None,
        starter_spec: None,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_charm_limit_audit(
    working_spec: &BuildSpec,
    msg: String,
    source: String,
    input_format: InputFormat,
    profile: String,
    milestone: String,
    upstream: UpstreamPins,
    worker: Option<HelloFrame>,
    tree_legality: TreeValidationReport,
    mut findings: Vec<AuditFinding>,
) -> AuditWithEval {
    let total_passives = working_spec.tree.nodes.len()
        + working_spec.tree.weapon_set_1.len()
        + working_spec.tree.weapon_set_2.len()
        + working_spec.tree.weapon_set_3.len();
    let total_items = working_spec
        .items
        .iter()
        .filter(|it| {
            it.slot.as_deref().is_some_and(|s| !s.is_empty())
                || working_spec.tree.jewels.values().any(|k| k == &it.key)
        })
        .count();
    let total_gems = working_spec
        .skills
        .iter()
        .filter(|g| g.enabled)
        .flat_map(|g| g.gems.iter())
        .filter(|g| g.enabled)
        .count();
    let charm_finding = AuditFinding::error(1, "ENGINE_LIMIT_CHARMS_OVER_3", msg.clone());
    let pass1 = Pass1CoverageReport {
        passed: false,
        engine_unverified: true,
        total_passives,
        total_items,
        total_gems,
        passive_issues: Vec::new(),
        item_issues: Vec::new(),
        gem_issues: Vec::new(),
        core_mechanics: Vec::new(),
        engine_limits_hit: vec![msg],
        findings: vec![charm_finding.clone()],
    };
    findings.push(charm_finding);
    AuditWithEval {
        report: AuditReport {
            passed: false,
            engine_unverified: true,
            input: source,
            input_format,
            profile,
            milestone,
            upstream,
            worker,
            tree_legality,
            headline_metrics: None,
            burst_metrics: None,
            pass1_coverage: Some(pass1),
            pass2_config: None,
            pass3_starter_gear: None,
            pass4_survivability: None,
            pass5_resources: None,
            pass6_playability: None,
            findings,
        },
        primary_eval: None,
        applied_state: None,
        headline_spec: None,
        starter_spec: None,
    }
}

pub(crate) fn collect_maintenance_durations(
    headline_spec: &BuildSpec,
    maint_groups: &[usize],
    primary_ws: u8,
    ws_evals: &BTreeMap<u8, EvalOutput>,
    keys: &OutputKeyRegistry,
    sup: &mut PobSupervisor,
) -> Result<BTreeMap<usize, f64>> {
    let mut maint_durations: BTreeMap<usize, f64> = BTreeMap::new();
    if !keys.is_verified("Duration") || maint_groups.is_empty() {
        return Ok(maint_durations);
    }
    let mut pending: Vec<(usize, u8)> = Vec::new();
    for &g_idx in maint_groups {
        let group_ws = headline_spec
            .skills
            .get(g_idx.saturating_sub(1))
            .and_then(|g| g.sets.first().copied())
            .map(|ws| ws.clamp(1, 3))
            .unwrap_or(primary_ws);
        if let Some(ws_eval) = ws_evals.get(&group_ws)
            && ws_eval.main_socket_group == g_idx
        {
            if let Some(dur) = ws_eval.get_f64("Duration")
                && dur > 0.0
            {
                maint_durations.insert(g_idx, dur);
            }
        } else {
            pending.push((g_idx, group_ws));
        }
    }
    if !pending.is_empty() {
        let overrides: Vec<DeltaOverride> = pending
            .iter()
            .map(|&(g_idx, group_ws)| DeltaOverride {
                weapon_set: Some(group_ws),
                main_socket_group: Some(g_idx),
                use_full_dps: Some(false),
                skip_ehp: Some(true),
                ..Default::default()
            })
            .collect();
        let delta_opts = DeltaRequestOptions {
            output_keys: Some(&["Duration"]),
            include_skill_dps: Some(false),
            include_minion_outputs: Some(false),
            include_requirement_warnings: Some(false),
        };
        let results = sup
            .delta_with_options(&overrides, &delta_opts)
            .context("PoB2 delta failed for maintenance groups")?;
        for ((g_idx, _), res) in pending.into_iter().zip(results) {
            if let Some(dur) = res.get_f64("Duration")
                && dur > 0.0
            {
                maint_durations.insert(g_idx, dur);
            }
        }
    }
    Ok(maint_durations)
}

/// Top-level convenience entry point: spawns a [`PobSupervisor`] concurrently with workspace
/// profiles / DB / passive graph / verified `output_keys.json`, audits `input`, and shuts down.
pub fn run_audit(
    paths: &WorkspacePaths,
    input: &str,
    opts: &AuditOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<AuditReport> {
    let trimmed = input.trim();
    let input_path = Path::new(trimmed);
    let skip_loader_milestone = opts.milestone.as_deref().is_some_and(|req_m| {
        input_path.is_file()
            && matches!(
                input_path
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .as_deref(),
                Some("toml" | "json")
            )
            && find_sibling_override(input_path, req_m).is_none()
    });
    let loader_milestone = if skip_loader_milestone {
        None
    } else {
        opts.milestone.as_deref()
    };

    let (sup_res, workspace_res) = thread::scope(|s| {
        let sup_handle =
            s.spawn(|| PobSupervisor::new(paths.clone(), boot_timeout, request_timeout));
        let ws_res: Result<_> = (|| {
            let mut loaded =
                crate::buildspec::load_buildspec_input(input, loader_milestone, Some(paths))?;
            let graph = PassiveGraph::load_from_workspace(paths)?;
            let db = IndexDb::open_readonly(&default_db_path(paths)).with_context(|| {
                "failed to open data/poe2.db (run `poe2lab ingest` first to build the mechanics index)"
            })?;
            let keys = OutputKeyRegistry::load_from_workspace(paths)?;
            let milestones = MilestonesFile::load_from_workspace(paths)?;
            let guardrails = GuardrailsFile::load_from_workspace(paths)?;
            let starter_profiles = StarterGearProfileFile::load_from_workspace(paths)?;

            if !skip_loader_milestone && let Some(req_milestone) = opts.milestone.as_deref() {
                match loaded.format {
                    InputFormat::BuildSpecToml | InputFormat::BuildSpecJson => {
                        let src_path = Path::new(&loaded.source);
                        if src_path.is_file()
                            && find_sibling_override(src_path, req_milestone).is_none()
                        {
                            let base_spec = BuildSpec::from_file(src_path)?;
                            loaded.spec.meta.milestone = base_spec.meta.milestone;
                        }
                    }
                    InputFormat::Pob2Xml | InputFormat::ShareCode => {
                        if let (Some(req_pos), Some(end_pos)) = (
                            canonical_milestone_index(req_milestone),
                            canonical_milestone_index("endgame"),
                        ) && req_pos < end_pos
                            && let Ok(target_profile) = milestones.get(req_milestone)
                            && loaded.spec.character.level > target_profile.level
                        {
                            loaded.spec.meta.milestone = "endgame".to_string();
                        }
                    }
                }
            }

            Ok((
                loaded,
                graph,
                db,
                keys,
                milestones,
                guardrails,
                starter_profiles,
            ))
        })();
        let sup_res: Result<PobSupervisor> = match sup_handle.join() {
            Ok(Ok(sup)) => Ok(sup),
            Ok(Err(err)) => Err(err.into()),
            Err(_) => Err(anyhow::anyhow!("PoB2 worker boot thread panicked")),
        };
        (sup_res, ws_res)
    });

    let mut sup = sup_res?;
    let (loaded, graph, db, keys, milestones, guardrails, starter_profiles) = match workspace_res {
        Ok(v) => v,
        Err(err) => {
            let _ = sup.shutdown();
            return Err(err);
        }
    };

    let res = audit_spec_with_eval_and_context(
        paths,
        &mut sup,
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
        loaded.source,
        loaded.format,
        &loaded.spec,
        opts,
        AuditContext::default(),
    )
    .map(|out| out.report);
    let _ = sup.shutdown();
    res
}
