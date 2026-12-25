use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use tracing::warn;

use crate::buildspec::{BuildSpec, LoadedBuildSpec};
use crate::character::character_dir;
use crate::eval::{EvalOptions, evaluate_loaded_with_supervisor};
use crate::guardrails::types::collect_allocated_passives;
use crate::guardrails::{
    AuditContext, AuditOptions, AuditResources, audit_spec_with_eval_and_context,
    primary_skill_group_for_ws,
};
use crate::ingest::clean_skilltree_stat_text;
use crate::pob::PassiveCoverage;
use crate::pob::headline::HeadlineStats;
use crate::tree::PassiveGraph;

use super::super::live_attributes::unconfirmed_attributes;
use super::super::live_spirit_gap::live_spirit_gap;
use super::api_cache::{CachedOverviewCore, OverviewCacheKey};
use super::api_milestone::{
    build_staged_milestones_sync, resolve_ui_milestone_spec, split_set0_and_ascendancy,
};
use super::api_pool::{file_sig, sibling_overrides_sig, strip_braces_prefix};
use super::{
    ApiError, AppState, LoadedGameResources, OverviewEvalBlock, OverviewResponse,
    OverviewTreeState, TreeStateAttributeChoices, lock_ready_supervisor,
    resolve_effective_milestone, resolve_live_spec,
};
use crate::character::CharacterProfile;
use crate::ui::skill_roadmap::{BuildOptionContext, build_skill_roadmap_sync};
use crate::ui::tree_progression::{build_tree_progression_sync, planned_set0_order};

/// Builds the workbench overview for a character's live state (`live.toml`, evaluated at the
/// character's own act) with the planned build staged at `compare_milestone`
/// (default: the character's live act).
pub fn compute_overview_sync(
    state: &AppState,
    slug: &str,
    compare_milestone: Option<&str>,
) -> Result<OverviewResponse, ApiError> {
    let (clean_slug, profile, live_path) = resolve_live_spec(state, slug)?;
    let milestone = resolve_effective_milestone(compare_milestone, &profile);
    let res = state.resources();
    for ms in [&profile.current_milestone, &milestone] {
        res.milestones.get(ms).map_err(ApiError::bad_request)?;
    }

    let char_dir = character_dir(&state.paths, &clean_slug)?;
    let cache_key = OverviewCacheKey {
        slug: clean_slug.clone(),
        effective_milestone: milestone.clone(),
        guardrail_profile: profile.guardrail_profile.clone(),
        planned_spec_sig: file_sig(&char_dir.join("spec.toml")),
        live_spec_sig: file_sig(&live_path),
        sibling_override_sig: sibling_overrides_sig(&char_dir),
        character_toml_sig: file_sig(&char_dir.join("character.toml")),
    };
    let core = match state.overview_cache.get(&cache_key) {
        Some(cached) => cached,
        None => {
            let built = Arc::new(build_overview_core(
                state, &res, &profile, &char_dir, &live_path, &milestone,
            )?);
            state.overview_cache.insert(cache_key, Arc::clone(&built));
            built
        }
    };

    let quest_tracker = res
        .quest_catalog
        .build_tracker_view(&profile.quest_flags, &profile.quest_choices);
    Ok(OverviewResponse {
        live_spirit_gap: live_spirit_gap(&res, &profile, &core.spec, &core.eval, &quest_tracker),
        unconfirmed_attributes: unconfirmed_attributes(&core.spec, &res.graph, &profile),
        live_tree_out_of_sync: state.companion.pending_tree_resync_for(&clean_slug),
        character: profile,
        milestone,
        spec: core.spec.clone(),
        tree_state: core.tree_state.clone(),
        staged_milestones: core.staged_milestones.clone(),
        skill_roadmap: core.skill_roadmap.clone(),
        tree_progression: core.tree_progression.clone(),
        eval: core.eval.clone(),
        audit: core.audit.clone(),
        quest_tracker,
    })
}

