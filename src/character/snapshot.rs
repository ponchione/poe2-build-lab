use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{
    BuildSpec, InputFormat, buildspec_to_xml, load_buildspec_input, lookup_ascendancy, lookup_class,
};
use crate::config::WorkspacePaths;
use crate::copilot::{
    DpsDeltas, MaxHitDeltas, MetricDelta, ResistDeltas, SpiritDeltas, read_windows_clipboard_raw,
};
use crate::eval::UpstreamPins;
use crate::pob::{EvalOutput, EvalRequestOptions, PobSupervisor};
use crate::tree::PassiveGraph;

use super::jsonl::{append_jsonl_record, count_jsonl_records, read_jsonl_records};
pub use super::snapshot_diff::diff_passive_trees;
use super::snapshot_diff::{diff_item_slots, diff_skill_groups};
use super::store::{
    character_dir, current_utc_iso8601, load_character, resolve_ascendancy_for_class,
    resolve_character_slug, save_character, validate_slug,
};

const SNAPSHOT_VALIDATE_EVAL_OPTS: EvalRequestOptions<'static> = EvalRequestOptions {
    include_coverage: Some(false),
    include_warnings: Some(false),
    output_keys: Some(&["Life"]),
    include_skill_dps: Some(false),
    include_minion_outputs: Some(false),
};

const SNAPSHOT_DIFF_OUTPUT_KEYS: &[&str] = &[
    "FullDPS",
    "CombinedDPS",
    "TotalDPS",
    "TotalDotDPS",
    "TotalEHP",
    "Life",
    "EnergyShield",
    "Armour",
    "Evasion",
    "PhysicalMaximumHitTaken",
    "FireMaximumHitTaken",
    "ColdMaximumHitTaken",
    "LightningMaximumHitTaken",
    "ChaosMaximumHitTaken",
    "FireResist",
    "ColdResist",
    "LightningResist",
    "ChaosResist",
    "FireResistOverCap",
    "ColdResistOverCap",
    "LightningResistOverCap",
    "ChaosResistOverCap",
    "Spirit",
    "SpiritUnreserved",
    "Mana",
    "ManaUnreserved",
];

const SNAPSHOT_DIFF_EVAL_OPTS: EvalRequestOptions<'static> = EvalRequestOptions {
    include_coverage: Some(false),
    include_warnings: Some(true),
    output_keys: Some(SNAPSHOT_DIFF_OUTPUT_KEYS),
    include_skill_dps: Some(false),
    include_minion_outputs: Some(false),
};

