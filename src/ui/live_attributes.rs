use serde_json::json;

use crate::buildspec::BuildSpec;
use crate::character::validate::non_empty_trimmed;
use crate::character::{
    CharacterProfile, LiveTreeToggleParams, allocated_generic_attribute_nodes,
    apply_live_tree_toggle, default_attr_short_for_class, load_character, load_snapshot_buildspec,
    node_attribute_choice, node_pool, normalize_confirmed_attributes, parse_attr_short,
    retain_tree_maps_for_allocated, save_character,
};
use crate::tree::{PassiveGraph, validate_tree_inferred};

use super::api::{ApiError, AppState, OverviewResponse, UnconfirmedAttribute};
use super::live_ops::{finish_live_edit, load_live_edit_target, validate_live_xml_with_pob};
use super::live_routes::{LiveAttributesRequest, LiveTreeResyncRequest};

pub(super) fn unconfirmed_attributes(
    spec: &BuildSpec,
    graph: &PassiveGraph,
    profile: &CharacterProfile,
) -> Vec<UnconfirmedAttribute> {
    let mut nodes: Vec<u32> = allocated_generic_attribute_nodes(spec, graph)
        .into_iter()
        .filter(|nid| !profile.confirmed_attribute_nodes.contains(nid))
        .filter(|nid| !spec.tree.attributes.other.contains_key(nid))
        .collect();
    nodes.sort_by_key(|&nid| {
        (
            spec.tree
                .allocation_order
                .iter()
                .position(|&id| id == nid)
                .unwrap_or(usize::MAX),
            nid,
        )
    });
    nodes
        .into_iter()
        .filter_map(|node_id| {
            let node = graph.node(node_id)?;
            let pool = node_pool(spec, node_id).unwrap_or("set0").to_string();
            let current = node_attribute_choice(spec, node_id)
                .unwrap_or_else(|| default_attr_short_for_class(graph, &spec.character.class))
                .to_string();
            Some(UnconfirmedAttribute {
                node_id,
                string_id: node.string_id.clone(),
                pool,
                current,
            })
        })
        .collect()
}

pub(super) fn update_confirmed_attributes(
    state: &AppState,
    slug: &str,
    add_ids: &[u32],
    remove_ids: &[u32],
    spec: &BuildSpec,
    graph: &PassiveGraph,
) -> Result<(), ApiError> {
    let _guard = state.builds_gate.begin_internal_write();
    let mut fresh = load_character(&state.paths, slug)?;
    let before = fresh.confirmed_attribute_nodes.clone();
    if !remove_ids.is_empty() {
        fresh
            .confirmed_attribute_nodes
            .retain(|id| !remove_ids.contains(id));
    }
    fresh.confirmed_attribute_nodes.extend_from_slice(add_ids);
    normalize_confirmed_attributes(&mut fresh.confirmed_attribute_nodes, spec, graph);
    if fresh.confirmed_attribute_nodes != before {
        save_character(&state.paths, &fresh)?;
    }
    Ok(())
}

pub(super) fn replace_confirmed_attributes(
    state: &AppState,
    slug: &str,
    spec: &BuildSpec,
    graph: &PassiveGraph,
) -> Result<CharacterProfile, ApiError> {
    let _guard = state.builds_gate.begin_internal_write();
    let mut fresh = load_character(&state.paths, slug)?;
    fresh.confirmed_attribute_nodes = allocated_generic_attribute_nodes(spec, graph);
    save_character(&state.paths, &fresh)?;
    Ok(fresh)
}

