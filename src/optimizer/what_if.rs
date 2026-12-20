use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, buildspec_to_xml, load_buildspec_input};
use crate::config::WorkspacePaths;
use crate::db::{IndexDb, default_db_path};
use crate::guardrails::{
    AuditResources, GuardrailsFile, MilestonesFile, OutputKeyRegistry, StarterGearProfileFile,
    apply_requested_milestone_if_needed, primary_skill_group_for_ws,
};
use crate::pob::{DeltaOverride, PobSupervisor};
use crate::tree::{PassiveGraph, validate_tree_inferred};

use super::greedy::{
    format_tree_violations, spec_has_claimed_life_sustain, spec_has_claimed_mana_sustain,
};
use super::greedy_support::enumerate_removable_set0_branches;
use super::helpers::with_booted_supervisor;
use super::objective::ObjectiveFlags;
use super::output_proj::{objective_delta_opts, validate_objective_keys};
use super::types::ServiceInput;
use super::what_if_patch::{NodePatch, PreparedPatch, RemovalPolicy, prepare_patch};
use super::what_if_score::{build_base_block, build_branch_row, build_patch_row, score_delta};

const MAX_PATCHES: usize = 32;

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Default)]
pub struct WhatIfOptions {
    pub milestone: Option<String>,
    pub profile: Option<String>,
    pub strict_ws_pool: bool,
    pub patches: Vec<NodePatch>,
    pub explain: bool,
    pub max_branch_nodes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhatIfReport {
    pub input: String,
    pub milestone: String,
    pub profile: String,
    pub weapon_set: u8,
    pub base: WhatIfBase,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub patches: Vec<WhatIfRow>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<WhatIfRow>,
    pub timings_ms: WhatIfTimings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhatIfBase {
    pub points: u32,
    pub points_cap: u32,
    pub asc_points: u32,
    pub full_dps: f64,
    pub total_ehp: f64,
    pub attrs: BTreeMap<String, [i64; 2]>,
    pub warnings: Vec<String>,
    pub terms: BTreeMap<String, f64>,
    pub feasible: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WhatIfRow {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub add: Vec<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cascade: Vec<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    pub points: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub asc_points: i64,
    pub legal: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub violations: Vec<String>,
    pub dps_pct: f64,
    pub ehp_pct: f64,
    pub per_pt: f64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub d: BTreeMap<String, f64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub attrs: BTreeMap<String, [i64; 2]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub terms: BTreeMap<String, f64>,
    pub breaks: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WhatIfTimings {
    pub load: u64,
    pub delta: u64,
}

fn non_empty(s: &str) -> Option<&str> {
    let t = s.trim();
    (!t.is_empty()).then_some(t)
}

fn validate_request(graph: &PassiveGraph, spec: &BuildSpec, opts: &WhatIfOptions) -> Result<()> {
    if opts.patches.is_empty() && !opts.explain {
        bail!("what_if requires at least one patch or explain=true");
    }
    if opts.patches.len() > MAX_PATCHES {
        bail!(
            "what_if accepts at most {MAX_PATCHES} patches (got {})",
            opts.patches.len()
        );
    }
    let allocated: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .chain(spec.tree.weapon_set_1.iter())
        .chain(spec.tree.weapon_set_2.iter())
        .chain(spec.tree.weapon_set_3.iter())
        .copied()
        .collect();
    for (idx, patch) in opts.patches.iter().enumerate() {
        if patch.add.is_empty() && patch.remove.is_empty() {
            bail!("patch {idx} is empty");
        }
        let mut remove_ids = BTreeSet::new();
        for &nid in &patch.remove {
            let Some(node) = graph.node(nid) else {
                bail!("patch {idx} references unknown node {nid}");
            };
            if node.is_start_node() {
                bail!("patch {idx} cannot remove start node {nid}");
            }
            if !allocated.contains(&nid) {
                bail!("patch {idx} cannot remove unallocated node {nid}");
            }
            remove_ids.insert(nid);
        }
        for add in &patch.add {
            let Some(node) = graph.node(add.id) else {
                bail!("patch {idx} references unknown node {}", add.id);
            };
            if remove_ids.contains(&add.id) {
                bail!("patch {idx} both adds and removes node {}", add.id);
            }
            if node.is_generic_attribute && add.attribute.is_none() {
                bail!(
                    "patch {idx} adds generic attribute node {} without attribute",
                    add.id
                );
            }
        }
    }
    Ok(())
}

pub fn what_if_with_supervisor(
    sup: &mut PobSupervisor,
    res: &AuditResources<'_>,
    input: ServiceInput<'_>,
    opts: &WhatIfOptions,
) -> Result<WhatIfReport> {
    let spec = input.spec;
    let effective_milestone = opts
        .milestone
        .as_deref()
        .or_else(|| non_empty(&spec.meta.milestone))
        .unwrap_or(&res.milestones.default_milestone);
    let milestone_profile = res.milestones.get(effective_milestone)?;
    let milestone_ctx = milestone_profile.to_milestone_context();
    let effective_profile = opts
        .profile
        .as_deref()
        .or_else(|| non_empty(&spec.meta.profile))
        .unwrap_or(&res.guardrails.default_profile);
    let guardrail_profile = res.guardrails.get(effective_profile)?;
    let floors = guardrail_profile.survivability_for_milestone(effective_milestone)?;
    let flags = ObjectiveFlags {
        clear_primary_dps_none: None,
        has_claimed_mana_sustain: spec_has_claimed_mana_sustain(spec, guardrail_profile),
        has_claimed_life_sustain: spec_has_claimed_life_sustain(spec, guardrail_profile),
        keys_validated: true,
    };
    validate_objective_keys(res.keys)?;

    let (grants, base_validation) =
        validate_tree_inferred(res.graph, spec, &milestone_ctx, opts.strict_ws_pool);
    if !base_validation.legal {
        bail!(
            "base tree is illegal: {}",
            format_tree_violations(&base_validation)
        );
    }
    validate_request(res.graph, spec, opts)?;

    let prepared: Vec<PreparedPatch> = opts
        .patches
        .iter()
        .map(|p| {
            prepare_patch(
                res.graph,
                spec,
                &milestone_ctx,
                opts.strict_ws_pool,
                RemovalPolicy::Cascade,
                p,
            )
        })
        .collect::<Result<Vec<_>>>()?;

    let branches = if opts.explain {
        enumerate_removable_set0_branches(
            res.graph,
            spec,
            &grants,
            &BTreeSet::new(),
            opts.max_branch_nodes,
        )
    } else {
        Vec::new()
    };

    let base_ws = spec.character.weapon_set.clamp(1, 3);
    let mut target_ws_set = BTreeSet::from([base_ws]);
    for p in &prepared {
        target_ws_set.insert(p.target_ws);
    }

    let xml = buildspec_to_xml(spec, &milestone_ctx).context("failed to render base XML")?;
    let t_load = Instant::now();
    sup.ensure_loaded_xml_fast(&xml)?;
    let load_ms = t_load.elapsed().as_millis() as u64;

    let mut batch = Vec::with_capacity(target_ws_set.len() + prepared.len() + branches.len());
    let mut base_index_by_ws = BTreeMap::new();
    for ws in target_ws_set {
        base_index_by_ws.insert(ws, batch.len());
        batch.push(DeltaOverride {
            weapon_set: Some(ws),
            main_socket_group: Some(primary_skill_group_for_ws(spec, ws)),
            use_full_dps: Some(true),
            ..Default::default()
        });
    }
    let patch_offset = batch.len();
    for p in &prepared {
        batch.push(p.delta.clone());
    }
    let branch_offset = batch.len();
    let base_group = primary_skill_group_for_ws(spec, base_ws);
    for b in &branches {
        batch.push(DeltaOverride {
            remove_nodes: Some(b.node_ids.clone()),
            weapon_set: Some(base_ws),
            main_socket_group: Some(base_group),
            use_full_dps: Some(true),
            ..Default::default()
        });
    }

    let t_delta = Instant::now();
    let raw_results = sup.delta_with_options(&batch, &objective_delta_opts(true, true))?;
    let delta_ms = t_delta.elapsed().as_millis() as u64;

    let scored = raw_results
        .iter()
        .map(|dr| score_delta(dr, spec, guardrail_profile, floors, res.keys, flags))
        .collect::<Result<Vec<_>>>()?;

    let req_set: BTreeSet<u32> = spec.tree.required.iter().copied().collect();
    let primary_base = &scored[base_index_by_ws[&base_ws]];
    let base_block = build_base_block(&base_validation, primary_base);

    let patch_rows = opts
        .patches
        .iter()
        .zip(prepared.iter())
        .enumerate()
        .map(|(i, (patch, prep))| {
            build_patch_row(
                res.graph,
                &req_set,
                &base_validation,
                patch,
                prep,
                &scored[base_index_by_ws[&prep.target_ws]],
                &scored[patch_offset + i],
            )
        })
        .collect();

    let mut branch_rows: Vec<WhatIfRow> = branches
        .iter()
        .enumerate()
        .map(|(i, b)| {
            build_branch_row(
                res.graph,
                &req_set,
                b.root_node_id,
                &b.node_ids,
                b.point_cost,
                primary_base,
                &scored[branch_offset + i],
            )
        })
        .collect();
    branch_rows.sort_by(|a, b| {
        a.per_pt
            .total_cmp(&b.per_pt)
            .then_with(|| a.breaks.cmp(&b.breaks))
            .then_with(|| a.root.cmp(&b.root))
    });

    Ok(WhatIfReport {
        input: input.source,
        milestone: effective_milestone.to_string(),
        profile: effective_profile.to_string(),
        weapon_set: base_ws,
        base: base_block,
        patches: patch_rows,
        branches: branch_rows,
        timings_ms: WhatIfTimings {
            load: load_ms,
            delta: delta_ms,
        },
    })
}

pub fn run_what_if_service(
    paths: &WorkspacePaths,
    input: &str,
    opts: &WhatIfOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<WhatIfReport> {
    with_booted_supervisor(
        paths,
        boot_timeout,
        request_timeout,
        || {
            let mut loaded = load_buildspec_input(input, opts.milestone.as_deref(), Some(paths))?;
            let milestones = MilestonesFile::load_from_workspace(paths)?;
            apply_requested_milestone_if_needed(
                &mut loaded.spec,
                loaded.format,
                Some(Path::new(&loaded.source)),
                &milestones,
                opts.milestone.as_deref(),
            )?;
            let graph = PassiveGraph::load_cached_from_workspace(paths)?;
            let db = IndexDb::open_readonly(&default_db_path(paths))?;
            let keys = OutputKeyRegistry::load_from_workspace(paths)?;
            let guardrails = GuardrailsFile::load_from_workspace(paths)?;
            let starter_profiles = StarterGearProfileFile::load_from_workspace(paths)?;
            Ok((
                loaded,
                graph,
                db,
                keys,
                milestones,
                guardrails,
                starter_profiles,
            ))
        },
        |sup, (loaded, graph, db, keys, milestones, guardrails, starter_profiles)| {
            let res = AuditResources {
                paths,
                graph: &graph,
                db: &db,
                keys: &keys,
                milestones: &milestones,
                guardrails: &guardrails,
                starter_profiles: &starter_profiles,
            };
            what_if_with_supervisor(
                sup,
                &res,
                ServiceInput {
                    source: loaded.source,
                    input_format: loaded.format,
                    spec: &loaded.spec,
                },
                opts,
            )
        },
    )
}
