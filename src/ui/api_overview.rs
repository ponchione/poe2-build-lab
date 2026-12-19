use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use anyhow::{Context, Result};
use tracing::warn;

use crate::buildspec::BuildSpec;
use crate::character::{CharacterProfile, character_dir, diff_passive_trees};
use crate::config::WorkspacePaths;
use crate::copilot::{
    DeathLogEntry, LootEvalRecord, default_death_log_path, load_loot_evals, read_death_entries,
};
use crate::eval::{EvalOptions, evaluate_loaded_with_supervisor};
use crate::export::resolve_milestones_to_stage;
use crate::guardrails::{
    AuditContext, AuditOptions, AuditResources, audit_spec_with_eval_and_context,
    derive_milestone_tree_only, has_sibling_milestone_override, primary_skill_group_for_ws,
};
use crate::ingest::clean_skilltree_stat_text;
use crate::pob::PassiveCoverage;
use crate::tree::PassiveGraph;

use super::api_cache::{CachedOverviewCore, OverviewCacheKey};
use super::api_pool::{
    build_headline_stats, file_sig, load_overview_spec, sibling_overrides_sig, strip_braces_prefix,
};
use super::{
    ApiError, AppState, LiveTreeDiffResponse, LoadedGameResources, OverviewEvalBlock,
    OverviewResponse, OverviewTreeState, StagedMilestoneView, TreeStateAttributeChoices,
    lock_ready_supervisor, resolve_char_profile_and_spec_path,
};
use crate::ui::skill_roadmap::build_skill_roadmap_sync;

fn read_recent_copilot_logs(
    paths: &WorkspacePaths,
    clean_slug: &str,
) -> Result<(Vec<DeathLogEntry>, Vec<LootEvalRecord>)> {
    let mut deaths = read_death_entries(&default_death_log_path(paths, clean_slug)?)?;
    deaths.reverse();
    let mut loot_evals = load_loot_evals(paths, clean_slug)?;
    loot_evals.reverse();
    Ok((deaths, loot_evals))
}

