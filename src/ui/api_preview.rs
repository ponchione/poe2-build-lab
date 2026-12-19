use std::collections::BTreeSet;
use std::sync::Arc;

use anyhow::Context;

use crate::buildspec::{GemSpec, SkillGroup, buildspec_to_xml};
use crate::guardrails::primary_skill_group_for_ws;
use crate::optimizer::{
    SensitivityOptions, SensitivityServiceReport, SupportRankOptions, SupportsServiceReport,
    sensitivity_with_supervisor, supports_with_supervisor,
};
use crate::pob::{DeltaNodeAdd, DeltaOverride, DeltaRequestOptions};
use crate::tree::validate_tree_inferred;

use super::api_cache::{
    CachedPreviewBaseline, CachedPreviewSpec, EVAL_PREVIEW_OUTPUT_KEYS, PreviewBaselineKey,
    PreviewMetrics, PreviewSpecKey,
};
use super::api_milestone::resolve_ui_milestone_spec;
use super::api_pool::{file_sig, sibling_overrides_sig};
use super::{
    ApiError, AppState, EvalPreviewDeltas, EvalPreviewRequest, EvalPreviewResponse,
    SensitivityRequest, SupportsRequest, lock_ready_supervisor, resolve_char_profile_and_spec_path,
};
use crate::ui::server::http_cache::fnv1a_64;
use crate::ui::skill_roadmap_index::load_or_cache_gem_meta_index;

fn normalize_pob2_attr_choice(raw: &str) -> Result<&'static str, ApiError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "str" | "strength" => Ok("Strength"),
        "dex" | "dexterity" => Ok("Dexterity"),
        "int" | "intelligence" => Ok("Intelligence"),
        other => Err(ApiError::BadRequest(format!(
            "invalid attribute choice '{other}' (expected str, dex, or int)"
        ))),
    }
}

