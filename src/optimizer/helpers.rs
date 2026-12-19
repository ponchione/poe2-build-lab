use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml};
use crate::config::WorkspacePaths;
use crate::db::{IndexDb, default_db_path};
use crate::eval::InputFormat;
use crate::guardrails::{
    AuditFinding, FindingSeverity, GuardrailsFile, MilestonesFile, OutputKeyRegistry,
    Pass1CoverageReport, StarterGearProfileFile, load_buildspec_input, pass1_coverage,
    run_pass1_coverage,
};
use crate::pob::PobSupervisor;
use crate::tree::{
    EngineTreeGrants, PassiveGraph, PassiveNode, SteinerBackbone, SteinerOptions,
    solve_steiner_backbone, validate_tree_inferred,
};

use super::greedy::GreedyFillResult;
use super::types::AscendancyMode;

/// Writes a `BuildSpec` to `path` (`.json` -> pretty JSON, otherwise pretty TOML), creating
/// parent directories if needed.
pub fn write_buildspec_file(spec: &BuildSpec, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create parent directory for {}", path.display()))?;
    }
    let is_json = path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"));
    let body = if is_json {
        serde_json::to_string_pretty(spec).context("failed to serialize BuildSpec to JSON")?
    } else {
        toml::to_string_pretty(spec).context("failed to serialize BuildSpec to TOML")?
    };
    fs::write(path, body)
        .with_context(|| format!("failed to write BuildSpec to {}", path.display()))
}

pub(super) fn write_optional_buildspec(
    spec: &BuildSpec,
    out_spec_path: Option<&Path>,
) -> Result<Option<String>> {
    let Some(out_path) = out_spec_path else {
        return Ok(None);
    };
    write_buildspec_file(spec, out_path)?;
    Ok(Some(out_path.display().to_string()))
}

pub(super) struct OptimizerWorkspace {
    pub(super) source: String,
    pub(super) input_format: InputFormat,
    pub(super) spec: BuildSpec,
    pub(super) graph: Arc<PassiveGraph>,
    pub(super) db: IndexDb,
    pub(super) keys: OutputKeyRegistry,
    pub(super) milestones: MilestonesFile,
    pub(super) guardrails: GuardrailsFile,
    pub(super) starter_profiles: StarterGearProfileFile,
}

impl OptimizerWorkspace {
    pub(super) fn load(
        paths: &WorkspacePaths,
        input: &str,
        milestone_override: Option<&str>,
    ) -> Result<Self> {
        let (source, input_format, spec) = load_buildspec_input(input, milestone_override)?;
        let graph = PassiveGraph::load_cached_from_workspace(paths)?;
        let db = open_index_db(paths)?;
        let keys = OutputKeyRegistry::load_from_workspace(paths)?;
        let milestones = MilestonesFile::load_from_workspace(paths)?;
        let guardrails = GuardrailsFile::load_from_workspace(paths)?;
        let starter_profiles = StarterGearProfileFile::load_from_workspace(paths)?;
        Ok(Self {
            source,
            input_format,
            spec,
            graph,
            db,
            keys,
            milestones,
            guardrails,
            starter_profiles,
        })
    }
}

pub(super) fn with_booted_supervisor<T, R>(
    paths: &WorkspacePaths,
    boot_timeout: Duration,
    request_timeout: Duration,
    load: impl FnOnce() -> Result<T>,
    run: impl FnOnce(&mut PobSupervisor, T) -> Result<R>,
) -> Result<R> {
    let (mut sup, loaded) = std::thread::scope(|s| -> Result<_> {
        let sup_handle =
            s.spawn(|| PobSupervisor::new(paths.clone(), boot_timeout, request_timeout));
        let loaded = load()?;
        let sup = sup_handle
            .join()
            .map_err(|_| anyhow::anyhow!("PoB2 worker boot thread panicked"))??;
        Ok((sup, loaded))
    })?;
    let res = run(&mut sup, loaded);
    let _ = sup.shutdown();
    res
}

pub(super) fn validate_exploration_noise(noise: f64) -> Result<()> {
    if !noise.is_finite() || !(0.0..=0.25).contains(&noise) {
        bail!("invalid exploration_noise {noise}: must be finite and within 0.0..=0.25");
    }
    Ok(())
}

