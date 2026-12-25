use std::collections::BTreeSet;

use serde_json::json;
use tracing::{info, warn};

use crate::buildspec::BuildSpec;
use crate::character::{
    LoggedAllocation, RejectReason, apply_logged_passive_allocations, attr_display_label,
    character_dir, default_attr_short_for_class, load_character, node_attribute_choice,
    normalize_confirmed_attributes, save_character,
};
use crate::copilot::{HudToastKind, HudToastMessage, HudTone};

use super::api::{ApiError, AppState};
use super::companion_progress::report_unmatched_character;
use super::companion_types::PendingPassive;
use super::live_ops::LiveEdit;

struct ApplyLoggedResult {
    applied_names: Vec<String>,
    unconfirmed_added: usize,
    attr_toast_subtitle: Option<String>,
    out_of_sync: Option<(String, Vec<PendingPassive>)>,
    unknown_errors: Vec<String>,
}

/// Put passives that `Client.txt` says the player allocated (`(timestamp, string id)`, oldest
/// first) on the live tree, advance the profile's passive cursor, flag provisional or re-taken
/// attribute picks, and raise out-of-sync notices when allocations no longer fit.
pub(crate) fn apply_logged_allocations(
    state: &AppState,
    slug: &str,
    allocations: &[(String, String)],
) {
    match apply_logged_allocations_inner(state, slug, allocations) {
        Ok(result) => {
            if !result.applied_names.is_empty() || result.unconfirmed_added > 0 {
                if !result.applied_names.is_empty() {
                    info!(
                        target: "poe2lab::companion",
                        slug = %slug,
                        passives = %result.applied_names.join(", "),
                        "allocated live passives from Client.txt"
                    );
                }
                let mut payload = json!({
                    "slug": slug,
                    "kind": "passive",
                    "names": result.applied_names,
                });
                if result.unconfirmed_added > 0 {
                    payload["unconfirmed"] = json!(result.unconfirmed_added);
                }
                state.companion.broadcast_json("live_updated", &payload);
            }
            if let Some(subtitle) = result.attr_toast_subtitle {
                state.companion.dispatch_hud_toast(HudToastMessage {
                    subtitle: Some(subtitle),
                    metrics: vec!["Confirm in the workbench".to_string()],
                    ..HudToastMessage::new(
                        HudToastKind::Info,
                        HudTone::Warn,
                        "Attribute passive: which did you pick?",
                    )
                });
            }
            if let Some((timestamp, passives)) = result.out_of_sync {
                let first_name = passives
                    .first()
                    .map(|p| p.name.as_str())
                    .unwrap_or("Passive");
                state
                    .companion
                    .offer_tree_resync(slug, &timestamp, passives.clone());
                state.companion.broadcast_json(
                    "live_updated",
                    &json!({
                        "slug": slug,
                        "kind": "tree_out_of_sync",
                        "passives": passives,
                    }),
                );
                state.companion.dispatch_hud_toast(HudToastMessage {
                    subtitle: Some(format!(
                        "{first_name} did not fit: did you refund a passive?"
                    )),
                    metrics: vec!["Fix it in the workbench".to_string()],
                    ..HudToastMessage::new(
                        HudToastKind::Info,
                        HudTone::Warn,
                        "Live tree out of sync",
                    )
                });
            }
            if !result.unknown_errors.is_empty() {
                report_unmatched_character(
                    state,
                    format!(
                        "Client.txt passive allocation(s) not placed on the live tree of '{slug}': {}; set them in the Tree view or import a PoB2 code",
                        result.unknown_errors.join("; ")
                    ),
                );
            }
        }
        Err(err) => {
            let msg = err.message();
            warn!(slug = %slug, error = %msg, "failed to apply Client.txt passive allocations");
            state.companion.set_last_error(Some(msg));
        }
    }
}