pub(super) fn eval_preview_sync(
    state: &AppState,
    slug: &str,
    body: EvalPreviewRequest,
) -> Result<EvalPreviewResponse, ApiError> {
    let spec_src = body.spec_source.as_deref().unwrap_or("planned");
    let (_, profile, spec_path, norm_source) =
        resolve_char_profile_and_spec_path(&state.paths, slug, spec_src)?;
    let effective_milestone = body
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    let res = state.resources();
    let ms_profile = res
        .milestones
        .get(&effective_milestone)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let milestone_ctx = ms_profile.to_milestone_context();

    let base_spec_sig = file_sig(&spec_path);
    let sibling_sig = spec_path.parent().map(sibling_overrides_sig).unwrap_or(0);
    let spec_key = PreviewSpecKey {
        spec_path: spec_path.clone(),
        milestone: effective_milestone.clone(),
        base_spec_sig: base_spec_sig.clone(),
        sibling_override_sig: sibling_sig,
    };
    let cached_spec = if let Some(hit) = state.preview_cache.get_spec(&spec_key) {
        hit
    } else {
        let resolved = resolve_ui_milestone_spec(
            &state.paths,
            &res,
            &profile,
            &spec_path,
            &norm_source,
            &effective_milestone,
        )?;
        let (_, base_validation) =
            validate_tree_inferred(&res.graph, &resolved.spec, &milestone_ctx, false);
        let base_xml = buildspec_to_xml(&resolved.spec, &milestone_ctx)
            .context("failed to render base XML for eval-preview")?;
        let built = CachedPreviewSpec {
            base_xml_hash: fnv1a_64(base_xml.as_bytes()),
            base_xml_len: base_xml.len(),
            base_spec: Arc::new(resolved.spec),
            base_xml: Arc::new(base_xml),
            base_points_used: base_validation.budget.total_points_used,
            base_asc_points_used: base_validation.budget.ascendancy_points_used,
        };
        state.preview_cache.insert_spec(spec_key, built.clone());
        built
    };
    let base_spec = &cached_spec.base_spec;
    let mut candidate_spec = (**base_spec).clone();

    let mut remove_set: BTreeSet<u32> = body.remove_nodes.iter().copied().collect();
    for add in &body.add_nodes {
        if add.weapon_set > 3 {
            return Err(ApiError::BadRequest(format!(
                "invalid weapon_set {} for node {}",
                add.weapon_set, add.id
            )));
        }
        let was_allocated = candidate_spec.tree.nodes.contains(&add.id)
            || candidate_spec.tree.weapon_set_1.contains(&add.id)
            || candidate_spec.tree.weapon_set_2.contains(&add.id)
            || candidate_spec.tree.weapon_set_3.contains(&add.id);
        if was_allocated {
            remove_set.insert(add.id);
        }
    }

    for &nid in &remove_set {
        candidate_spec.tree.nodes.retain(|&id| id != nid);
        candidate_spec.tree.weapon_set_1.retain(|&id| id != nid);
        candidate_spec.tree.weapon_set_2.retain(|&id| id != nid);
        candidate_spec.tree.weapon_set_3.retain(|&id| id != nid);
        candidate_spec.tree.attributes.str.retain(|&id| id != nid);
        candidate_spec.tree.attributes.dex.retain(|&id| id != nid);
        candidate_spec.tree.attributes.int.retain(|&id| id != nid);
        candidate_spec.tree.attributes.other.remove(&nid);
        candidate_spec.tree.variants.remove(&nid);
    }

    let mut delta_adds: Vec<DeltaNodeAdd> = Vec::with_capacity(body.add_nodes.len());
    let mut edited_non_zero_ws: BTreeSet<u8> = BTreeSet::new();
    for add in &body.add_nodes {
        match add.weapon_set {
            0 => candidate_spec.tree.nodes.push(add.id),
            1 => {
                candidate_spec.tree.weapon_set_1.push(add.id);
                edited_non_zero_ws.insert(1);
            }
            2 => {
                candidate_spec.tree.weapon_set_2.push(add.id);
                edited_non_zero_ws.insert(2);
            }
            3 => {
                candidate_spec.tree.weapon_set_3.push(add.id);
                edited_non_zero_ws.insert(3);
            }
            _ => {}
        }
        let mut attr_opt: Option<String> = None;
        if let Some(ref raw_attr) = add.attribute {
            let pob_attr = normalize_pob2_attr_choice(raw_attr)?;
            attr_opt = Some(pob_attr.to_string());
            match pob_attr {
                "Strength" => candidate_spec.tree.attributes.str.push(add.id),
                "Dexterity" => candidate_spec.tree.attributes.dex.push(add.id),
                "Intelligence" => candidate_spec.tree.attributes.int.push(add.id),
                _ => {}
            }
        }
        if let Some(effect_id) = add.variant_effect_id {
            candidate_spec.tree.variants.insert(add.id, effect_id);
        }
        delta_adds.push(DeltaNodeAdd {
            node_id: add.id,
            alloc_mode: add.weapon_set,
            attribute: attr_opt,
            variant_effect_id: add.variant_effect_id,
        });
    }

    let (_, cand_validation) =
        validate_tree_inferred(&res.graph, &candidate_spec, &milestone_ctx, false);

    let target_ws = if edited_non_zero_ws.len() == 1 {
        *edited_non_zero_ws.iter().next().expect("single ws")
    } else {
        base_spec.character.weapon_set.clamp(1, 3)
    };
    let primary_group = primary_skill_group_for_ws(base_spec, target_ws);

    let base_points_used = cached_spec.base_points_used;
    let base_asc_points_used = cached_spec.base_asc_points_used;
    let mut points_delta =
        cand_validation.budget.total_points_used as i64 - base_points_used as i64;
    if points_delta == 0 {
        points_delta =
            cand_validation.budget.ascendancy_points_used as i64 - base_asc_points_used as i64;
    }

    if !cand_validation.legal {
        return Ok(EvalPreviewResponse {
            legal: false,
            violations: cand_validation.violations,
            points_delta,
            deltas: EvalPreviewDeltas::default(),
        });
    }

    let base_xml = cached_spec.base_xml.as_str();
    let baseline_key = PreviewBaselineKey {
        base_xml_hash: cached_spec.base_xml_hash,
        base_xml_len: cached_spec.base_xml_len,
        target_ws,
        primary_group,
    };
    let cached_baseline = state.preview_cache.get(&baseline_key, &base_spec_sig);

    let remove_list: Vec<u32> = remove_set.into_iter().collect();
    let candidate_override = DeltaOverride {
        add_nodes: if delta_adds.is_empty() {
            None
        } else {
            Some(delta_adds)
        },
        remove_nodes: if remove_list.is_empty() {
            None
        } else {
            Some(remove_list)
        },
        weapon_set: Some(target_ws),
        main_socket_group: Some(primary_group),
        use_full_dps: Some(true),
        ..Default::default()
    };
    let delta_opts = DeltaRequestOptions {
        output_keys: Some(EVAL_PREVIEW_OUTPUT_KEYS),
        include_skill_dps: Some(false),
        include_minion_outputs: Some(false),
        include_requirement_warnings: Some(false),
    };

    let (base_metrics, cand_metrics) = if let Some(cached) = cached_baseline {
        let results = {
            let mut sup = lock_ready_supervisor(state)?;
            sup.ensure_loaded_xml_fast(base_xml)
                .map_err(|e| anyhow::anyhow!("PoB2 worker failed to load base build: {e}"))?;
            sup.delta_with_options(&[candidate_override], &delta_opts)
                .map_err(|e| anyhow::anyhow!("PoB2 Tier A delta failed: {e}"))?
        };
        let cand_out = results
            .first()
            .ok_or_else(|| anyhow::anyhow!("missing candidate delta result"))?;
        (cached.outputs, PreviewMetrics::from_delta(cand_out))
    } else {
        let baseline_override = DeltaOverride {
            weapon_set: Some(target_ws),
            main_socket_group: Some(primary_group),
            use_full_dps: Some(true),
            ..Default::default()
        };
        let results = {
            let mut sup = lock_ready_supervisor(state)?;
            sup.ensure_loaded_xml_fast(base_xml)
                .map_err(|e| anyhow::anyhow!("PoB2 worker failed to load base build: {e}"))?;
            sup.delta_with_options(&[baseline_override, candidate_override], &delta_opts)
                .map_err(|e| anyhow::anyhow!("PoB2 Tier A delta failed: {e}"))?
        };
        let base_out = results
            .first()
            .ok_or_else(|| anyhow::anyhow!("missing baseline delta result"))?;
        let cand_out = results
            .get(1)
            .ok_or_else(|| anyhow::anyhow!("missing candidate delta result"))?;
        let base_metrics = PreviewMetrics::from_delta(base_out);
        let cand_metrics = PreviewMetrics::from_delta(cand_out);
        state.preview_cache.insert(
            baseline_key,
            CachedPreviewBaseline {
                outputs: base_metrics,
                base_points_used,
                base_asc_points_used,
                base_spec_sig,
            },
        );
        (base_metrics, cand_metrics)
    };

    let deltas = cand_metrics.deltas_from(base_metrics);

    Ok(EvalPreviewResponse {
        legal: true,
        violations: Vec::new(),
        points_delta,
        deltas,
    })
}

