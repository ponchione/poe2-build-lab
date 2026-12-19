use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::character::jsonl::{append_jsonl_record, count_jsonl_records, read_jsonl_records};
use crate::character::{
    ResolvedSpecTarget, character_dir, load_character, resolve_live_spec_target, validate_slug,
};
use crate::config::{WorkspacePaths, utc_now_iso8601};
use crate::pob::PobSupervisor;

use super::clipboard::{ClipboardPollEvent, ClipboardPoller, read_windows_clipboard_raw};
use super::clipboard_filter::{ClipboardPayload, classify_clipboard_payload};
use super::item_text::extract_base_type;

use super::verdict::summarize_headline_pcts;
use super::{
    ItemEvalOptions, ItemEvalReport, ItemEvalSession, ItemInputSource, LootEvalVerdict,
    classify_item_eval_verdict, evaluate_item_with_session, flag_level_requirement,
    normalize_raw_item_text,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LootEvalRecord {
    pub id: String,
    pub timestamp: String,
    pub item_name: String,
    pub base_type: String,
    pub slot: String,
    pub verdict: LootEvalVerdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_level: Option<u8>,
    pub dps_delta_pct: f64,
    pub phys_max_hit_delta_pct: f64,
    pub ehp_delta_pct: f64,
    #[serde(default)]
    pub unparsed_lines: Vec<String>,
    pub raw_text: String,
    pub report: ItemEvalReport,
}

#[derive(Debug, Clone)]
pub struct WatchOptions {
    pub char_slug: Option<String>,
    pub slot: Option<String>,
    pub milestone: Option<String>,
    pub interval_ms: u64,
    pub log_file: Option<PathBuf>,
}

impl Default for WatchOptions {
    fn default() -> Self {
        Self {
            char_slug: None,
            slot: None,
            milestone: None,
            interval_ms: 400,
            log_file: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchDirReport {
    pub slug: String,
    pub log_path: String,
    pub files_scanned: usize,
    pub items_evaluated: usize,
    pub skipped_non_items: usize,
    pub skipped_duplicates: usize,
    pub records: Vec<LootEvalRecord>,
    #[serde(default)]
    pub errors: Vec<String>,
}

/// Return `<workspace>/builds/<slug>/loot_evals.jsonl` after validating `slug`.
pub fn default_loot_evals_path(paths: &WorkspacePaths, slug: &str) -> Result<PathBuf> {
    let clean = validate_slug(slug)?;
    Ok(character_dir(paths, &clean)?.join("loot_evals.jsonl"))
}

/// Append a [`LootEvalRecord`] to an explicit JSONL path, creating parent directories if needed.
pub fn append_loot_eval_to_path(log_path: &Path, record: &LootEvalRecord) -> Result<()> {
    append_jsonl_record(log_path, record, "LootEvalRecord")
}

/// Append a [`LootEvalRecord`] to `builds/<slug>/loot_evals.jsonl` and return the path.
pub fn append_loot_eval(
    paths: &WorkspacePaths,
    slug: &str,
    record: &LootEvalRecord,
) -> Result<PathBuf> {
    let log_path = default_loot_evals_path(paths, slug)?;
    append_loot_eval_to_path(&log_path, record)?;
    Ok(log_path)
}

/// Read all [`LootEvalRecord`] entries from an explicit JSONL path.
pub fn read_loot_evals_from_path(log_path: &Path) -> Result<Vec<LootEvalRecord>> {
    read_jsonl_records(log_path, "LootEvalRecord")
}

/// Load all [`LootEvalRecord`] entries from `builds/<slug>/loot_evals.jsonl`.
pub fn load_loot_evals(paths: &WorkspacePaths, slug: &str) -> Result<Vec<LootEvalRecord>> {
    let log_path = default_loot_evals_path(paths, slug)?;
    read_loot_evals_from_path(&log_path)
}

/// Construct a [`LootEvalRecord`] from an evaluated [`ItemEvalReport`] and raw item text.
pub fn build_loot_eval_record(
    id: String,
    raw_text: String,
    report: ItemEvalReport,
) -> LootEvalRecord {
    let timestamp = utc_now_iso8601();
    let verdict = classify_item_eval_verdict(&report);
    let (dps_delta_pct, phys_max_hit_delta_pct, ehp_delta_pct) = summarize_headline_pcts(&report);

    let mut unparsed_lines = report.unparsed_lines.clone();
    for p in &report.partial_lines {
        unparsed_lines.push(format!("{} [partial extra: {}]", p.line, p.extra));
    }

    let base_type = report
        .base_name
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| extract_base_type(&raw_text))
        .unwrap_or_else(|| report.item_name.clone());

    let baseline_source = report.baseline_source.clone();
    let baseline_level = report.baseline_level;
    LootEvalRecord {
        id,
        timestamp,
        item_name: report.item_name.clone(),
        base_type,
        slot: report.resolved_slot.clone(),
        verdict,
        baseline_source,
        baseline_level,
        dps_delta_pct,
        phys_max_hit_delta_pct,
        ehp_delta_pct,
        unparsed_lines,
        raw_text,
        report,
    }
}

fn resolve_watch_target(
    paths: &WorkspacePaths,
    opts: &WatchOptions,
) -> Result<(ResolvedSpecTarget, String, PathBuf)> {
    let target = resolve_live_spec_target(paths, None, opts.char_slug.as_deref())?;
    let slug = target
        .slug
        .clone()
        .ok_or_else(|| anyhow::anyhow!("watch requires a character workspace"))?;
    let log_path = match &opts.log_file {
        Some(p) => p.clone(),
        None => default_loot_evals_path(paths, &slug)?,
    };
    Ok((target, slug, log_path))
}

/// Evaluate a single clipboard snapshot (or explicit `raw_override` for offline tests) against
/// the target character, logging to `loot_evals.jsonl` if it is a valid PoE 2 item.
pub fn run_watch_once(
    paths: &WorkspacePaths,
    opts: &WatchOptions,
    raw_override: Option<&str>,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<Option<LootEvalRecord>> {
    let (target, _slug, log_path) = resolve_watch_target(paths, opts)?;

    let (raw_text, item_source) = match raw_override {
        Some(txt) => (txt.to_string(), ItemInputSource::Inline),
        None => (read_windows_clipboard_raw()?, ItemInputSource::Clipboard),
    };

    let ClipboardPayload::Poe2Item(item_text) = classify_clipboard_payload(None, &raw_text) else {
        return Ok(None);
    };

    let normalized = normalize_raw_item_text(&item_text)?;
    let mut sup = PobSupervisor::new(paths.clone(), boot_timeout, request_timeout)?;
    let mut session = ItemEvalSession::new();
    let mut eval_count = count_jsonl_records(&log_path);
    let ctx = EvalLogCtx {
        paths,
        target: &target,
        log_path: &log_path,
        opts,
    };
    let res = evaluate_and_log_item(
        &ctx,
        &mut sup,
        &mut session,
        &mut eval_count,
        &normalized,
        item_source,
    );
    let _ = sup.shutdown();
    res.map(Some)
}

/// Deterministically evaluate every `.txt` file in `dir` in sorted filename order, deduplicating
/// consecutive identical item strings and skipping non-item text files, appending all evaluated
/// items to `builds/<slug>/loot_evals.jsonl` (or `opts.log_file`).
pub fn run_watch_dir(
    paths: &WorkspacePaths,
    dir: &Path,
    opts: &WatchOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<WatchDirReport> {
    if !dir.is_dir() {
        bail!("watch --from-dir {} is not a directory", dir.display());
    }
    let (target, slug, log_path) = resolve_watch_target(paths, opts)?;

    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .with_context(|| format!("failed to read {}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
        })
        .collect();
    files.sort();

    let mut sup: Option<PobSupervisor> = None;
    let mut session = ItemEvalSession::new();
    let mut eval_count = count_jsonl_records(&log_path);
    let ctx = EvalLogCtx {
        paths,
        target: &target,
        log_path: &log_path,
        opts,
    };
    let mut last_seen: Option<String> = None;
    let mut records = Vec::new();
    let mut errors = Vec::new();
    let mut skipped_non_items = 0usize;
    let mut skipped_duplicates = 0usize;

    for path in &files {
        let raw = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(err) => {
                errors.push(format!("{}: {err}", path.display()));
                continue;
            }
        };
        let ClipboardPayload::Poe2Item(item_text) = classify_clipboard_payload(None, &raw) else {
            skipped_non_items += 1;
            continue;
        };
        let normalized = match normalize_raw_item_text(&item_text) {
            Ok(n) => n,
            Err(err) => {
                errors.push(format!("{}: {err}", path.display()));
                continue;
            }
        };
        if last_seen.as_deref() == Some(normalized.as_str()) {
            skipped_duplicates += 1;
            continue;
        }
        last_seen = Some(normalized.clone());

        if sup.is_none() {
            sup = Some(PobSupervisor::new(
                paths.clone(),
                boot_timeout,
                request_timeout,
            )?);
        }
        let active_sup = sup.as_mut().expect("supervisor initialized");
        let source = ItemInputSource::File {
            path: path.display().to_string(),
        };
        match evaluate_and_log_item(
            &ctx,
            active_sup,
            &mut session,
            &mut eval_count,
            &normalized,
            source,
        ) {
            Ok(rec) => records.push(rec),
            Err(err) => errors.push(format!("{}: {err:#}", path.display())),
        }
    }

    if let Some(s) = sup {
        let _ = s.shutdown();
    }

    Ok(WatchDirReport {
        slug,
        log_path: log_path.display().to_string(),
        files_scanned: files.len(),
        items_evaluated: records.len(),
        skipped_non_items,
        skipped_duplicates,
        records,
        errors,
    })
}

/// Continuously poll the Windows clipboard (or until `max_iterations` / `stop_signal`), keeping one
/// persistent [`PobSupervisor`] alive and logging each newly seen PoE 2 item to `loot_evals.jsonl`.
pub fn run_watch_loop<F>(
    paths: &WorkspacePaths,
    opts: &WatchOptions,
    max_iterations: Option<usize>,
    stop_signal: Option<&AtomicBool>,
    boot_timeout: Duration,
    request_timeout: Duration,
    mut on_record: F,
) -> Result<Vec<LootEvalRecord>>
where
    F: FnMut(&LootEvalRecord),
{
    let (target, _slug, log_path) = resolve_watch_target(paths, opts)?;

    let mut sup = PobSupervisor::new(paths.clone(), boot_timeout, request_timeout)?;
    let mut session = ItemEvalSession::new();
    let mut eval_count = count_jsonl_records(&log_path);
    let ctx = EvalLogCtx {
        paths,
        target: &target,
        log_path: &log_path,
        opts,
    };
    let mut poller = ClipboardPoller::new(opts.interval_ms);
    let mut last_seen: Option<String> = None;
    let mut records = Vec::new();
    let mut iteration = 0usize;

    loop {
        if stop_signal.is_some_and(|s| s.load(Ordering::Relaxed))
            || max_iterations.is_some_and(|max| iteration >= max)
        {
            break;
        }
        iteration += 1;

        let (event, slept_by_watcher) = poller.next_event();
        match event {
            ClipboardPollEvent::Text { source_app, text } => {
                match classify_clipboard_payload(source_app.as_deref(), &text) {
                    ClipboardPayload::Poe2Item(item_text) => {
                        if let Ok(normalized) = normalize_raw_item_text(&item_text)
                            && last_seen.as_deref() != Some(normalized.as_str())
                        {
                            last_seen = Some(normalized.clone());
                            match evaluate_and_log_item(
                                &ctx,
                                &mut sup,
                                &mut session,
                                &mut eval_count,
                                &normalized,
                                ItemInputSource::Clipboard,
                            ) {
                                Ok(rec) => {
                                    on_record(&rec);
                                    records.push(rec);
                                }
                                Err(err) => eprintln!("watch item-eval warning: {err:#}"),
                            }
                        }
                    }
                    _ => {
                        let trimmed = text.trim();
                        if !trimmed.is_empty() {
                            last_seen = Some(trimmed.to_string());
                        }
                    }
                }
            }
            ClipboardPollEvent::IgnoredApp(_) | ClipboardPollEvent::NoChange => {}
            ClipboardPollEvent::Warning(msg) => eprintln!("watch clipboard read warning: {msg}"),
        }

        if max_iterations.is_some_and(|max| iteration >= max)
            || stop_signal.is_some_and(|s| s.load(Ordering::Relaxed))
        {
            break;
        }
        poller.sleep_if_needed(slept_by_watcher);
    }

    drop(poller);
    let _ = sup.shutdown();
    Ok(records)
}

struct EvalLogCtx<'a> {
    paths: &'a WorkspacePaths,
    target: &'a ResolvedSpecTarget,
    log_path: &'a Path,
    opts: &'a WatchOptions,
}

fn evaluate_and_log_item(
    ctx: &EvalLogCtx<'_>,
    sup: &mut PobSupervisor,
    session: &mut ItemEvalSession,
    eval_count: &mut usize,
    normalized_raw_item: &str,
    item_source: ItemInputSource,
) -> Result<LootEvalRecord> {
    let eval_opts = ItemEvalOptions {
        slot: ctx.opts.slot.clone(),
        milestone: ctx
            .opts
            .milestone
            .clone()
            .or_else(|| ctx.target.default_milestone.clone()),
    };

    let mut report = evaluate_item_with_session(
        ctx.paths,
        sup,
        session,
        &ctx.target.input,
        normalized_raw_item,
        item_source,
        &eval_opts,
    )?;
    if let Some(slug) = ctx.target.slug.as_deref() {
        flag_level_requirement(&mut report, load_character(ctx.paths, slug)?.current_level);
    }

    let record_id = format!("loot-{:04}", *eval_count + 1);
    let record = build_loot_eval_record(record_id, normalized_raw_item.to_string(), report);
    append_loot_eval_to_path(ctx.log_path, &record)?;
    *eval_count += 1;
    Ok(record)
}