pub fn compute_overview_sync(
    state: &AppState,
    slug: &str,
    spec_source: &str,
    milestone_override: Option<&str>,
) -> Result<OverviewResponse, ApiError> {
    let (clean_slug, profile, spec_path, norm_source) =
        resolve_char_profile_and_spec_path(&state.paths, slug, spec_source)?;

    let effective_milestone = milestone_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    let res = state.resources();
    let ms_profile = res
        .milestones
        .get(&effective_milestone)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;

    let char_dir = character_dir(&state.paths, &clean_slug)?;
    let cache_key = OverviewCacheKey {
        slug: clean_slug.clone(),
        spec_source: norm_source.clone(),
        effective_milestone: effective_milestone.clone(),
        guardrail_profile: profile.guardrail_profile.clone(),
        planned_spec_sig: file_sig(&char_dir.join("spec.toml")),
        live_spec_sig: file_sig(&char_dir.join("live.toml")),
        sibling_override_sig: sibling_overrides_sig(&char_dir),
        character_toml_sig: file_sig(&char_dir.join("character.toml")),
    };

    if let Some(cached) = state.overview_cache.get(&cache_key) {
        let (deaths, loot_evals) = read_recent_copilot_logs(&state.paths, &clean_slug)?;
        return Ok(OverviewResponse {
            character: profile,
            spec_source: norm_source,
            milestone: effective_milestone,
            spec: cached.spec,
            tree_state: cached.tree_state,
            live_tree_diff: cached.live_tree_diff,
            staged_milestones: cached.staged_milestones,
            skill_roadmap: cached.skill_roadmap,
            eval: cached.eval,
            audit: cached.audit,
            deaths,
            loot_evals,
        });
    }

    let loaded = load_overview_spec(&spec_path, &effective_milestone, ms_profile, &state.paths)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;

    let (audit_report, eval_outputs, eval_warnings, eval_passive_cov) = {
        let mut sup = lock_ready_supervisor(state)?;

        let audit_opts = AuditOptions {
            profile: Some(profile.guardrail_profile.clone()),
            milestone: Some(effective_milestone.clone()),
            ..AuditOptions::default()
        };
        let audit_ctx = AuditContext {
            upstream: Some(&res.upstream),
            export_index: Some(&res.export_index),
            skip_milestone_db_verify: true,
        };
        let audit_with_eval = {
            let db = res.db_pool.checkout()?;
            let audit_res = AuditResources {
                paths: &state.paths,
                graph: &res.graph,
                db: &db,
                keys: &res.keys,
                milestones: &res.milestones,
                guardrails: &res.guardrails,
                starter_profiles: &res.starter_profiles,
            };
            match audit_spec_with_eval_and_context(
                &mut sup,
                audit_res,
                loaded.source.clone(),
                loaded.format,
                &loaded.spec,
                &audit_opts,
                audit_ctx,
            ) {
                Ok(out) => Some(out),
                Err(err) => {
                    warn!(slug = %clean_slug, error = %err, "audit failed while building UI overview");
                    None
                }
            }
        };

        let primary_ws = loaded.spec.character.weapon_set.clamp(1, 3);
        let primary_group = primary_skill_group_for_ws(&loaded.spec, primary_ws);
        let (audit_opt, reused_eval) = match audit_with_eval {
            Some(out) => {
                let can_reuse = out.headline_spec.as_ref() == Some(&loaded.spec)
                    && out.primary_eval.as_ref().is_some_and(|ev| {
                        ev.weapon_set == primary_ws && ev.main_socket_group == primary_group
                    });
                let reused = if can_reuse { out.primary_eval } else { None };
                (Some(out.report), reused)
            }
            None => (None, None),
        };

        let (outputs, warnings, passive_cov) = if let Some(ev) = reused_eval {
            (ev.outputs, ev.warnings, ev.coverage.passives)
        } else {
            let eval_opts = EvalOptions {
                milestone: Some(effective_milestone.clone()),
                weapon_set: Some(primary_ws),
                main_socket_group: Some(primary_group),
            };
            let eval_report =
                evaluate_loaded_with_supervisor(&mut sup, &loaded, &res.upstream, &eval_opts)
                    .with_context(|| {
                        format!("failed to evaluate '{clean_slug}' for overview ({norm_source})")
                    })?;
            (
                eval_report.outputs,
                eval_report.warnings,
                eval_report.coverage.passives,
            )
        };

        (audit_opt, outputs, warnings, passive_cov)
    };

    let spec = loaded.spec;
    let staged_milestones = build_staged_milestones_sync(&res, &spec, &spec_path, &profile)?;
    let skill_roadmap = build_skill_roadmap_sync(
        &char_dir,
        &spec,
        &effective_milestone,
        profile.current_level,
        &res,
    )?;
    let tree_state = build_overview_tree_state(&res.graph, &spec, &eval_passive_cov);
    let live_tree_diff = compute_live_tree_diff(
        &char_dir,
        &res.graph,
        &norm_source,
        &spec_path,
        &effective_milestone,
        &spec,
    )?;

    let headline = build_headline_stats(&eval_outputs);
    let eval = OverviewEvalBlock {
        headline,
        raw_outputs: eval_outputs,
        warnings: eval_warnings,
    };

    let core = CachedOverviewCore {
        spec,
        tree_state,
        live_tree_diff,
        staged_milestones,
        skill_roadmap,
        eval,
        audit: audit_report,
    };
    state.overview_cache.insert(cache_key, core.clone());

    let (deaths, loot_evals) = read_recent_copilot_logs(&state.paths, &clean_slug)?;

    Ok(OverviewResponse {
        character: profile,
        spec_source: norm_source,
        milestone: effective_milestone,
        spec: core.spec,
        tree_state: core.tree_state,
        live_tree_diff: core.live_tree_diff,
        staged_milestones: core.staged_milestones,
        skill_roadmap: core.skill_roadmap,
        eval: core.eval,
        audit: core.audit,
        deaths,
        loot_evals,
    })
}