pub(super) fn supports_sync(
    state: &AppState,
    slug: &str,
    body: SupportsRequest,
) -> Result<SupportsServiceReport, ApiError> {
    let spec_src = body.spec_source.as_deref().unwrap_or("planned");
    let (_, profile, spec_path, norm_source) =
        resolve_char_profile_and_spec_path(&state.paths, slug, spec_src)?;
    let milestone = body
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    let res = state.resources();
    let resolved = resolve_ui_milestone_spec(
        &state.paths,
        &res,
        &profile,
        &spec_path,
        &norm_source,
        &milestone,
    )?;
    let db = res.db_pool.checkout()?;
    let mut eval_spec = resolved.spec;
    let (group_index, replace_gem_index) = if let Some(raw_gem_id) = body
        .gem_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let meta = load_or_cache_gem_meta_index(&db)
            .lookup(raw_gem_id)
            .cloned()
            .ok_or_else(|| {
                ApiError::BadRequest(format!("unknown active gem '{raw_gem_id}' in poe2.db"))
            })?;
        if meta.is_support {
            return Err(ApiError::BadRequest(format!(
                "'{}' is a support gem, expected an active or spirit gem",
                meta.name
            )));
        }
        let ms_max = res
            .milestones
            .get(&milestone)
            .map(|m| m.max_gem_level)
            .unwrap_or(1);
        let level = body
            .gem_level
            .unwrap_or_else(|| ms_max.max(meta.tier))
            .clamp(1, 20);
        let ws = eval_spec.character.weapon_set.clamp(1, 3);
        eval_spec.skills.push(SkillGroup {
            role: if meta.is_spirit {
                "aura_reservation"
            } else {
                "optional"
            }
            .to_string(),
            enabled: true,
            sets: vec![ws],
            full_dps: false,
            label: Some(meta.name),
            main_active_skill: 1,
            gems: vec![GemSpec {
                id: meta.canonical_id,
                level,
                quality: 0,
                enabled: true,
                ..Default::default()
            }],
            ..Default::default()
        });
        (eval_spec.skills.len(), None)
    } else {
        if eval_spec.skills.is_empty() {
            let src_file = if norm_source == "live" {
                "live.toml"
            } else {
                "spec.toml"
            };
            return Err(ApiError::BadRequest(format!(
                "character has no skill groups configured in {src_file}"
            )));
        }
        (body.group_index.unwrap_or(1), body.replace_gem_index)
    };
    let opts = SupportRankOptions {
        milestone: Some(milestone),
        group_index,
        replace_gem_index,
        stat_set: body.stat_set,
        top_n: body.top.unwrap_or(25),
        ..Default::default()
    };
    let mut sup = lock_ready_supervisor(state)?;
    supports_with_supervisor(
        &state.paths,
        &mut sup,
        &db,
        &res.keys,
        &res.milestones,
        resolved.input_source,
        resolved.input_format,
        &eval_spec,
        &opts,
    )
    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))
}

pub(super) fn sensitivity_sync(
    state: &AppState,
    slug: &str,
    body: SensitivityRequest,
) -> Result<SensitivityServiceReport, ApiError> {
    let spec_src = body.spec_source.as_deref().unwrap_or("planned");
    let (_, profile, spec_path, norm_source) =
        resolve_char_profile_and_spec_path(&state.paths, slug, spec_src)?;
    let milestone = body
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    let res = state.resources();
    let resolved = resolve_ui_milestone_spec(
        &state.paths,
        &res,
        &profile,
        &spec_path,
        &norm_source,
        &milestone,
    )?;
    let opts = SensitivityOptions {
        milestone: Some(milestone),
        weapon_set: body.weapon_set,
        ..Default::default()
    };
    let mut sup = lock_ready_supervisor(state)?;
    sensitivity_with_supervisor(
        &state.paths,
        &mut sup,
        &res.keys,
        &res.milestones,
        resolved.input_source,
        resolved.input_format,
        &resolved.spec,
        &opts,
    )
    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))
}
