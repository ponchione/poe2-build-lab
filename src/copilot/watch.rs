use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::character::store::count_jsonl_records;
use crate::character::{ResolvedSpecTarget, character_dir, resolve_spec_target, validate_slug};
use crate::config::WorkspacePaths;
use crate::pob::PobSupervisor;

pub use super::clipboard::read_windows_clipboard_raw;
use super::clipboard::{ClipboardPollEvent, ClipboardPoller};
pub use super::clipboard_filter::is_poe2_item_clipboard;
use super::clipboard_filter::{ClipboardPayload, classify_clipboard_payload, starts_with_ascii_ci};

use super::{
    AttributeDeltas, ItemEvalOptions, ItemEvalReport, ItemEvalSession, ItemInputSource,
    MetricDelta, SpiritDeltas, WeaponSetItemDelta, evaluate_item_with_session,
    format_unix_secs_utc, normalize_raw_item_text,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LootEvalVerdict {
    Upgrade,
    Sidegrade,
    Downgrade,
    Warning,
}

impl LootEvalVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Upgrade => "upgrade",
            Self::Sidegrade => "sidegrade",
            Self::Downgrade => "downgrade",
            Self::Warning => "warning",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LootEvalRecord {
    pub id: String,
    pub timestamp: String,
    pub item_name: String,
    pub base_type: String,
    pub slot: String,
    pub verdict: LootEvalVerdict,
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

/// Deterministically classify an [`ItemEvalReport`] into `upgrade`, `sidegrade`, `downgrade`, or
/// `warning` (§6.12).
///
/// Any unparsed/partial mod lines, attribute deficits, negative unreserved Spirit, or PoB2 slot
/// quirk warnings immediately yield [`LootEvalVerdict::Warning`].
pub fn classify_item_eval_verdict(report: &ItemEvalReport) -> LootEvalVerdict {
    if report.has_unparsed_lines
        || !report.unparsed_lines.is_empty()
        || !report.partial_lines.is_empty()
        || !report.warnings.is_empty()
    {
        return LootEvalVerdict::Warning;
    }

    for ws in &report.weapon_sets {
        if attribute_warning_triggered(&ws.attributes)
            || spirit_warning_triggered(&ws.spirit)
            || !ws.warnings.is_empty()
        {
            return LootEvalVerdict::Warning;
        }
    }

    if report.weapon_sets.is_empty() {
        return LootEvalVerdict::Sidegrade;
    }

    const THRESHOLD_PCT: f64 = 0.5;
    let mut any_up = false;
    let mut any_down = false;

    for ws in &report.weapon_sets {
        let dps_pct = effective_ws_dps_pct(ws);
        let phys_pct = metric_pct_value(&ws.max_hits.physical);
        let ehp_pct = metric_pct_value(&ws.max_hits.total_ehp);

        if dps_pct >= THRESHOLD_PCT || phys_pct >= THRESHOLD_PCT || ehp_pct >= THRESHOLD_PCT {
            any_up = true;
        }
        if dps_pct <= -THRESHOLD_PCT || phys_pct <= -THRESHOLD_PCT || ehp_pct <= -THRESHOLD_PCT {
            any_down = true;
        }
    }

    match (any_up, any_down) {
        (true, false) => LootEvalVerdict::Upgrade,
        (false, true) => LootEvalVerdict::Downgrade,
        _ => LootEvalVerdict::Sidegrade,
    }
}

/// Return `<workspace>/builds/<slug>/loot_evals.jsonl` after validating `slug`.
pub fn default_loot_evals_path(paths: &WorkspacePaths, slug: &str) -> Result<PathBuf> {
    let clean = validate_slug(slug)?;
    Ok(character_dir(paths, &clean)?.join("loot_evals.jsonl"))
}

/// Append a [`LootEvalRecord`] to an explicit JSONL path, creating parent directories if needed.
pub fn append_loot_eval_to_path(log_path: &Path, record: &LootEvalRecord) -> Result<()> {
    if let Some(parent) = log_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    let line = serde_json::to_string(record).context("failed to serialize LootEvalRecord")?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .with_context(|| format!("failed to open {} for append", log_path.display()))?;
    writeln!(file, "{line}")
        .with_context(|| format!("failed to write loot eval to {}", log_path.display()))?;
    Ok(())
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
    if !log_path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(log_path)
        .with_context(|| format!("failed to read {}", log_path.display()))?;
    let mut records = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let rec: LootEvalRecord = serde_json::from_str(trimmed).with_context(|| {
            format!(
                "failed to parse LootEvalRecord on line {} of {}",
                idx + 1,
                log_path.display()
            )
        })?;
        records.push(rec);
    }
    Ok(records)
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
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let timestamp = format_unix_secs_utc(unix_secs);
    let verdict = classify_item_eval_verdict(&report);
    let (dps_delta_pct, phys_max_hit_delta_pct, ehp_delta_pct) = summarize_headline_pcts(&report);

    let mut unparsed_lines = report.unparsed_lines.clone();
    for p in &report.partial_lines {
        unparsed_lines.push(format!("{} [partial extra: {}]", p.line, p.extra));
    }

    let base_type = extract_base_type(&raw_text).unwrap_or_else(|| report.item_name.clone());

    LootEvalRecord {
        id,
        timestamp,
        item_name: report.item_name.clone(),
        base_type,
        slot: report.resolved_slot.clone(),
        verdict,
        dps_delta_pct,
        phys_max_hit_delta_pct,
        ehp_delta_pct,
        unparsed_lines,
        raw_text,
        report,
    }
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
    let target = resolve_spec_target(paths, None, opts.char_slug.as_deref())?;
    let slug = target
        .slug
        .clone()
        .ok_or_else(|| anyhow::anyhow!("watch requires a character workspace"))?;
    let log_path = match &opts.log_file {
        Some(p) => p.clone(),
        None => default_loot_evals_path(paths, &slug)?,
    };

    let (raw_text, item_source) = match raw_override {
        Some(txt) => (txt.to_string(), ItemInputSource::Inline),
        None => (read_windows_clipboard_raw()?, ItemInputSource::Clipboard),
    };

    if !is_poe2_item_clipboard(&raw_text) {
        return Ok(None);
    }

    let normalized = normalize_raw_item_text(&raw_text)?;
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
    let target = resolve_spec_target(paths, None, opts.char_slug.as_deref())?;
    let slug = target
        .slug
        .clone()
        .ok_or_else(|| anyhow::anyhow!("watch requires a character workspace"))?;
    let log_path = match &opts.log_file {
        Some(p) => p.clone(),
        None => default_loot_evals_path(paths, &slug)?,
    };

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
        if !is_poe2_item_clipboard(&raw) {
            skipped_non_items += 1;
            continue;
        }
        let normalized = match normalize_raw_item_text(&raw) {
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
    let target = resolve_spec_target(paths, None, opts.char_slug.as_deref())?;
    let slug = target
        .slug
        .clone()
        .ok_or_else(|| anyhow::anyhow!("watch requires a character workspace"))?;
    let log_path = match &opts.log_file {
        Some(p) => p.clone(),
        None => default_loot_evals_path(paths, &slug)?,
    };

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
                    ClipboardPayload::Pob2ShareCode { .. } | ClipboardPayload::Ignored => {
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

    let report = evaluate_item_with_session(
        ctx.paths,
        sup,
        session,
        &ctx.target.input,
        normalized_raw_item,
        item_source,
        &eval_opts,
    )?;

    let record_id = format!("loot-{:04}", *eval_count + 1);
    let record = build_loot_eval_record(record_id, normalized_raw_item.to_string(), report);
    append_loot_eval_to_path(ctx.log_path, &record)?;
    *eval_count += 1;
    Ok(record)
}

fn attribute_warning_triggered(attr: &AttributeDeltas) -> bool {
    if attr.requirements_met_after {
        return false;
    }
    if attr.requirements_met_before {
        return true;
    }
    let worsened = |val: &MetricDelta, req: &MetricDelta| -> bool {
        let margin_before = val.base - req.base;
        let margin_after = val.candidate - req.candidate;
        val.candidate + 1e-6 < req.candidate && margin_after + 1e-6 < margin_before
    };
    worsened(&attr.str_val, &attr.req_str)
        || worsened(&attr.dex_val, &attr.req_dex)
        || worsened(&attr.int_val, &attr.req_int)
}

fn spirit_warning_triggered(spirit: &SpiritDeltas) -> bool {
    if !spirit.spirit_deficit_after {
        return false;
    }
    spirit.spirit_unreserved.base >= -1e-6 || spirit.spirit_unreserved.delta < -1e-6
}

fn effective_ws_dps_pct(ws: &WeaponSetItemDelta) -> f64 {
    let metric = if ws.dps.full_dps.base.abs() > 1e-6 || ws.dps.full_dps.candidate.abs() > 1e-6 {
        &ws.dps.full_dps
    } else {
        &ws.dps.combined_dps
    };
    metric_pct_value(metric)
}

fn metric_pct_value(m: &MetricDelta) -> f64 {
    if let Some(p) = m.pct
        && p.is_finite()
    {
        return p;
    }
    if m.delta.is_infinite() {
        return if m.delta.is_sign_positive() {
            100.0
        } else {
            -100.0
        };
    }
    if m.delta > 1e-6 {
        100.0
    } else if m.delta < -1e-6 {
        -100.0
    } else {
        0.0
    }
}

fn summarize_headline_pcts(report: &ItemEvalReport) -> (f64, f64, f64) {
    let Some(ws) = report.weapon_sets.first() else {
        return (0.0, 0.0, 0.0);
    };
    (
        effective_ws_dps_pct(ws),
        metric_pct_value(&ws.max_hits.physical),
        metric_pct_value(&ws.max_hits.total_ehp),
    )
}

fn extract_base_type(raw_text: &str) -> Option<String> {
    let mut header_lines = Vec::new();
    for line in raw_text.split(['\n', '\r']) {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if starts_with_ascii_ci(t, "item class:") || starts_with_ascii_ci(t, "rarity:") {
            continue;
        }
        if t.starts_with("--------")
            || starts_with_ascii_ci(t, "implicits:")
            || starts_with_ascii_ci(t, "quality:")
            || starts_with_ascii_ci(t, "levelreq:")
            || starts_with_ascii_ci(t, "requires:")
            || starts_with_ascii_ci(t, "item level:")
            || starts_with_ascii_ci(t, "unique id:")
            || starts_with_ascii_ci(t, "variant:")
            || starts_with_ascii_ci(t, "selected variant:")
            || starts_with_ascii_ci(t, "sockets:")
            || starts_with_ascii_ci(t, "radius:")
            || starts_with_ascii_ci(t, "limited to:")
            || starts_with_ascii_ci(t, "crafted:")
        {
            break;
        }
        header_lines.push(t.to_string());
        if header_lines.len() >= 2 {
            break;
        }
    }
    if header_lines.len() >= 2 {
        Some(header_lines[1].clone())
    } else {
        header_lines.into_iter().next()
    }
}