fn apply_logged_allocations_inner(
    state: &AppState,
    slug: &str,
    allocations: &[(String, String)],
) -> Result<ApplyLoggedResult, ApiError> {
    let edit = LiveEdit::open(state, slug)?;
    let res = state.resources();
    let mut live = edit.read_spec()?;
    let planned_path = character_dir(&state.paths, &edit.slug)?.join("spec.toml");
    let planned = BuildSpec::from_file(&planned_path).ok();
    let before = (live.tree.clone(), live.character.ascendancy.clone());
    let logged: Vec<LoggedAllocation> = allocations
        .iter()
        .map(|(ts, sid)| LoggedAllocation {
            string_id: sid.clone(),
            after_cursor: edit
                .profile
                .passive_log_cursor
                .as_deref()
                .is_some_and(|cursor| ts.as_str() > cursor),
        })
        .collect();
    let outcome = apply_logged_passive_allocations(
        &mut live,
        planned.as_ref(),
        &res.graph,
        &edit.ms_ctx,
        &logged,
    );
    let mut names: Vec<String> = outcome
        .applied
        .iter()
        .filter_map(|sid| {
            res.graph
                .nodes()
                .iter()
                .find(|n| n.string_id.eq_ignore_ascii_case(sid))
                .map(|n| n.name.clone())
        })
        .collect();
    let retaken_attr_ids: Vec<u32> = outcome
        .reallocated
        .iter()
        .copied()
        .filter(|id| res.graph.node(*id).is_some_and(|n| n.is_generic_attribute))
        .collect();
    let mut out_of_sync_passives = Vec::new();
    let mut out_of_sync_ts = None;
    let mut unknown_errors = Vec::new();
    for rej in &outcome.rejected {
        match rej.reason {
            RejectReason::UnknownId => {
                unknown_errors.push(format!("{} (unknown passive id)", rej.string_id));
            }
            RejectReason::NotConnected | RejectReason::OverBudget => {
                if let Some(node_id) = rej.node_id {
                    if let Some((ts, _)) = allocations
                        .iter()
                        .rev()
                        .find(|(_, sid)| sid.eq_ignore_ascii_case(&rej.string_id))
                    {
                        out_of_sync_ts = Some(ts.clone());
                    }
                    out_of_sync_passives.push(PendingPassive {
                        node_id,
                        string_id: rej.string_id.clone(),
                        name: rej.name.clone(),
                        reason: rej.reason.as_str().to_string(),
                    });
                }
            }
        }
    }

    let mut tree_changed = before != (live.tree.clone(), live.character.ascendancy.clone());
    let mut persisted_provisional = Vec::new();
    if tree_changed {
        match edit.validate(&live, "Client.txt passive allocations") {
            Ok(()) => {
                edit.save(&live)?;
                persisted_provisional = outcome.provisional;
            }
            Err(err) => {
                unknown_errors.push(format!(
                    "{} (PoB2 rejected the tree: {})",
                    names.join(", "),
                    err.message()
                ));
                names.clear();
                tree_changed = false;
            }
        }
    }

    let unconfirmed_set: BTreeSet<u32> = persisted_provisional
        .iter()
        .chain(&retaken_attr_ids)
        .copied()
        .collect();

    let attr_toast_subtitle = if let Some(&nid) = persisted_provisional.first() {
        let from_plan = planned
            .as_ref()
            .is_some_and(|p| node_attribute_choice(p, nid).is_some());
        let attr = node_attribute_choice(&live, nid)
            .unwrap_or_else(|| default_attr_short_for_class(&res.graph, &live.character.class));
        let source = if from_plan { "plan" } else { "class default" };
        Some(format!(
            "Recorded as {} ({source})",
            attr_display_label(attr)
        ))
    } else if !retaken_attr_ids.is_empty() {
        Some("Re-taken: did you change it?".to_string())
    } else {
        None
    };

    if allocations.last().is_some() || !unconfirmed_set.is_empty() {
        let _guard = state.builds_gate.begin_internal_write();
        let mut fresh = load_character(&state.paths, &edit.slug)?;
        if let Some((last_ts, _)) = allocations.last() {
            fresh.passive_log_cursor = Some(last_ts.clone());
        }
        fresh
            .confirmed_attribute_nodes
            .retain(|id| !unconfirmed_set.contains(id));
        if tree_changed {
            normalize_confirmed_attributes(&mut fresh.confirmed_attribute_nodes, &live, &res.graph);
        }
        save_character(&state.paths, &fresh)?;
    }

    if tree_changed || !unconfirmed_set.is_empty() {
        state.invalidate_character_caches(&edit.slug);
    }

    let out_of_sync = (!out_of_sync_passives.is_empty()).then(|| {
        let ts = out_of_sync_ts
            .or_else(|| allocations.last().map(|(t, _)| t.clone()))
            .unwrap_or_default();
        (ts, out_of_sync_passives)
    });

    Ok(ApplyLoggedResult {
        applied_names: if tree_changed { names } else { Vec::new() },
        unconfirmed_added: unconfirmed_set.len(),
        attr_toast_subtitle,
        out_of_sync,
        unknown_errors,
    })
}