fn build_staged_milestones_sync(
    res: &LoadedGameResources,
    spec: &BuildSpec,
    spec_path: &Path,
    profile: &CharacterProfile,
) -> Result<Vec<StagedMilestoneView>> {
    let target_milestone = if spec.meta.milestone.trim().is_empty() {
        profile.current_milestone.as_str()
    } else {
        spec.meta.milestone.trim()
    };
    let milestone_names = resolve_milestones_to_stage(&res.milestones, target_milestone, None)?;

    let mut staged = Vec::with_capacity(milestone_names.len());
    for (idx, ms_name) in milestone_names.iter().enumerate() {
        let ms_profile = res.milestones.get(ms_name)?;
        let derived =
            derive_milestone_tree_only(spec, Some(spec_path), ms_profile, &res.graph, false, idx)?;
        let (set0, ascendancy) = split_set0_and_ascendancy(&res.graph, &derived.spec);
        let ws_max = derived
            .spec
            .tree
            .weapon_set_1
            .len()
            .max(derived.spec.tree.weapon_set_2.len())
            .max(derived.spec.tree.weapon_set_3.len());
        let point_count = set0.len() + ws_max;
        let variants = derived
            .spec
            .tree
            .variants
            .iter()
            .map(|(&k, &v)| (k.to_string(), v))
            .collect();
        staged.push(StagedMilestoneView {
            milestone: derived.milestone,
            level: derived.level,
            set0,
            weapon_set_1: derived.spec.tree.weapon_set_1,
            weapon_set_2: derived.spec.tree.weapon_set_2,
            weapon_set_3: derived.spec.tree.weapon_set_3,
            ascendancy,
            attributes: TreeStateAttributeChoices {
                str: derived.spec.tree.attributes.str,
                dex: derived.spec.tree.attributes.dex,
                int: derived.spec.tree.attributes.int,
            },
            variants,
            point_count,
        });
    }
    Ok(staged)
}

fn split_set0_and_ascendancy(graph: &PassiveGraph, spec: &BuildSpec) -> (Vec<u32>, Vec<u32>) {
    let mut set0 = Vec::new();
    let mut ascendancy = Vec::new();
    for &nid in &spec.tree.nodes {
        let Some(node) = graph.node(nid) else {
            set0.push(nid);
            continue;
        };
        if node.is_start_node() {
            continue;
        }
        if node.ascendancy_id.is_some() {
            ascendancy.push(nid);
        } else {
            set0.push(nid);
        }
    }
    (set0, ascendancy)
}

