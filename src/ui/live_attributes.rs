use serde_json::json;

use crate::buildspec::BuildSpec;
use crate::character::validate::non_empty_trimmed;
use crate::character::{
    CharacterProfile, LiveTreeToggleParams, allocated_generic_attribute_nodes,
    apply_live_tree_toggle, default_attr_short_for_class, load_character, load_snapshot_buildspec,
    node_attribute_choice, node_pool, normalize_confirmed_attributes, parse_attr_short,
    retain_tree_maps_for_allocated, save_character,
};
use crate::tree::PassiveGraph;

use super::api::{ApiError, AppState, OverviewResponse, UnconfirmedAttribute};
use super::live_ops::LiveEdit;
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
    let edit = LiveEdit::open(state, slug)?;
    let res = state.resources();
    let mut spec = edit.read_spec()?;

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
        let Some(pool) = node_pool(&spec, choice.node_id) else {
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
            &mut spec,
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
        .map_err(ApiError::bad_request)?;
        confirmed_ids.push(choice.node_id);
    }

    edit.require_legal_tree(&res.graph, &spec)?;
    edit.validate(&spec, "live attribute picks")?;
    update_confirmed_attributes(state, &edit.slug, &confirmed_ids, &[], &spec, &res.graph)?;
    let event = json!({ "kind": "attributes", "count": confirmed_ids.len() });
    edit.finish(&spec, body.milestone.as_deref(), event)
}

/// The share code sent with a request, else the one last copied from PoB2.
pub(super) fn share_code_or_pending(
    state: &AppState,
    code: Option<&str>,
) -> Result<String, ApiError> {
    non_empty_trimmed(code)
        .map(ToOwned::to_owned)
        .or_else(|| state.companion.pending_share_code().map(|p| p.code))
        .ok_or_else(|| {
            ApiError::BadRequest(
                "no PoB2 share code provided and no pending share code detected".to_string(),
            )
        })
}

pub(crate) fn resync_live_tree_sync(
    state: &AppState,
    slug: &str,
    body: LiveTreeResyncRequest,
) -> Result<OverviewResponse, ApiError> {
    let edit = LiveEdit::open(state, slug)?;
    let code = share_code_or_pending(state, body.code.as_deref())?;
    let live_milestone = Some(edit.profile.current_milestone.as_str());
    let decoded = load_snapshot_buildspec(&code, live_milestone, &state.paths)
        .map_err(ApiError::bad_request)?
        .spec;
    if !decoded
        .character
        .class
        .eq_ignore_ascii_case(&edit.profile.class)
    {
        return Err(ApiError::BadRequest(format!(
            "PoB2 code is for class '{}', expected '{}'",
            decoded.character.class, edit.profile.class
        )));
    }
    let res = state.resources();
    let mut spec = edit.read_spec()?;
    let live_jewels = std::mem::take(&mut spec.tree.jewels);
    spec.tree = decoded.tree;
    spec.tree.jewels = live_jewels;
    retain_tree_maps_for_allocated(&mut spec);
    spec.character.ascendancy = decoded.character.ascendancy;

    edit.require_legal_tree(&res.graph, &spec)?;
    edit.validate(&spec, "live tree resync")?;
    replace_confirmed_attributes(state, &edit.slug, &spec, &res.graph)?;
    state.companion.clear_tree_resync_for(&edit.slug);
    edit.finish(
        &spec,
        body.milestone.as_deref(),
        json!({ "kind": "tree_resync" }),
    )
}