pub(super) fn build_preflight_spec_for_pass1(
    graph: &PassiveGraph,
    working_spec: &BuildSpec,
    milestone_ctx: &MilestoneContext,
    ascendancy_mode: AscendancyMode,
    blocked_nodes: &BTreeSet<u32>,
    strict_ws_pool: bool,
) -> Result<(BuildSpec, Option<SteinerBackbone>)> {
    let mut pre = working_spec.clone();
    if ascendancy_mode == AscendancyMode::Enumerate
        && !pre.character.ascendancy.trim().is_empty()
        && let Some(asc_info) = graph.ascendancy(&pre.character.ascendancy)
    {
        let req_set: BTreeSet<u32> = pre.tree.required.iter().copied().collect();
        pre.tree.nodes.retain(|&nid| {
            req_set.contains(&nid)
                || graph
                    .node(nid)
                    .is_none_or(|n| !graph.node_belongs_to_ascendancy(n, asc_info))
        });
    }

    let alloc_set: BTreeSet<u32> = pre
        .tree
        .nodes
        .iter()
        .chain(pre.tree.weapon_set_1.iter())
        .chain(pre.tree.weapon_set_2.iter())
        .chain(pre.tree.weapon_set_3.iter())
        .copied()
        .collect();
    let has_all_required = pre.tree.required.iter().all(|id| alloc_set.contains(id));
    let (mut result_spec, solved_backbone) = if has_all_required
        && validate_tree_inferred(graph, &pre, milestone_ctx, strict_ws_pool)
            .1
            .legal
    {
        (pre, None)
    } else {
        let steiner_opts = SteinerOptions {
            blocked_nodes: blocked_nodes.clone(),
            preserve_existing_ascendancy: ascendancy_mode == AscendancyMode::FromSpec,
            strict_ws_pool,
            enforce_budget: true,
            ..Default::default()
        };
        let backbone = solve_steiner_backbone(graph, &pre, milestone_ctx, &steiner_opts)?;
        let applied = backbone.apply_to_spec(&pre, graph);
        let reusable = (ascendancy_mode == AscendancyMode::FromSpec).then_some(backbone);
        (applied, reusable)
    };

    let result_grants =
        EngineTreeGrants::infer_from_tree_with_strict(graph, &result_spec, strict_ws_pool);
    if ascendancy_mode == AscendancyMode::Enumerate && !result_grants.additional_weapon_set {
        result_spec.items.retain(|it| {
            !matches!(
                it.slot.as_deref(),
                Some("Weapon 1 Set 3" | "Weapon 2 Set 3")
            )
        });
        result_spec.tree.weapon_set_3.clear();
    }
    Ok((result_spec, solved_backbone))
}

pub(super) fn run_preflight_pass1_check(
    sup: &mut PobSupervisor,
    graph: &PassiveGraph,
    db: &IndexDb,
    preflight_spec: &BuildSpec,
    milestone_ctx: &MilestoneContext,
) -> Result<Pass1CoverageReport> {
    if let Some(msg) = pass1_coverage::check_charm_limit_violation(preflight_spec) {
        let total_passives = preflight_spec.tree.nodes.len()
            + preflight_spec.tree.weapon_set_1.len()
            + preflight_spec.tree.weapon_set_2.len()
            + preflight_spec.tree.weapon_set_3.len();
        let total_items = preflight_spec
            .items
            .iter()
            .filter(|it| {
                it.slot.as_deref().is_some_and(|s| !s.is_empty())
                    || preflight_spec.tree.jewels.values().any(|k| k == &it.key)
            })
            .count();
        let total_gems = preflight_spec
            .skills
            .iter()
            .filter(|g| g.enabled)
            .map(|g| g.gems.iter().filter(|gem| gem.enabled).count())
            .sum();
        let finding = AuditFinding::error(1, "ENGINE_LIMIT_CHARMS_OVER_3", msg);
        return Ok(Pass1CoverageReport {
            passed: false,
            engine_unverified: true,
            total_passives,
            total_items,
            total_gems,
            passive_issues: Vec::new(),
            item_issues: Vec::new(),
            gem_issues: Vec::new(),
            core_mechanics: Vec::new(),
            engine_limits_hit: vec![finding.message.clone()],
            findings: vec![finding],
        });
    }

    let preflight_xml = buildspec_to_xml(preflight_spec, milestone_ctx)
        .context("failed to render Stage 0 preflight BuildSpec XML")?;
    let preflight_load = sup
        .ensure_loaded_xml(&preflight_xml)
        .context("Stage 0 preflight failed Tier C load (APPLIED_STATE_MISMATCH)")?;
    run_pass1_coverage(
        preflight_spec,
        &preflight_load.applied_state.coverage,
        graph,
        db,
    )
}