fn build_overview_core(
    state: &AppState,
    res: &LoadedGameResources,
    profile: &CharacterProfile,
    char_dir: &Path,
    live_path: &Path,
    effective_milestone: &str,
) -> Result<CachedOverviewCore, ApiError> {
    let live_milestone = &profile.current_milestone;
    let resolved =
        resolve_ui_milestone_spec(state, res, profile, live_path, "live", live_milestone)?;
    let loaded = LoadedBuildSpec {
        source: resolved.input_source,
        format: resolved.input_format,
        spec: resolved.spec,
        milestone: live_milestone.clone(),
        milestone_context: resolved.milestone_context,
        raw_xml: None,
    };

    let (audit, outputs, warnings, passive_cov) = {
        let mut sup = lock_ready_supervisor(state)?;

        let audit_opts = AuditOptions {
            profile: Some(profile.guardrail_profile.clone()),
            milestone: Some(live_milestone.clone()),
            ..AuditOptions::default()
        };
        let audit_ctx = AuditContext {
            upstream: Some(&res.upstream),
            export_index: Some(&res.export_index),
            skip_milestone_db_verify: true,
        };
        let audited = {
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
            audit_spec_with_eval_and_context(
                &mut sup,
                audit_res,
                loaded.source.clone(),
                loaded.format,
                &loaded.spec,
                &audit_opts,
                audit_ctx,
            )
        };

        let primary_ws = loaded.spec.character.weapon_set.clamp(1, 3);
        let primary_group = primary_skill_group_for_ws(&loaded.spec, primary_ws);
        let (audit, reused_eval) = match audited {
            Ok(out) => {
                let same_spec = out.headline_spec.as_ref() == Some(&loaded.spec);
                let reused = out.primary_eval.filter(|ev| {
                    same_spec
                        && ev.weapon_set == primary_ws
                        && ev.main_socket_group == primary_group
                });
                (Some(out.report), reused)
            }
            Err(err) => {
                warn!(slug = %profile.slug, error = %err, "audit failed while building UI overview");
                (None, None)
            }
        };

        if let Some(ev) = reused_eval {
            (audit, ev.outputs, ev.warnings, ev.coverage.passives)
        } else {
            let eval_opts = EvalOptions {
                milestone: Some(live_milestone.clone()),
                weapon_set: Some(primary_ws),
                main_socket_group: Some(primary_group),
            };
            let ev = evaluate_loaded_with_supervisor(&mut sup, &loaded, &res.upstream, &eval_opts)
                .with_context(|| {
                    format!(
                        "failed to evaluate live sheet of '{}' for overview",
                        profile.slug
                    )
                })?;
            (audit, ev.outputs, ev.warnings, ev.coverage.passives)
        }
    };

    let spec = loaded.spec;
    let planned_path = char_dir.join("spec.toml");
    let planned_spec = planned_path
        .is_file()
        .then(|| BuildSpec::from_file(&planned_path))
        .transpose()
        .with_context(|| format!("failed to parse {}", planned_path.display()))?;
    let (stage_base_spec, stage_path) = match &planned_spec {
        Some(plan) => (plan, planned_path.as_path()),
        None => (&spec, live_path),
    };
    let staged_milestones =
        build_staged_milestones_sync(res, stage_base_spec, stage_path, profile)?;
    let skill_roadmap = build_skill_roadmap_sync(
        char_dir,
        &spec,
        effective_milestone,
        spec.character.level,
        res,
        Some(&BuildOptionContext::from_eval_outputs(&outputs)),
        Some(&mut *lock_ready_supervisor(state)?),
    )?;
    let tree_progression = build_tree_progression_sync(
        char_dir,
        stage_base_spec,
        &staged_milestones,
        effective_milestone,
        spec.character.level,
        res,
    )?;
    Ok(CachedOverviewCore {
        tree_state: build_overview_tree_state(&res.graph, &spec, &passive_cov),
        spec,
        staged_milestones,
        skill_roadmap,
        tree_progression,
        eval: OverviewEvalBlock {
            headline: HeadlineStats::from_outputs(&outputs),
            raw_outputs: outputs,
            warnings,
        },
        audit,
    })
}

fn build_overview_tree_state(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    passive_cov: &[PassiveCoverage],
) -> OverviewTreeState {
    let (set0, ascendancy) = split_set0_and_ascendancy(graph, spec);
    let explicit_nodes = collect_allocated_passives(spec, Some(graph));
    let mut anointed: BTreeSet<u32> = passive_cov
        .iter()
        .map(|cov| cov.node_id)
        .filter(|nid| !explicit_nodes.contains(nid))
        .collect();

    let socketed_jewel_keys: HashSet<&str> = spec
        .tree
        .jewels
        .iter()
        .filter(|(nid, _)| explicit_nodes.contains(nid))
        .map(|(_, key)| key.as_str())
        .collect();
    let anoint_names: Vec<&str> = spec
        .items
        .iter()
        .filter(|item| item.slot.is_some() || socketed_jewel_keys.contains(item.key.as_str()))
        .flat_map(|item| item.raw.lines())
        .filter_map(|line| {
            strip_braces_prefix(line.trim())
                .split_at_checked("allocates ".len())
                .filter(|(verb, _)| verb.eq_ignore_ascii_case("allocates "))
        })
        .map(|(_, name)| {
            name.trim()
                .trim_end_matches("(enchant)")
                .trim_end_matches("(implicit)")
                .trim_end_matches("(crafted)")
                .trim()
        })
        .filter(|name| !name.is_empty())
        .collect();
    if !anoint_names.is_empty() {
        let class = Some(spec.character.class.as_str());
        let asc =
            (!spec.character.ascendancy.is_empty()).then_some(spec.character.ascendancy.as_str());
        for base_node in graph.nodes() {
            let nid = base_node.skill_id;
            let node = graph.resolve_node_ref(nid, class, asc).unwrap_or(base_node);
            if !node.is_notable {
                continue;
            }
            let cleaned = node
                .name
                .contains('[')
                .then(|| clean_skilltree_stat_text(&node.name));
            if anoint_names.iter().any(|target| {
                node.name.eq_ignore_ascii_case(target)
                    || cleaned
                        .as_deref()
                        .is_some_and(|c| c.eq_ignore_ascii_case(target))
            }) {
                anointed.insert(nid);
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
    OverviewTreeState {
        set0,
        weapon_set_1: spec.tree.weapon_set_1.clone(),
        weapon_set_2: spec.tree.weapon_set_2.clone(),
        weapon_set_3: spec.tree.weapon_set_3.clone(),
        ascendancy,
        anointed: anointed.into_iter().collect(),
        attributes: TreeStateAttributeChoices {
            str: spec.tree.attributes.str.clone(),
            dex: spec.tree.attributes.dex.clone(),
            int: spec.tree.attributes.int.clone(),
        },
        variants,
        jewels,
        allocation_order: planned_set0_order(graph, spec),
    }
}
