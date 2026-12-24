use std::sync::PoisonError;
use std::time::{Duration, Instant};

use serde_json::json;
use tracing::{info, warn};

use crate::buildspec::BuildSpec;
use crate::character::validate::non_empty_trimmed;
use crate::character::{
    LiveSkillAction, find_worn_item, get_active_character, stable_item_text, store,
};
use crate::copilot::{
    ClipboardPayload, HudToastMessage, ItemEvalOptions, ItemInputSource, append_loot_eval,
    build_loot_eval_record, default_loot_evals_path, display_name_from_header,
    evaluate_item_with_session, flag_level_requirement, is_unidentified, normalize_raw_item_text,
    parse_cut_gem_text,
};

use super::api::{
    ApiError, AppState, ItemEvalUiResponse, api_error_message, lock_scan_supervisor,
    resolve_live_spec,
};
use super::companion_clipboard::handle_companion_clipboard_insight;
use super::companion_hud::{
    build_item_failed_hud_toast, build_loot_eval_hud_toast, build_saved_hud_toast,
};
use super::live_equip::save_live_item_sync;
use super::live_ops::save_live_skills_sync;
use super::live_routes::LiveEquipRequest;

const REPEAT_WINDOW: Duration = Duration::from_secs(120);
const JUST_SAVED_WINDOW: Duration = Duration::from_secs(120);

/// What was copied last and which slots were just filled, so a second copy of the same item or gem
/// can be saved as worn.
#[derive(Debug, Default)]
pub(super) struct ScanMemory {
    last: Option<LastScan>,
    saved: Vec<(String, Instant)>,
}

#[derive(Debug)]
struct LastScan {
    text: String,
    slots: Vec<String>,
    at: Instant,
}

impl ScanMemory {
    fn remember(&mut self, text: String, slots: Vec<String>) {
        self.last = Some(LastScan {
            text,
            slots,
            at: Instant::now(),
        });
    }

    /// The slots of the last copy, best first, when `text` is that copy again.
    fn take_repeat(&mut self, text: &str) -> Option<Vec<String>> {
        self.last
            .take()
            .filter(|last| last.text == text && last.at.elapsed() < REPEAT_WINDOW)
            .map(|last| last.slots)
    }

    fn saved_age(&self, slot: &str) -> Option<Duration> {
        self.saved
            .iter()
            .find(|(saved, _)| saved == slot)
            .map(|(_, at)| at.elapsed())
            .filter(|age| *age < JUST_SAVED_WINDOW)
    }

    /// The best slot no scan has just filled, else the one filled longest ago, so saving both worn
    /// rings one after the other never puts the second over the first.
    fn slot_to_fill(&self, slots: &[String]) -> Option<String> {
        slots
            .iter()
            .find(|slot| self.saved_age(slot).is_none())
            .or_else(|| slots.iter().max_by_key(|slot| self.saved_age(slot)))
            .cloned()
    }

    fn note_saved(&mut self, slot: &str) {
        self.saved.retain(|(saved, _)| saved != slot);
        self.saved.push((slot.to_string(), Instant::now()));
    }
}

fn scan_memory<R>(state: &AppState, f: impl FnOnce(&mut ScanMemory) -> R) -> R {
    let mut inner = state
        .companion
        .inner
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    f(&mut inner.scan)
}

/// Handles an item or gem copied in game: the first copy is judged, and copying it again saves it
/// to the live sheet as worn.
pub(super) fn scan_copied(state: &AppState, payload: ClipboardPayload) {
    let slug = match get_active_character(&state.paths) {
        Ok(Some(slug)) => slug,
        Ok(None) => {
            warn!(target: "poe2lab::companion", "ignored copied item: no active character selected");
            return;
        }
        Err(err) => {
            warn!(target: "poe2lab::companion", error = %err, "failed to resolve active character for copied item");
            state.companion.set_last_error(Some(format!("{err:#}")));
            return;
        }
    };
    let scanned = match payload {
        ClipboardPayload::Poe2Item(raw) => scan_item(state, &slug, &raw).map(Some),
        ClipboardPayload::Gem(raw) => scan_gem(state, &slug, raw),
        _ => return,
    };
    match scanned {
        Ok(Some(toast)) => {
            state.companion.clear_clipboard_warning();
            state.companion.set_last_error(None);
            state.companion.dispatch_hud_toast(toast);
        }
        Ok(None) => {}
        Err(err) => {
            let msg = api_error_message(&err);
            warn!(target: "poe2lab::companion", slug = %slug, error = %msg, "copied item could not be read");
            state
                .companion
                .dispatch_hud_toast(build_item_failed_hud_toast("Couldn't use that copy", &msg));
            state.companion.set_last_error(Some(msg));
            state
                .companion
                .broadcast_json("companion_state", &state.companion.status_snapshot());
        }
    }
}