pub(super) fn finalize_allocation_order(
    graph: &PassiveGraph,
    spec: &mut BuildSpec,
    backbone: Option<&SteinerBackbone>,
    fill: Option<&GreedyFillResult>,
    strict_ws_pool: bool,
) {
    let grants = EngineTreeGrants::infer_from_tree_with_strict(graph, spec, strict_ws_pool);
    let mut main_roots: BTreeSet<u32> = BTreeSet::new();
    if let Some(cls) = graph.class(&spec.character.class) {
        main_roots.insert(cls.start_node_id);
    }
    for &alt in &grants.alternate_class_start_nodes {
        if graph.node(alt).is_some_and(PassiveNode::is_class_start) {
            main_roots.insert(alt);
        }
    }
    let ws_non_zero: BTreeSet<u32> = spec
        .tree
        .weapon_set_1
        .iter()
        .chain(spec.tree.weapon_set_2.iter())
        .chain(spec.tree.weapon_set_3.iter())
        .copied()
        .collect();
    let set0_main_nodes: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&nid| {
            !ws_non_zero.contains(&nid)
                && graph.node(nid).is_some_and(|n| {
                    n.ascendancy_id.is_none() && !n.is_start_node() && !n.is_blighted
                })
        })
        .collect();

    if set0_main_nodes.is_empty() {
        spec.tree.allocation_order.clear();
        return;
    }

    let mut preferred: Vec<u32> = Vec::with_capacity(set0_main_nodes.len());
    let mut pref_seen: BTreeSet<u32> = BTreeSet::new();

    let bfs_order_from_roots = |subset: &BTreeSet<u32>| -> Vec<u32> {
        let mut out = Vec::new();
        let mut vis = BTreeSet::new();
        let mut q: VecDeque<u32> = main_roots.iter().copied().collect();
        while let Some(u) = q.pop_front() {
            let mut nbrs = graph.neighbors(u).to_vec();
            nbrs.sort_unstable();
            for v in nbrs {
                if subset.contains(&v) && vis.insert(v) {
                    out.push(v);
                    q.push_back(v);
                }
            }
        }
        out
    };

    if let Some(bb) = backbone {
        let bb_subset: BTreeSet<u32> = bb
            .main_nodes
            .iter()
            .copied()
            .filter(|id| set0_main_nodes.contains(id))
            .collect();
        for id in bfs_order_from_roots(&bb_subset) {
            if pref_seen.insert(id) {
                preferred.push(id);
            }
        }
    }
    if let Some(f) = fill {
        for &id in &f.allocation_order {
            if set0_main_nodes.contains(&id) && pref_seen.insert(id) {
                preferred.push(id);
            }
        }
    }
    for id in bfs_order_from_roots(&set0_main_nodes) {
        if pref_seen.insert(id) {
            preferred.push(id);
        }
    }
    for &id in &set0_main_nodes {
        if pref_seen.insert(id) {
            preferred.push(id);
        }
    }

    let mut frontier: BTreeSet<u32> = main_roots;
    let mut remaining = preferred;
    let mut ordered: Vec<u32> = Vec::with_capacity(set0_main_nodes.len());
    while !remaining.is_empty() {
        let mut picked_idx: Option<usize> = None;
        for (idx, &nid) in remaining.iter().enumerate() {
            if graph
                .neighbors(nid)
                .iter()
                .any(|nbr| frontier.contains(nbr))
            {
                picked_idx = Some(idx);
                break;
            }
        }
        let idx = picked_idx.unwrap_or(0);
        let nid = remaining.remove(idx);
        if picked_idx.is_some() {
            frontier.insert(nid);
        }
        ordered.push(nid);
    }

    spec.tree.allocation_order = ordered;
}

pub(super) fn open_index_db(paths: &WorkspacePaths) -> Result<IndexDb> {
    IndexDb::open_readonly(&default_db_path(paths)).with_context(
        || "failed to open data/poe2.db (run `poe2lab ingest` first to build the mechanics index)",
    )
}

pub(super) fn resolve_milestone_name<'a>(
    override_name: Option<&'a str>,
    spec: &'a BuildSpec,
    default_name: &'a str,
) -> &'a str {
    override_name
        .or_else(|| {
            let m = spec.meta.milestone.trim();
            if m.is_empty() { None } else { Some(m) }
        })
        .unwrap_or(default_name)
}

pub(super) fn resolve_profile_name<'a>(
    override_name: Option<&'a str>,
    spec: &'a BuildSpec,
    default_name: &'a str,
) -> &'a str {
    override_name
        .or_else(|| {
            let p = spec.meta.profile.trim();
            if p.is_empty() { None } else { Some(p) }
        })
        .unwrap_or(default_name)
}

pub(super) fn merge_extra_required(spec: &mut BuildSpec, extra_required: &[u32]) {
    if extra_required.is_empty() {
        return;
    }
    let mut merged: BTreeSet<u32> = spec.tree.required.iter().copied().collect();
    merged.extend(extra_required.iter().copied());
    spec.tree.required = merged.into_iter().collect();
}

pub(super) fn format_unverified_abort_reason(pass1: &Pass1CoverageReport) -> String {
    let reasons: Vec<String> = pass1
        .findings
        .iter()
        .filter(|f| f.severity == FindingSeverity::Error)
        .map(|f| format!("[{}] {}", f.code, f.message))
        .collect();
    if reasons.is_empty() {
        "build is marked engine_unverified by Pass 1 and cannot be ranked/optimized (§6.6); pass --allow-unverified to override for exploratory runs".to_string()
    } else {
        format!(
            "refused to optimize engine_unverified build (§6.6): {} (pass --allow-unverified to override for exploratory runs)",
            reasons.join("; ")
        )
    }
}