pub(crate) fn confirm_live_attributes_sync(
    state: &AppState,
    slug: &str,
    body: LiveAttributesRequest,
) -> Result<OverviewResponse, ApiError> {
    if body.choices.is_empty() {
        return Err(ApiError::BadRequest(
            "provide at least one attribute choice to confirm".to_string(),
        ));
    }
    let live_guard = state.lock_live_writes();
    let (clean_slug, _, live_path, ms_ctx) = load_live_edit_target(state, slug)?;
    let res = state.resources();
    let mut candidate_spec =
        BuildSpec::from_file(&live_path).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    ms_ctx.strip_milestone_env_config(&mut candidate_spec.config);

    let mut confirmed_ids = Vec::with_capacity(body.choices.len());
    for choice in &body.choices {
        let Some(node) = res.graph.node(choice.node_id) else {
            return Err(ApiError::BadRequest(format!(
                "passive node {} does not exist in PoE 2 v1.0 tree",
                choice.node_id
            )));
        };
        if !node.is_generic_attribute {
            return Err(ApiError::BadRequest(format!(
                "passive node {} is not a generic attribute node",
                choice.node_id
            )));
        }
        let Some(pool) = node_pool(&candidate_spec, choice.node_id) else {
            return Err(ApiError::BadRequest(format!(
                "passive node {} is not allocated on the live tree",
                choice.node_id
            )));
        };
        let Some(attr) = parse_attr_short(&choice.attribute) else {
            return Err(ApiError::BadRequest(format!(
                "invalid attribute '{}' for node {}; expected str, dex, or int",
                choice.attribute, choice.node_id
            )));
        };
        apply_live_tree_toggle(
            &mut candidate_spec,
            None,
            &res.graph,
            LiveTreeToggleParams {
                node_id: choice.node_id,
                allocated: true,
                pool: Some(pool),
                attribute: Some(attr),
                variant_effect_id: None,
            },
        )
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        confirmed_ids.push(choice.node_id);
    }

    let (_, validation) = validate_tree_inferred(&res.graph, &candidate_spec, &ms_ctx, false);
    if !validation.legal {
        let summary = validation
            .violations
            .first()
            .map(|v| v.message.clone())
            .unwrap_or_else(|| "Live passive tree failed 8-rule legality check".to_string());
        return Err(ApiError::TreeIllegal {
            message: summary,
            violations: validation.violations,
        });
    }

    validate_live_xml_with_pob(state, &candidate_spec, &ms_ctx, "live attribute picks")?;
    let count = confirmed_ids.len();
    update_confirmed_attributes(
        state,
        &clean_slug,
        &confirmed_ids,
        &[],
        &candidate_spec,
        &res.graph,
    )?;
    finish_live_edit(
        state,
        live_guard,
        &clean_slug,
        &candidate_spec,
        body.milestone.as_deref(),
        json!({ "slug": clean_slug, "kind": "attributes", "count": count }),
    )
}

pub(crate) fn resync_live_tree_sync(
    state: &AppState,
    slug: &str,
    body: LiveTreeResyncRequest,
) -> Result<OverviewResponse, ApiError> {
    let live_guard = state.lock_live_writes();
    let (clean_slug, profile, live_path, ms_ctx) = load_live_edit_target(state, slug)?;
    let resolved_code = non_empty_trimmed(body.code.as_deref())
        .map(ToOwned::to_owned)
        .or_else(|| state.companion.pending_share_code().map(|p| p.code))
        .ok_or_else(|| {
            ApiError::BadRequest(
                "no PoB2 share code provided and no pending share code detected".to_string(),
            )
        })?;
    let decoded = load_snapshot_buildspec(
        &resolved_code,
        Some(&profile.current_milestone),
        &state.paths,
    )
    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    if !decoded
        .spec
        .character
        .class
        .eq_ignore_ascii_case(&profile.class)
    {
        return Err(ApiError::BadRequest(format!(
            "PoB2 code is for class '{}', expected '{}'",
            decoded.spec.character.class, profile.class
        )));
    }
    let res = state.resources();
    let mut candidate_spec =
        BuildSpec::from_file(&live_path).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    ms_ctx.strip_milestone_env_config(&mut candidate_spec.config);
    let live_jewels = std::mem::take(&mut candidate_spec.tree.jewels);
    candidate_spec.tree = decoded.spec.tree;
    candidate_spec.tree.jewels = live_jewels;
    retain_tree_maps_for_allocated(&mut candidate_spec);
    candidate_spec.character.ascendancy = decoded.spec.character.ascendancy;

    let (_, validation) = validate_tree_inferred(&res.graph, &candidate_spec, &ms_ctx, false);
    if !validation.legal {
        let summary = validation
            .violations
            .first()
            .map(|v| v.message.clone())
            .unwrap_or_else(|| "Resynced passive tree failed 8-rule legality check".to_string());
        return Err(ApiError::TreeIllegal {
            message: summary,
            violations: validation.violations,
        });
    }

    validate_live_xml_with_pob(state, &candidate_spec, &ms_ctx, "live tree resync")?;
    replace_confirmed_attributes(state, &clean_slug, &candidate_spec, &res.graph)?;
    state.companion.clear_tree_resync_for(&clean_slug);
    finish_live_edit(
        state,
        live_guard,
        &clean_slug,
        &candidate_spec,
        body.milestone.as_deref(),
        json!({ "slug": clean_slug, "kind": "tree_resync" }),
    )
}