fn build_overview_tree_state(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    passive_cov: &[PassiveCoverage],
) -> OverviewTreeState {
    let (set0, ascendancy) = split_set0_and_ascendancy(graph, spec);

    let mut explicit_nodes: BTreeSet<u32> = BTreeSet::new();
    explicit_nodes.extend(spec.tree.nodes.iter().copied());
    explicit_nodes.extend(spec.tree.weapon_set_1.iter().copied());
    explicit_nodes.extend(spec.tree.weapon_set_2.iter().copied());
    explicit_nodes.extend(spec.tree.weapon_set_3.iter().copied());
    if let Some(cls) = graph.class(&spec.character.class) {
        explicit_nodes.insert(cls.start_node_id);
        if !spec.character.ascendancy.is_empty()
            && let Some(asc) = graph.ascendancy(&spec.character.ascendancy)
        {
            explicit_nodes.insert(asc.start_node_id);
        }
    }

    let mut anointed_set: BTreeSet<u32> = BTreeSet::new();
    for cov in passive_cov {
        if !explicit_nodes.contains(&cov.node_id) {
            anointed_set.insert(cov.node_id);
        }
    }

    let socketed_jewel_keys: HashSet<&str> = spec
        .tree
        .jewels
        .iter()
        .filter(|(nid, _)| explicit_nodes.contains(nid))
        .map(|(_, key)| key.as_str())
        .collect();
    let asc_opt =
        (!spec.character.ascendancy.is_empty()).then_some(spec.character.ascendancy.as_str());

    for item in &spec.items {
        if item.slot.is_none() && !socketed_jewel_keys.contains(item.key.as_str()) {
            continue;
        }
        for line in item.raw.lines() {
            let stripped = strip_braces_prefix(line.trim());
            if let Some(rest) = stripped
                .get(..10)
                .filter(|p| p.eq_ignore_ascii_case("allocates "))
                .map(|_| stripped[10..].trim())
            {
                let clean_name = rest
                    .trim_end_matches("(enchant)")
                    .trim_end_matches("(implicit)")
                    .trim_end_matches("(crafted)")
                    .trim();
                for (&nid, base_node) in graph.nodes() {
                    let resolved = graph
                        .resolve_node_ref(nid, Some(&spec.character.class), asc_opt)
                        .unwrap_or(base_node);
                    if resolved.is_notable
                        && (resolved.name.eq_ignore_ascii_case(clean_name)
                            || clean_skilltree_stat_text(&resolved.name)
                                .eq_ignore_ascii_case(clean_name))
                    {
                        anointed_set.insert(nid);
                    }
                }
            }
        }
    }

    let variants: BTreeMap<String, u32> = spec
        .tree
        .variants
        .iter()
        .map(|(&k, &v)| (k.to_string(), v))
        .collect();
    let jewels: BTreeMap<String, String> = spec
        .tree
        .jewels
        .iter()
        .map(|(&k, v)| (k.to_string(), v.clone()))
        .collect();
    let allocation_order = if spec.tree.allocation_order.is_empty() {
        set0.clone()
    } else {
        spec.tree.allocation_order.clone()
    };

    OverviewTreeState {
        set0,
        weapon_set_1: spec.tree.weapon_set_1.clone(),
        weapon_set_2: spec.tree.weapon_set_2.clone(),
        weapon_set_3: spec.tree.weapon_set_3.clone(),
        ascendancy,
        anointed: anointed_set.into_iter().collect(),
        attributes: TreeStateAttributeChoices {
            str: spec.tree.attributes.str.clone(),
            dex: spec.tree.attributes.dex.clone(),
            int: spec.tree.attributes.int.clone(),
        },
        variants,
        jewels,
        allocation_order,
    }
}

fn compute_live_tree_diff(
    char_dir: &Path,
    graph: &PassiveGraph,
    loaded_source: &str,
    loaded_spec_path: &Path,
    effective_milestone: &str,
    loaded_spec: &BuildSpec,
) -> Result<Option<LiveTreeDiffResponse>> {
    let planned_path = char_dir.join("spec.toml");
    let live_path = char_dir.join("live.toml");
    if !planned_path.is_file() || !live_path.is_file() {
        return Ok(None);
    }
    let has_override = has_sibling_milestone_override(loaded_spec_path, effective_milestone);
    let diff = if loaded_source == "planned" && !has_override {
        let live = BuildSpec::from_file(&live_path)
            .with_context(|| format!("failed to parse {}", live_path.display()))?;
        diff_passive_trees(graph, &live, loaded_spec)
    } else if loaded_source == "live" && !has_override {
        let planned = BuildSpec::from_file(&planned_path)
            .with_context(|| format!("failed to parse {}", planned_path.display()))?;
        diff_passive_trees(graph, loaded_spec, &planned)
    } else {
        let planned = BuildSpec::from_file(&planned_path)
            .with_context(|| format!("failed to parse {}", planned_path.display()))?;
        let live = BuildSpec::from_file(&live_path)
            .with_context(|| format!("failed to parse {}", live_path.display()))?;
        diff_passive_trees(graph, &live, &planned)
    };
    Ok(Some(LiveTreeDiffResponse {
        only_in_planned: diff.added.into_iter().map(|n| n.id).collect(),
        only_in_live: diff.removed.into_iter().map(|n| n.id).collect(),
    }))
}
