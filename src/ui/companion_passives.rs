use serde_json::json;
use tracing::{info, warn};

use crate::buildspec::BuildSpec;
use crate::character::{
    apply_logged_passive_allocations, character_dir, load_character, save_character,
};

use super::api::{ApiError, AppState, api_error_message, resolve_live_spec};
use super::companion_progress::report_unmatched_character;
use super::live_ops::{persist_live_spec, validate_live_xml_with_pob};

/// Put passives that `Client.txt` says the player allocated (`(timestamp, string id)`, oldest
/// first) on the live tree, advance the profile's passive cursor, and tell the UI what changed
/// or what could not be placed.
pub(crate) fn apply_logged_allocations(
    state: &AppState,
    slug: &str,
    allocations: &[(String, String)],
) {
    match apply_logged_allocations_inner(state, slug, allocations) {
        Ok((applied, rejected)) => {
            if !applied.is_empty() {
                info!(target: "poe2lab::companion", slug = %slug, passives = %applied.join(", "), "allocated live passives from Client.txt");
                state.companion.broadcast_json(
                    "live_updated",
                    &json!({ "slug": slug, "kind": "passive", "names": applied }),
                );
            }
            if !rejected.is_empty() {
                report_unmatched_character(
                    state,
                    format!(
                        "Client.txt passive allocation(s) not placed on the live tree of '{slug}': {}; set them in the Tree view or import a PoB2 code",
                        rejected.join("; ")
                    ),
                );
            }
        }
        Err(err) => {
            let msg = api_error_message(&err);
            warn!(slug = %slug, error = %msg, "failed to apply Client.txt passive allocations");
            state.companion.set_last_error(Some(msg));
        }
    }
}

fn apply_logged_allocations_inner(
    state: &AppState,
    slug: &str,
    allocations: &[(String, String)],
) -> Result<(Vec<String>, Vec<String>), ApiError> {
    let _live = state.lock_live_writes();
    let (clean_slug, profile, live_path) = resolve_live_spec(state, slug)?;
    let res = state.resources();
    let ms_ctx = res
        .milestones
        .get(&profile.current_milestone)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?
        .to_milestone_context();
    let mut live =
        BuildSpec::from_file(&live_path).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    ms_ctx.strip_milestone_env_config(&mut live.config);
    let planned_path = character_dir(&state.paths, &clean_slug)?.join("spec.toml");
    let planned = planned_path
        .is_file()
        .then(|| BuildSpec::from_file(&planned_path).ok())
        .flatten();
    let before = (live.tree.clone(), live.character.ascendancy.clone());
    let string_ids: Vec<String> = allocations.iter().map(|(_, sid)| sid.clone()).collect();
    let (applied, mut rejected) = apply_logged_passive_allocations(
        &mut live,
        planned.as_ref(),
        &res.graph,
        &ms_ctx,
        &string_ids,
    );
    let mut names: Vec<String> = applied
        .iter()
        .filter_map(|sid| {
            res.graph
                .nodes()
                .values()
                .find(|n| n.string_id.eq_ignore_ascii_case(sid))
                .map(|n| n.name.clone())
        })
        .collect();
    let mut tree_changed = before != (live.tree.clone(), live.character.ascendancy.clone());
    if tree_changed {
        match validate_live_xml_with_pob(state, &live, &ms_ctx, "Client.txt passive allocations") {
            Ok(()) => persist_live_spec(state, &clean_slug, &live)?,
            Err(err) => {
                rejected.push(format!(
                    "{} (PoB2 rejected the tree: {})",
                    names.join(", "),
                    api_error_message(&err)
                ));
                names.clear();
                tree_changed = false;
            }
        }
    }
    if let Some((last_ts, _)) = allocations.last() {
        let _guard = state.builds_gate.begin_internal_write();
        let mut fresh = load_character(&state.paths, &clean_slug)?;
        fresh.passive_log_cursor = Some(last_ts.clone());
        save_character(&state.paths, &fresh)?;
    }
    if tree_changed {
        state.invalidate_character_caches(&clean_slug);
    }
    Ok((if tree_changed { names } else { Vec::new() }, rejected))
}