pub const SNAPSHOT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotEntry {
    pub schema_version: u32,
    pub id: String,
    pub timestamp_utc: String,
    pub slug: String,
    pub source: String,
    pub source_format: InputFormat,
    pub filename: String,
    pub path: String,
    pub class: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy: Option<String>,
    pub level: u8,
    pub milestone: String,
    pub passive_count: usize,
    pub skill_group_count: usize,
    pub item_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SaveSnapshotOptions {
    pub char_slug: Option<String>,
    pub from: Option<String>,
    pub raw_text: Option<String>,
    pub clipboard: bool,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveSnapshotReport {
    pub slug: String,
    pub entry: SnapshotEntry,
    pub live_spec_path: String,
    pub index_path: String,
    pub character_level_updated: bool,
    pub character: super::store::CharacterProfile,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotListReport {
    pub slug: String,
    pub index_path: String,
    pub live_exists: bool,
    pub snapshots: Vec<SnapshotEntry>,
}

#[derive(Debug, Clone, Default)]
pub struct SnapshotDiffOptions {
    pub char_slug: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub milestone: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffPassiveNode {
    pub id: u32,
    pub name: String,
    pub alloc_mode: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribute_choice: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffMovedPassiveNode {
    pub id: u32,
    pub name: String,
    pub from_alloc_mode: u8,
    pub to_alloc_mode: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_attribute_choice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_attribute_choice: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassiveTreeDiff {
    pub from_count: usize,
    pub to_count: usize,
    pub added: Vec<DiffPassiveNode>,
    pub removed: Vec<DiffPassiveNode>,
    pub moved: Vec<DiffMovedPassiveNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffGemEntry {
    pub group_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_label: Option<String>,
    pub gem_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_id: Option<String>,
    pub level: u32,
    pub quality: u32,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffGemChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_label: Option<String>,
    pub gem_id: String,
    pub from_level: u32,
    pub to_level: u32,
    pub from_quality: u32,
    pub to_quality: u32,
    pub from_enabled: bool,
    pub to_enabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GemDiffSummary {
    pub added: Vec<DiffGemEntry>,
    pub removed: Vec<DiffGemEntry>,
    pub changed: Vec<DiffGemChange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotDiffKind {
    Added,
    Removed,
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemSlotDiff {
    pub slot: String,
    pub kind: SlotDiffKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_item: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_item: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotDiffReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    pub from_label: String,
    pub to_label: String,
    pub from_input: String,
    pub to_input: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_milestone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_milestone: Option<String>,
    pub from_level: u32,
    pub to_level: u32,
    pub from_class: String,
    pub to_class: String,
    pub from_ascendancy: String,
    pub to_ascendancy: String,
    pub upstream: UpstreamPins,
    pub dps: DpsDeltas,
    pub max_hits: MaxHitDeltas,
    pub resists: ResistDeltas,
    pub spirit: SpiritDeltas,
    pub passives: PassiveTreeDiff,
    pub gems: GemDiffSummary,
    pub item_slots: Vec<ItemSlotDiff>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub from_warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub to_warnings: Vec<String>,
}

fn boot_supervisor_with<T, F>(
    paths: &WorkspacePaths,
    boot_timeout: Duration,
    request_timeout: Duration,
    work: F,
) -> Result<(PobSupervisor, T)>
where
    F: FnOnce() -> Result<T>,
{
    let (sup_res, work_res) = std::thread::scope(|s| {
        let sup_handle =
            s.spawn(|| PobSupervisor::new(paths.clone(), boot_timeout, request_timeout));
        let work_res = work();
        let sup_res = sup_handle
            .join()
            .map_err(|_| anyhow::anyhow!("PoB2 supervisor boot thread panicked"))
            .and_then(|r| r.map_err(anyhow::Error::from));
        (sup_res, work_res)
    });
    match (sup_res, work_res) {
        (Ok(sup), Ok(val)) => Ok((sup, val)),
        (Ok(sup), Err(err)) => {
            let _ = sup.shutdown();
            Err(err)
        }
        (Err(err), _) => Err(err),
    }
}

/// Save an immutable character snapshot under `builds/<slug>/snapshots/<ts>_<id>.toml`, append to
/// `snapshots/index.jsonl`, refresh `builds/<slug>/live.toml`, and update `current_level` if higher.
pub fn save_snapshot(
    paths: &WorkspacePaths,
    opts: &SaveSnapshotOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<SaveSnapshotReport> {
    let (mut sup, owned_opts) = if opts.clipboard && opts.raw_text.is_none() {
        let (sup, clip) = boot_supervisor_with(
            paths,
            boot_timeout,
            request_timeout,
            read_windows_clipboard_raw,
        )?;
        let trimmed = clip.trim();
        if trimmed.is_empty() {
            let _ = sup.shutdown();
            bail!("Windows clipboard was empty");
        }
        let mut resolved = opts.clone();
        resolved.raw_text = Some(trimmed.to_string());
        resolved.clipboard = false;
        (sup, Some(resolved))
    } else {
        (
            PobSupervisor::new(paths.clone(), boot_timeout, request_timeout)?,
            None,
        )
    };
    let effective_opts = owned_opts.as_ref().unwrap_or(opts);
    let res = save_snapshot_with_supervisor(paths, &mut sup, effective_opts);
    let _ = sup.shutdown();
    res
}

/// Variant of [`save_snapshot`] reusing an already-booted [`PobSupervisor`].
pub fn save_snapshot_with_supervisor(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    opts: &SaveSnapshotOptions,
) -> Result<SaveSnapshotReport> {
    let (slug, _, mut profile) = resolve_character_slug(paths, opts.char_slug.as_deref())?;
    let raw_input = resolve_snapshot_input_text(opts)?;
    let default_ms = (!profile.current_milestone.trim().is_empty())
        .then_some(profile.current_milestone.as_str());
    let loaded = load_snapshot_buildspec(&raw_input, default_ms, paths)?;
    let loaded_cls = lookup_class(loaded.spec.character.class.trim()).with_context(|| {
        format!(
            "snapshot has unknown PoE 2 v1.0 class '{}'",
            loaded.spec.character.class
        )
    })?;
    if loaded_cls.name != profile.class {
        bail!(
            "snapshot class '{}' does not match character '{slug}' class '{}'",
            loaded_cls.name,
            profile.class
        );
    }
    let mut spec = loaded.spec.clone();
    spec.meta.slug = slug.clone();
    if spec.meta.milestone.trim().is_empty() {
        spec.meta.milestone = default_ms
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| loaded.milestone.clone());
    }
    if spec.meta.profile.trim().is_empty() {
        spec.meta.profile = profile.guardrail_profile.clone();
    }
    let xml = buildspec_to_xml(&spec, &loaded.milestone_context).with_context(|| {
        format!(
            "failed to render PoB2 XML for snapshot of character '{slug}' (milestone '{}')",
            loaded.milestone
        )
    })?;
    sup.ensure_loaded_xml(&xml)
        .context("PoB2 worker rejected snapshot build during load")?;
    sup.eval_with_options(None, None, &SNAPSHOT_VALIDATE_EVAL_OPTS)
        .context("PoB2 worker failed to evaluate snapshot build")?;
    let char_dir = character_dir(paths, &slug)?;
    let snapshots_dir = char_dir.join("snapshots");
    fs::create_dir_all(&snapshots_dir)
        .with_context(|| format!("failed to create {}", snapshots_dir.display()))?;
    let timestamp_utc = current_utc_iso8601();
    let ts_compact = timestamp_utc.replace(['-', ':'], "");
    let index_path = snapshots_dir.join("index.jsonl");
    let mut seq = count_jsonl_records(&index_path) + 1;
    let (snap_id, filename, snap_path) = loop {
        let id = format!("snap-{seq:04}");
        let fname = format!("{ts_compact}_{id}.toml");
        let path = snapshots_dir.join(&fname);
        if !path.exists() {
            break (id, fname, path);
        }
        seq += 1;
    };
    let spec_toml = spec
        .to_toml_string()
        .context("failed to serialize snapshot BuildSpec to TOML")?;

    let mut snap_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&snap_path)
        .with_context(|| {
            format!(
                "failed to create immutable snapshot {}",
                snap_path.display()
            )
        })?;
    snap_file
        .write_all(spec_toml.as_bytes())
        .with_context(|| format!("failed to write snapshot {}", snap_path.display()))?;
    let live_path = char_dir.join("live.toml");
    fs::write(&live_path, &spec_toml)
        .with_context(|| format!("failed to write {}", live_path.display()))?;

    let passive_count = count_allocated_non_start_passives(&spec, loaded_cls.start_node_id);
    let note = opts
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let asc = (!spec.character.ascendancy.trim().is_empty()).then(|| {
        resolve_ascendancy_for_class(loaded_cls, Some(&spec.character.ascendancy))
            .ok()
            .flatten()
            .map(|a| a.internal_id.to_string())
            .unwrap_or_else(|| spec.character.ascendancy.clone())
    });

    let entry = SnapshotEntry {
        schema_version: SNAPSHOT_SCHEMA_VERSION,
        id: snap_id,
        timestamp_utc: timestamp_utc.clone(),
        slug: slug.clone(),
        source: loaded.source,
        source_format: loaded.format,
        filename,
        path: snap_path.display().to_string(),
        class: spec.character.class.clone(),
        ascendancy: asc.clone(),
        level: spec.character.level,
        milestone: loaded.milestone,
        passive_count,
        skill_group_count: spec.skills.len(),
        item_count: spec.items.len(),
        note,
    };

    append_jsonl_record(&index_path, &entry, "SnapshotEntry")?;

    let mut level_updated = false;
    if spec.character.level > profile.current_level {
        profile.current_level = spec.character.level;
        level_updated = true;
    }
    if profile.ascendancy.is_none() && asc.is_some() {
        profile.ascendancy = asc;
    }
    profile.updated_at = current_utc_iso8601();
    save_character(paths, &profile)?;

    Ok(SaveSnapshotReport {
        slug,
        entry,
        live_spec_path: live_path.display().to_string(),
        index_path: index_path.display().to_string(),
        character_level_updated: level_updated,
        character: profile,
    })
}

/// List saved snapshots for `char_override` (or active character if `None`).
pub fn list_snapshots(
    paths: &WorkspacePaths,
    char_override: Option<&str>,
) -> Result<SnapshotListReport> {
    let slug = match char_override {
        Some(s) => {
            let clean = validate_slug(s.trim())?;
            let _ = load_character(paths, &clean)?;
            clean
        }
        None => resolve_character_slug(paths, None)?.0,
    };

    let dir = character_dir(paths, &slug)?;
    let index_path = dir.join("snapshots").join("index.jsonl");
    let snapshots = read_snapshot_entries(&index_path)?;
    Ok(SnapshotListReport {
        slug,
        index_path: index_path.display().to_string(),
        live_exists: dir.join("live.toml").is_file(),
        snapshots,
    })
}

/// Evaluate two snapshots / specs (`--from` and `--to`, defaulting to `live` vs `planned`) against
/// a newly spawned [`PobSupervisor`] and diff metrics, passives, gems, and item slots.
pub fn diff_snapshots(
    paths: &WorkspacePaths,
    opts: &SnapshotDiffOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<SnapshotDiffReport> {
    let (mut sup, graph) = boot_supervisor_with(paths, boot_timeout, request_timeout, || {
        PassiveGraph::load_cached_from_workspace(paths)
    })?;
    let res = diff_snapshots_with_supervisor(paths, &mut sup, &graph, opts);
    let _ = sup.shutdown();
    res
}

fn eval_loaded_for_diff(
    sup: &mut PobSupervisor,
    loaded: &crate::buildspec::LoadedBuildSpec,
    milestone_override: Option<&str>,
) -> Result<(EvalOutput, Option<String>)> {
    let is_xml = matches!(loaded.format, InputFormat::Pob2Xml | InputFormat::ShareCode);
    let (milestone, xml) = if is_xml && milestone_override.is_none() {
        (
            None,
            loaded
                .raw_xml
                .clone()
                .expect("XML/share-code load always populates raw_xml"),
        )
    } else {
        (
            Some(loaded.milestone.clone()),
            buildspec_to_xml(&loaded.spec, &loaded.milestone_context)?,
        )
    };
    let load_ack = sup.ensure_loaded_xml(&xml)?;
    let mut out = sup.eval_with_options(None, None, &SNAPSHOT_DIFF_EVAL_OPTS)?;
    for w in load_ack.applied_state.warnings {
        if !out.warnings.contains(&w) {
            out.warnings.push(w);
        }
    }
    Ok((out, milestone))
}

/// Variant of [`diff_snapshots`] reusing an existing [`PobSupervisor`] and [`PassiveGraph`].
pub fn diff_snapshots_with_supervisor(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    graph: &PassiveGraph,
    opts: &SnapshotDiffOptions,
) -> Result<SnapshotDiffReport> {
    let from_ref = opts.from.as_deref().unwrap_or("live").trim();
    let to_ref = opts.to.as_deref().unwrap_or("planned").trim();

    let needs_character = opts.char_slug.is_some()
        || from_ref.eq_ignore_ascii_case("live")
        || from_ref.eq_ignore_ascii_case("planned")
        || to_ref.eq_ignore_ascii_case("live")
        || to_ref.eq_ignore_ascii_case("planned")
        || !(Path::new(from_ref).is_file() || from_ref.starts_with('<') || from_ref.len() > 48)
        || !(Path::new(to_ref).is_file() || to_ref.starts_with('<') || to_ref.len() > 48);

    let char_slug = if needs_character {
        Some(resolve_character_slug(paths, opts.char_slug.as_deref())?.0)
    } else {
        None
    };

    let mut cached_entries: Option<Vec<SnapshotEntry>> = None;
    let (from_label, from_input) = resolve_diff_endpoint(
        paths,
        char_slug.as_deref(),
        from_ref,
        "from",
        &mut cached_entries,
    )?;
    let (to_label, to_input) = resolve_diff_endpoint(
        paths,
        char_slug.as_deref(),
        to_ref,
        "to",
        &mut cached_entries,
    )?;

    let upstream = UpstreamPins::from_lock(&paths.load_vendor_lock()?);
    let from_loaded = load_buildspec_input(&from_input, opts.milestone.as_deref(), Some(paths))
        .with_context(|| format!("failed to load diff source '{from_label}' ({from_input})"))?;
    let to_loaded = load_buildspec_input(&to_input, opts.milestone.as_deref(), Some(paths))
        .with_context(|| format!("failed to load diff target '{to_label}' ({to_input})"))?;

    let (from_eval, from_eval_ms) =
        eval_loaded_for_diff(sup, &from_loaded, opts.milestone.as_deref())
            .with_context(|| format!("failed to evaluate diff source '{from_label}'"))?;
    let (to_eval, to_eval_ms) = eval_loaded_for_diff(sup, &to_loaded, opts.milestone.as_deref())
        .with_context(|| format!("failed to evaluate diff target '{to_label}'"))?;

    let (dps, max_hits, resists, spirit) = {
        let d = |k: &str| {
            MetricDelta::compute(
                from_eval.get_f64(k).unwrap_or(0.0),
                to_eval.get_f64(k).unwrap_or(0.0),
            )
        };
        let spirit_unreserved = d("SpiritUnreserved");
        let spirit_deficit_after = spirit_unreserved.candidate < -1e-6;
        (
            DpsDeltas {
                full_dps: d("FullDPS"),
                combined_dps: d("CombinedDPS"),
                total_dps: d("TotalDPS"),
                total_dot_dps: d("TotalDotDPS"),
            },
            MaxHitDeltas {
                total_ehp: d("TotalEHP"),
                life: d("Life"),
                energy_shield: d("EnergyShield"),
                armour: d("Armour"),
                evasion: d("Evasion"),
                physical: d("PhysicalMaximumHitTaken"),
                fire: d("FireMaximumHitTaken"),
                cold: d("ColdMaximumHitTaken"),
                lightning: d("LightningMaximumHitTaken"),
                chaos: d("ChaosMaximumHitTaken"),
            },
            ResistDeltas {
                fire: d("FireResist"),
                cold: d("ColdResist"),
                lightning: d("LightningResist"),
                chaos: d("ChaosResist"),
                fire_overcap: d("FireResistOverCap"),
                cold_overcap: d("ColdResistOverCap"),
                lightning_overcap: d("LightningResistOverCap"),
                chaos_overcap: d("ChaosResistOverCap"),
            },
            SpiritDeltas {
                spirit: d("Spirit"),
                spirit_unreserved,
                mana: d("Mana"),
                mana_unreserved: d("ManaUnreserved"),
                spirit_deficit_after,
            },
        )
    };
    let resolve_asc_display = |raw: &str| -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            "None".to_string()
        } else {
            lookup_ascendancy(trimmed)
                .map(|a| a.display_name.to_string())
                .unwrap_or_else(|| trimmed.to_string())
        }
    };
    Ok(SnapshotDiffReport {
        slug: char_slug,
        from_label,
        to_label,
        from_input: from_loaded.source,
        to_input: to_loaded.source,
        from_milestone: from_eval_ms.or(Some(from_loaded.milestone)),
        to_milestone: to_eval_ms.or(Some(to_loaded.milestone)),
        from_level: u32::from(from_loaded.spec.character.level),
        to_level: u32::from(to_loaded.spec.character.level),
        from_class: from_loaded.spec.character.class.clone(),
        to_class: to_loaded.spec.character.class.clone(),
        from_ascendancy: resolve_asc_display(&from_loaded.spec.character.ascendancy),
        to_ascendancy: resolve_asc_display(&to_loaded.spec.character.ascendancy),
        upstream,
        dps,
        max_hits,
        resists,
        spirit,
        passives: diff_passive_trees(graph, &from_loaded.spec, &to_loaded.spec),
        gems: diff_skill_groups(&from_loaded.spec.skills, &to_loaded.spec.skills),
        item_slots: diff_item_slots(&from_loaded.spec, &to_loaded.spec),
        from_warnings: from_eval.warnings,
        to_warnings: to_eval.warnings,
    })
}

fn read_stdin_trimmed(empty_msg: &str) -> Result<String> {
    let mut buf = String::new();
    io::stdin()
        .read_to_string(&mut buf)
        .context("failed to read snapshot input from stdin")?;
    let trimmed = buf.trim();
    if trimmed.is_empty() {
        bail!("{empty_msg}");
    }
    Ok(trimmed.to_string())
}

fn resolve_snapshot_input_text(opts: &SaveSnapshotOptions) -> Result<String> {
    if let Some(raw) = opts.raw_text.as_deref() {
        let t = raw.trim();
        if t.is_empty() {
            bail!("snapshot input is empty");
        }
        return Ok(t.to_string());
    }
    if opts.clipboard {
        let clip = read_windows_clipboard_raw()?;
        let t = clip.trim();
        if t.is_empty() {
            bail!("Windows clipboard was empty");
        }
        return Ok(t.to_string());
    }
    match opts.from.as_deref().map(str::trim) {
        Some("-") => read_stdin_trimmed("snapshot input from stdin was empty"),
        Some(from) => Ok(from.to_string()),
        None => read_stdin_trimmed(
            "provide --from <spec|xml|code>, --clipboard, or pipe build input on stdin",
        ),
    }
}

fn load_snapshot_buildspec(
    input: &str,
    default_milestone: Option<&str>,
    paths: &WorkspacePaths,
) -> Result<crate::buildspec::LoadedBuildSpec> {
    if let Ok(loaded) = load_buildspec_input(input, default_milestone, Some(paths)) {
        return Ok(loaded);
    }

    let trimmed = input.trim();
    let is_json = trimmed.starts_with('{');
    let spec = if is_json {
        BuildSpec::from_json_str(trimmed).context("failed to parse inline JSON BuildSpec")?
    } else {
        BuildSpec::from_toml_str(trimmed).map_err(|_| {
            anyhow::anyhow!(
                "could not parse snapshot input as a file path, PoB2 XML, PoB2 share code, TOML, or JSON BuildSpec"
            )
        })?
    };

    let (milestone, milestone_context) =
        crate::buildspec::MilestoneContext::resolve_effective_for_workspace(
            default_milestone,
            Some(spec.meta.milestone.as_str()),
            false,
            Some(paths),
        )?;
    Ok(crate::buildspec::LoadedBuildSpec {
        source: "<inline_spec>".to_string(),
        format: if is_json {
            InputFormat::BuildSpecJson
        } else {
            InputFormat::BuildSpecToml
        },
        spec,
        milestone,
        milestone_context,
        raw_xml: None,
    })
}

fn read_snapshot_entries(index_path: &Path) -> Result<Vec<SnapshotEntry>> {
    read_jsonl_records(index_path, "snapshot index")
}

fn count_allocated_non_start_passives(spec: &BuildSpec, class_start: u32) -> usize {
    let asc = spec.character.ascendancy.trim();
    let asc_start = (!asc.is_empty())
        .then(|| lookup_ascendancy(asc).map(|a| a.start_node_id))
        .flatten();
    spec.tree
        .nodes
        .iter()
        .chain(&spec.tree.weapon_set_1)
        .chain(&spec.tree.weapon_set_2)
        .chain(&spec.tree.weapon_set_3)
        .copied()
        .filter(|&nid| nid != class_start && Some(nid) != asc_start)
        .collect::<BTreeSet<_>>()
        .len()
}

fn resolve_diff_endpoint(
    paths: &WorkspacePaths,
    char_slug: Option<&str>,
    raw_ref: &str,
    role: &str,
    cached_entries: &mut Option<Vec<SnapshotEntry>>,
) -> Result<(String, String)> {
    if raw_ref.eq_ignore_ascii_case("planned") || raw_ref.eq_ignore_ascii_case("live") {
        let is_planned = raw_ref.eq_ignore_ascii_case("planned");
        let label = if is_planned { "planned" } else { "live" };
        let slug = char_slug.ok_or_else(|| {
            anyhow::anyhow!("'--{role} {label}' requires a character (--char or active character)")
        })?;
        let filename = if is_planned { "spec.toml" } else { "live.toml" };
        let path = character_dir(paths, slug)?.join(filename);
        if !path.is_file() {
            if is_planned {
                bail!(
                    "planned spec not found for character '{slug}' at {}",
                    path.display()
                );
            }
            bail!(
                "live snapshot not found for character '{slug}' at {}; run 'poe2lab snapshot save --char {slug}' first",
                path.display()
            );
        }
        return Ok((label.to_string(), path.display().to_string()));
    }

    if let Some(slug) = char_slug {
        let dir = character_dir(paths, slug)?;
        let snapshots = match cached_entries {
            Some(list) => list.as_slice(),
            None => {
                let index_path = dir.join("snapshots").join("index.jsonl");
                *cached_entries = Some(read_snapshot_entries(&index_path)?);
                cached_entries.as_deref().unwrap_or(&[])
            }
        };
        if let Some(entry) = snapshots.iter().find(|e| {
            e.id == raw_ref
                || e.filename == raw_ref
                || e.filename.strip_suffix(".toml") == Some(raw_ref)
        }) {
            let snap_path = dir.join("snapshots").join(&entry.filename);
            if !snap_path.is_file() {
                bail!(
                    "snapshot '{}' is indexed for '{slug}' but file {} is missing",
                    entry.id,
                    snap_path.display()
                );
            }
            return Ok((entry.id.clone(), snap_path.display().to_string()));
        }
    }

    Ok((raw_ref.to_string(), raw_ref.to_string()))
}
