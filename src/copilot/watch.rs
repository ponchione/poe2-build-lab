use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::character::{
    ResolvedSpecTarget, character_dir, resolve_spec_target, validate_slug,
};
use crate::config::WorkspacePaths;
use crate::pob::PobSupervisor;

use super::{
    AttributeDeltas, ItemEvalOptions, ItemEvalReport, ItemInputSource, MetricDelta, SpiritDeltas,
    WeaponSetItemDelta, evaluate_item_with_supervisor, format_unix_secs_utc,
    normalize_raw_item_text,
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

/// Read raw text from the Windows clipboard via WSL2 `powershell.exe Get-Clipboard -Raw`.
/// Returns an empty string if the clipboard has no text.
pub fn read_windows_clipboard_raw() -> Result<String> {
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; Get-Clipboard -Raw",
        ])
        .output()
        .context(
            "failed to run powershell.exe to read Windows clipboard (use --from-dir <dir> when running offline)",
        )?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!(
            "powershell.exe Get-Clipboard exited with {}: {}",
            output.status,
            if stderr.is_empty() {
                "unknown error"
            } else {
                stderr.as_str()
            }
        );
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Detect whether `text` looks like a PoE 2 in-game Ctrl+C item or a PoB2 item block.
pub fn is_poe2_item_clipboard(text: &str) -> bool {
    let stripped = text.strip_prefix('\u{feff}').unwrap_or(text);
    let normalized = stripped.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() < 2 {
        return false;
    }
    let first = lines[0];
    if first.starts_with('<') || first.starts_with('{') || first.starts_with('[') {
        return false;
    }

    let l0 = first.to_ascii_lowercase();
    let l1 = lines[1].to_ascii_lowercase();
    let has_item_class_then_rarity =
        l0.starts_with("item class:") && lines.iter().take(3).any(|l| l.to_ascii_lowercase().starts_with("rarity:"));
    let starts_with_rarity = l0.starts_with("rarity:") && !l1.starts_with("rarity:");

    has_item_class_then_rarity || starts_with_rarity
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
    let res = evaluate_and_log_item(paths, &mut sup, &target, &log_path, &normalized, item_source, opts);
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
                errors.push(format!("{}: {err}", path.display(),));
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
        match evaluate_and_log_item(paths, active_sup, &target, &log_path, &normalized, source, opts)
        {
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
    let mut last_seen: Option<String> = None;
    let mut records = Vec::new();
    let interval = Duration::from_millis(opts.interval_ms.max(50));
    let mut iteration = 0usize;

    loop {
        if stop_signal.is_some_and(|s| s.load(Ordering::Relaxed)) {
            break;
        }
        if max_iterations.is_some_and(|max| iteration >= max) {
            break;
        }
        iteration += 1;

        match read_windows_clipboard_raw() {
            Ok(raw) if is_poe2_item_clipboard(&raw) => {
                if let Ok(normalized) = normalize_raw_item_text(&raw)
                    && last_seen.as_deref() != Some(normalized.as_str())
                {
                    last_seen = Some(normalized.clone());
                    match evaluate_and_log_item(
                        paths,
                        &mut sup,
                        &target,
                        &log_path,
                        &normalized,
                        ItemInputSource::Clipboard,
                        opts,
                    ) {
                        Ok(rec) => {
                            on_record(&rec);
                            records.push(rec);
                        }
                        Err(err) => {
                            eprintln!("watch item-eval warning: {err:#}");
                        }
                    }
                }
            }
            Ok(raw) => {
                let trimmed = raw.trim().to_string();
                if !trimmed.is_empty() {
                    last_seen = Some(trimmed);
                }
            }
            Err(err) => {
                eprintln!("watch clipboard read warning: {err:#}");
            }
        }

        if max_iterations.is_some_and(|max| iteration >= max) {
            break;
        }
        if stop_signal.is_some_and(|s| s.load(Ordering::Relaxed)) {
            break;
        }
        thread::sleep(interval);
    }

    let _ = sup.shutdown();
    Ok(records)
}

fn evaluate_and_log_item(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    target: &ResolvedSpecTarget,
    log_path: &Path,
    normalized_raw_item: &str,
    item_source: ItemInputSource,
    opts: &WatchOptions,
) -> Result<LootEvalRecord> {
    let eval_opts = ItemEvalOptions {
        slot: opts.slot.clone(),
        milestone: opts.milestone.clone().or_else(|| target.default_milestone.clone()),
    };

    let report = evaluate_item_with_supervisor(
        paths,
        sup,
        &target.input,
        normalized_raw_item,
        item_source,
        &eval_opts,
    )?;

    let existing_count = read_loot_evals_from_path(log_path).map(|v| v.len()).unwrap_or(0);
    let record_id = format!("loot-{:04}", existing_count + 1);
    let record = build_loot_eval_record(record_id, normalized_raw_item.to_string(), report);
    append_loot_eval_to_path(log_path, &record)?;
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
    for line in raw_text.replace("\r\n", "\n").lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let lower = t.to_ascii_lowercase();
        if lower.starts_with("item class:") || lower.starts_with("rarity:") {
            continue;
        }
        if t.starts_with("--------")
            || lower.starts_with("implicits:")
            || lower.starts_with("quality:")
            || lower.starts_with("levelreq:")
            || lower.starts_with("requires:")
            || lower.starts_with("item level:")
            || lower.starts_with("unique id:")
            || lower.starts_with("variant:")
            || lower.starts_with("selected variant:")
            || lower.starts_with("sockets:")
            || lower.starts_with("radius:")
            || lower.starts_with("limited to:")
            || lower.starts_with("crafted:")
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
