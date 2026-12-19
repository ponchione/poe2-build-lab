use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use tracing::warn;

use crate::buildspec::{BuildSpec, LoadedBuildSpec};
use crate::character::{character_dir, diff_passive_trees};
use crate::eval::{EvalOptions, evaluate_loaded_with_supervisor};
use crate::guardrails::{
    AuditContext, AuditOptions, AuditResources, audit_spec_with_eval_and_context,
    derive_milestone_tree_only, primary_skill_group_for_ws,
};
use crate::ingest::clean_skilltree_stat_text;
use crate::pob::PassiveCoverage;
use crate::tree::PassiveGraph;

use super::api_cache::{CachedOverviewCore, OverviewCacheKey};
use super::api_milestone::{
    build_staged_milestones_sync, resolve_ui_milestone_spec, split_set0_and_ascendancy,
};
use super::api_pool::{
    build_headline_stats, file_sig, read_recent_copilot_logs, sibling_overrides_sig,
    strip_braces_prefix,
};
use super::{
    ApiError, AppState, LiveTreeDiffResponse, LoadedGameResources, OverviewEvalBlock,
    OverviewResponse, OverviewTreeState, TreeStateAttributeChoices, lock_ready_supervisor,
    resolve_char_profile_and_spec_path,
};
use crate::ui::skill_roadmap::{BuildOptionContext, build_skill_roadmap_sync};
use crate::ui::tree_progression::{build_tree_progression_sync, resolve_set0_leveling_order};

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
    res.milestones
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
        let (deaths, loot_evals) =
            read_recent_copilot_logs(&state.paths, &state.copilot_logs_cache, &clean_slug)?;
        let quest_tracker = res
            .quest_catalog
            .build_tracker_view(&profile.quest_flags, &profile.quest_choices);
        return Ok(OverviewResponse {
            character: profile,
            spec_source: norm_source,
            milestone: effective_milestone,
            milestone_source: cached.milestone_source.clone(),
            spec: cached.spec.clone(),
            tree_state: cached.tree_state.clone(),
            live_tree_diff: cached.live_tree_diff.clone(),
            staged_milestones: cached.staged_milestones.clone(),
            skill_roadmap: cached.skill_roadmap.clone(),
            tree_progression: cached.tree_progression.clone(),
            eval: cached.eval.clone(),
            audit: cached.audit.clone(),
            deaths,
            loot_evals,
            quest_tracker,
        });
    }

    let resolved = resolve_ui_milestone_spec(
        &state.paths,
        &res,
        &profile,
        &spec_path,
        &norm_source,
        &effective_milestone,
    )?;
    let loaded = LoadedBuildSpec {
        source: resolved.input_source.clone(),
        format: resolved.input_format,
        spec: resolved.spec.clone(),
        milestone: resolved.milestone.clone(),
        milestone_context: resolved.milestone_context.clone(),
        raw_xml: None,
    };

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
    let planned_path = char_dir.join("spec.toml");
    let stage_base_spec = if norm_source == "planned" {
        resolved.base_spec.clone()
    } else if planned_path.is_file() {
        BuildSpec::from_file(&planned_path).unwrap_or_else(|_| resolved.base_spec.clone())
    } else {
        resolved.base_spec.clone()
    };
    let stage_path = if planned_path.is_file() {
        &planned_path
    } else {
        spec_path.as_path()
    };
    let staged_milestones =
        build_staged_milestones_sync(&res, &stage_base_spec, stage_path, &profile)?;
    let option_ctx = BuildOptionContext::from_eval_outputs(&eval_outputs);
    let skill_roadmap = build_skill_roadmap_sync(
        &char_dir,
        &spec,
        &effective_milestone,
        spec.character.level,
        &res,
        Some(&option_ctx),
    )?;
    let tree_progression = build_tree_progression_sync(
        &char_dir,
        &stage_base_spec,
        &staged_milestones,
        &effective_milestone,
        spec.character.level,
        &res,
    )?;
    let tree_state = build_overview_tree_state(&res.graph, &spec, &eval_passive_cov);
    let live_tree_diff = compute_live_tree_diff(
        &char_dir,
        &res,
        &norm_source,
        &effective_milestone,
        &spec,
        &stage_base_spec,
    )?;

    let headline = build_headline_stats(&eval_outputs);
    let eval = OverviewEvalBlock {
        headline,
        raw_outputs: eval_outputs,
        warnings: eval_warnings,
    };

    let core = Arc::new(CachedOverviewCore {
        milestone_source: resolved.source,
        spec,
        tree_state,
        live_tree_diff,
        staged_milestones,
        skill_roadmap,
        tree_progression,
        eval,
        audit: audit_report,
    });
    state.overview_cache.insert(cache_key, Arc::clone(&core));

    let (deaths, loot_evals) =
        read_recent_copilot_logs(&state.paths, &state.copilot_logs_cache, &clean_slug)?;
    let quest_tracker = res
        .quest_catalog
        .build_tracker_view(&profile.quest_flags, &profile.quest_choices);

    Ok(OverviewResponse {
        character: profile,
        spec_source: norm_source,
        milestone: effective_milestone,
        milestone_source: core.milestone_source.clone(),
        spec: core.spec.clone(),
        tree_state: core.tree_state.clone(),
        live_tree_diff: core.live_tree_diff.clone(),
        staged_milestones: core.staged_milestones.clone(),
        skill_roadmap: core.skill_roadmap.clone(),
        tree_progression: core.tree_progression.clone(),
        eval: core.eval.clone(),
        audit: core.audit.clone(),
        deaths,
        loot_evals,
        quest_tracker,
    })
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

    let mut anoint_names: Vec<&str> = Vec::new();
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
                if !clean_name.is_empty() {
                    anoint_names.push(clean_name);
                }
            }
        }
    }
    if !anoint_names.is_empty() {
        let cls_ov = graph
            .class(&spec.character.class)
            .map(|c| &c.override_pairs);
        let asc_ov = asc_opt
            .and_then(|a| graph.ascendancy(a))
            .map(|a| &a.override_pairs);
        for (&nid, base_node) in graph.nodes() {
            let has_ov = cls_ov.is_some_and(|m| m.contains_key(&nid))
                || asc_ov.is_some_and(|m| m.contains_key(&nid));
            if !base_node.is_notable && !has_ov {
                continue;
            }
            let resolved = if has_ov {
                graph
                    .resolve_node_ref(nid, Some(&spec.character.class), asc_opt)
                    .unwrap_or(base_node)
            } else {
                base_node
            };
            if !resolved.is_notable {
                continue;
            }
            let cleaned_opt = resolved
                .name
                .contains('[')
                .then(|| clean_skilltree_stat_text(&resolved.name));
            if anoint_names.iter().any(|target| {
                resolved.name.eq_ignore_ascii_case(target)
                    || cleaned_opt
                        .as_deref()
                        .is_some_and(|c| c.eq_ignore_ascii_case(target))
            }) {
                anointed_set.insert(nid);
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
        resolve_set0_leveling_order(graph, spec)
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
    res: &LoadedGameResources,
    loaded_source: &str,
    effective_milestone: &str,
    loaded_spec: &BuildSpec,
    planned_base_spec: &BuildSpec,
) -> Result<Option<LiveTreeDiffResponse>> {
    let planned_path = char_dir.join("spec.toml");
    let live_path = char_dir.join("live.toml");
    if !planned_path.is_file() || !live_path.is_file() {
        return Ok(None);
    }
    let diff = if loaded_source == "planned" {
        let live = BuildSpec::from_file(&live_path)
            .with_context(|| format!("failed to parse {}", live_path.display()))?;
        diff_passive_trees(&res.graph, &live, loaded_spec)
    } else {
        let ms_prof = res.milestones.get(effective_milestone)?;
        let planned_stage = derive_milestone_tree_only(
            planned_base_spec,
            Some(&planned_path),
            ms_prof,
            &res.graph,
            false,
            0,
        )?;
        diff_passive_trees(&res.graph, loaded_spec, &planned_stage.spec)
    };
    Ok(Some(LiveTreeDiffResponse {
        only_in_planned: diff.added.into_iter().map(|n| n.id).collect(),
        only_in_live: diff.removed.into_iter().map(|n| n.id).collect(),
    }))
}