fn scan_item(state: &AppState, slug: &str, raw: &str) -> Result<HudToastMessage, ApiError> {
    let text = stable_item_text(raw);
    let repeat = scan_memory(state, |memory| memory.take_repeat(&text));
    let (_, _, live_path) = resolve_live_spec(state, slug)?;
    let live =
        BuildSpec::from_file(&live_path).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;

    if let Some(worn) = find_worn_item(&live, raw) {
        let name = display_name_from_header(raw);
        if !worn.changed {
            return Ok(build_saved_hud_toast(
                format!("WEARING: {name}"),
                format!("{} · drops are compared with this", worn.slot),
            ));
        }
        save_worn_item(state, slug, raw, &worn.slot)?;
        return Ok(build_saved_hud_toast(
            format!("UPDATED: {name}"),
            format!("{} · saved its new stats", worn.slot),
        ));
    }

    if let Some(slot) = repeat.and_then(|slots| scan_memory(state, |m| m.slot_to_fill(&slots))) {
        let replaced = save_worn_item(state, slug, raw, &slot)?;
        return Ok(build_saved_hud_toast(
            format!("SAVED AS WORN: {}", display_name_from_header(raw)),
            match replaced {
                Some(old) => format!("{slot} · replaced {old}"),
                None => format!("{slot} · was empty"),
            },
        ));
    }

    let resp = evaluate_and_record_item_sync(state, slug, raw, None)?;
    let slots = std::iter::once(&resp.report.resolved_slot)
        .chain(
            resp.report
                .alternate_slot_comparisons
                .iter()
                .map(|alt| &alt.slot),
        )
        .cloned()
        .collect();
    scan_memory(state, |memory| memory.remember(text, slots));
    info!(target: "poe2lab::companion", slug = %slug, item = %resp.record.item_name, slot = %resp.record.slot, verdict = ?resp.verdict, "judged copied item");
    state.companion.broadcast_json(
        "loot_eval",
        &json!({ "slug": slug, "verdict": resp.verdict, "record": resp.record }),
    );
    Ok(build_loot_eval_hud_toast(&resp.record, &resp.report))
}

fn save_worn_item(
    state: &AppState,
    slug: &str,
    raw: &str,
    slot: &str,
) -> Result<Option<String>, ApiError> {
    let saved = save_live_item_sync(
        state,
        slug,
        &LiveEquipRequest {
            raw_text: Some(raw.to_string()),
            slot: Some(slot.to_string()),
            ..Default::default()
        },
    )?;
    scan_memory(state, |memory| memory.note_saved(&saved.slot));
    info!(target: "poe2lab::companion", slug = %slug, slot = %saved.slot, item = saved.item_name.as_deref().unwrap_or(""), "saved copied item as worn");
    Ok(saved.replaced_item)
}

fn scan_gem(
    state: &AppState,
    slug: &str,
    raw: String,
) -> Result<Option<HudToastMessage>, ApiError> {
    let text = stable_item_text(&raw);
    if scan_memory(state, |memory| memory.take_repeat(&text)).is_none() {
        scan_memory(state, |memory| memory.remember(text, Vec::new()));
        handle_companion_clipboard_insight(state, ClipboardPayload::Gem(raw));
        return Ok(None);
    }
    let gem = parse_cut_gem_text(&raw);
    save_live_skills_sync(
        state,
        slug,
        LiveSkillAction::WearGem {
            gem_id: gem.name.clone(),
            level: gem.level,
            quality: gem.quality,
        },
    )?;
    info!(target: "poe2lab::companion", slug = %slug, gem = %gem.name, level = gem.level, "saved copied gem as used");
    Ok(Some(build_saved_hud_toast(
        format!("SAVED GEM: {}", gem.name),
        format!("Level {} · quality {}%", gem.level, gem.quality),
    )))
}

/// Judges an item against the live sheet and logs the verdict to `loot_evals.jsonl`.
pub(crate) fn evaluate_and_record_item_sync(
    state: &AppState,
    slug: &str,
    raw_text: &str,
    slot: Option<&str>,
) -> Result<ItemEvalUiResponse, ApiError> {
    if is_unidentified(raw_text) {
        return Err(ApiError::BadRequest(
            "Identify this item first, then copy it again".to_string(),
        ));
    }
    let (clean_slug, profile, live_path) = resolve_live_spec(state, slug)?;
    let build_input = live_path.display().to_string();

    let normalized =
        normalize_raw_item_text(raw_text).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let opts = ItemEvalOptions {
        slot: non_empty_trimmed(slot).map(ToOwned::to_owned),
        milestone: Some(profile.current_milestone.clone()),
    };

    let mut report = {
        let mut sup = lock_scan_supervisor(state)?;
        let mut session = state
            .item_eval_session
            .lock()
            .map_err(|_| ApiError::Internal(anyhow::anyhow!("item_eval_session mutex poisoned")))?;
        evaluate_item_with_session(
            &state.paths,
            &mut sup,
            &mut session,
            &build_input,
            &normalized,
            ItemInputSource::Inline,
            &opts,
        )
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?
    };
    flag_level_requirement(&mut report, profile.current_level);

    let loot_path = default_loot_evals_path(&state.paths, &clean_slug)?;
    let existing_count = store::count_jsonl_records(&loot_path);
    let record_id = format!("loot-{:04}", existing_count + 1);
    let record = build_loot_eval_record(record_id, normalized, report);
    {
        let _guard = state.builds_gate.begin_internal_write();
        append_loot_eval(&state.paths, &clean_slug, &record)?;
    }

    Ok(ItemEvalUiResponse {
        verdict: record.verdict,
        report: record.report.clone(),
        record,
    })
}
