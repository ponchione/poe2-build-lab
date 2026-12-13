use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{
    BuildSpec, InputFormat, SkillGroup, buildspec_to_xml, load_buildspec_input, lookup_ascendancy,
    lookup_class,
};
use crate::config::WorkspacePaths;
use crate::copilot::{
    DpsDeltas, MaxHitDeltas, MetricDelta, ResistDeltas, SpiritDeltas, read_windows_clipboard_raw,
};
use crate::eval::{EvalOptions, UpstreamPins, evaluate_loaded_with_supervisor};
use crate::pob::{EvalRequestOptions, PobSupervisor};
use crate::tree::PassiveGraph;

use super::store::{
    character_dir, count_jsonl_records, current_utc_iso8601, load_character,
    resolve_ascendancy_for_class, resolve_character_slug, save_character, validate_slug,
};

const SNAPSHOT_VALIDATE_EVAL_OPTS: EvalRequestOptions<'static> = EvalRequestOptions {
    include_coverage: Some(false),
    include_warnings: Some(false),
    output_keys: Some(&["Life"]),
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
    let loaded = load_snapshot_buildspec(&raw_input, paths)?;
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
        spec.meta.milestone = loaded.milestone.clone();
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

    let line = serde_json::to_string(&entry).context("failed to serialize SnapshotEntry")?;
    let mut index_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&index_path)
        .with_context(|| format!("failed to open {} for append", index_path.display()))?;
    writeln!(index_file, "{line}")
        .with_context(|| format!("failed to append snapshot index {}", index_path.display()))?;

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
        PassiveGraph::load_from_workspace(paths)
    })?;
    let res = diff_snapshots_with_supervisor(paths, &mut sup, &graph, opts);
    let _ = sup.shutdown();
    res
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

    let eval_opts = EvalOptions {
        milestone: opts.milestone.clone(),
        weapon_set: None,
        main_socket_group: None,
    };

    let from_eval = evaluate_loaded_with_supervisor(sup, &from_loaded, &upstream, &eval_opts)
        .with_context(|| format!("failed to evaluate diff source '{from_label}'"))?;
    let to_eval = evaluate_loaded_with_supervisor(sup, &to_loaded, &upstream, &eval_opts)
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
    Ok(SnapshotDiffReport {
        slug: char_slug,
        from_label,
        to_label,
        from_input: from_eval.input,
        to_input: to_eval.input,
        from_milestone: from_eval.milestone.or(Some(from_loaded.milestone)),
        to_milestone: to_eval.milestone.or(Some(to_loaded.milestone)),
        from_level: from_eval.character.level,
        to_level: to_eval.character.level,
        from_class: from_eval.character.class_name,
        to_class: to_eval.character.class_name,
        from_ascendancy: from_eval.character.ascend_name,
        to_ascendancy: to_eval.character.ascend_name,
        upstream: to_eval.upstream,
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

/// Diff passive tree allocations between two [`BuildSpec`]s, resolving node names via
/// [`PassiveGraph`] (honoring class/ascendancy `overridePairs`) and stripping implied start nodes.
pub fn diff_passive_trees(
    graph: &PassiveGraph,
    from: &BuildSpec,
    to: &BuildSpec,
) -> PassiveTreeDiff {
    let from_map = collect_non_start_allocations(graph, from);
    let to_map = collect_non_start_allocations(graph, to);

    let from_attr = build_attr_choice_map(from);
    let to_attr = build_attr_choice_map(to);

    let to_class = to.character.class.as_str();
    let to_asc =
        (!to.character.ascendancy.trim().is_empty()).then_some(to.character.ascendancy.as_str());
    let from_class = from.character.class.as_str();
    let from_asc = (!from.character.ascendancy.trim().is_empty())
        .then_some(from.character.ascendancy.as_str());

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut moved = Vec::new();

    for (&nid, &to_mode) in &to_map {
        let to_choice = to_attr.get(&nid).cloned();
        if let Some(&from_mode) = from_map.get(&nid) {
            let from_choice = from_attr.get(&nid).cloned();
            if from_mode != to_mode || from_choice != to_choice {
                let name = graph
                    .resolve_node(nid, Some(to_class), to_asc)
                    .map(|n| n.name.clone())
                    .unwrap_or_else(|| format!("Node {nid}"));
                moved.push(DiffMovedPassiveNode {
                    id: nid,
                    name,
                    from_alloc_mode: from_mode,
                    to_alloc_mode: to_mode,
                    from_attribute_choice: from_choice,
                    to_attribute_choice: to_choice,
                });
            }
        } else {
            added.push(build_diff_passive_node(
                graph, nid, to_mode, to_class, to_asc, to_choice,
            ));
        }
    }

    for (&nid, &from_mode) in &from_map {
        if !to_map.contains_key(&nid) {
            removed.push(build_diff_passive_node(
                graph,
                nid,
                from_mode,
                from_class,
                from_asc,
                from_attr.get(&nid).cloned(),
            ));
        }
    }

    PassiveTreeDiff {
        from_count: from_map.len(),
        to_count: to_map.len(),
        added,
        removed,
        moved,
    }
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
    paths: &WorkspacePaths,
) -> Result<crate::buildspec::LoadedBuildSpec> {
    if let Ok(loaded) = load_buildspec_input(input, None, Some(paths)) {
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
            None,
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
    if !index_path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(index_path)
        .with_context(|| format!("failed to read {}", index_path.display()))?;
    raw.lines()
        .enumerate()
        .filter_map(|(idx, line)| {
            let trimmed = line.trim();
            (!trimmed.is_empty()).then(|| {
                serde_json::from_str(trimmed).with_context(|| {
                    format!(
                        "failed to parse snapshot index line {} in {}",
                        idx + 1,
                        index_path.display()
                    )
                })
            })
        })
        .collect()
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

fn collect_non_start_allocations(graph: &PassiveGraph, spec: &BuildSpec) -> BTreeMap<u32, u8> {
    let cls = &spec.character.class;
    let class_start = graph
        .class(cls)
        .map(|c| c.start_node_id)
        .or_else(|| lookup_class(cls).map(|c| c.start_node_id));
    let asc = spec.character.ascendancy.trim();
    let asc_start = (!asc.is_empty())
        .then(|| {
            graph
                .ascendancy(asc)
                .map(|a| a.start_node_id)
                .or_else(|| lookup_ascendancy(asc).map(|a| a.start_node_id))
        })
        .flatten();
    let mut out = BTreeMap::new();
    for (mode, list) in [
        (0u8, &spec.tree.nodes),
        (1u8, &spec.tree.weapon_set_1),
        (2u8, &spec.tree.weapon_set_2),
        (3u8, &spec.tree.weapon_set_3),
    ] {
        for &nid in list {
            if Some(nid) != class_start
                && Some(nid) != asc_start
                && !graph.node(nid).is_some_and(|n| n.is_start_node())
            {
                out.insert(nid, mode);
            }
        }
    }
    out
}

fn build_attr_choice_map(spec: &BuildSpec) -> BTreeMap<u32, String> {
    let mut map = BTreeMap::new();
    for (label, list) in [
        ("Str", &spec.tree.attributes.str),
        ("Dex", &spec.tree.attributes.dex),
        ("Int", &spec.tree.attributes.int),
    ] {
        for &nid in list {
            map.insert(nid, label.to_string());
        }
    }
    map
}

fn build_diff_passive_node(
    graph: &PassiveGraph,
    node_id: u32,
    alloc_mode: u8,
    class_name: &str,
    asc_id: Option<&str>,
    attribute_choice: Option<String>,
) -> DiffPassiveNode {
    let resolved = graph.resolve_node(node_id, Some(class_name), asc_id);
    let name = resolved
        .as_ref()
        .map(|n| n.name.clone())
        .unwrap_or_else(|| format!("Node {node_id}"));
    DiffPassiveNode {
        id: node_id,
        name,
        alloc_mode,
        ascendancy_id: resolved.and_then(|n| n.ascendancy_id.clone()),
        attribute_choice,
    }
}

fn diff_skill_groups(from_groups: &[SkillGroup], to_groups: &[SkillGroup]) -> GemDiffSummary {
    let from_entries = flatten_gems(from_groups);
    let to_entries = flatten_gems(to_groups);
    let mut matched_from = vec![false; from_entries.len()];
    let mut matched_to = vec![false; to_entries.len()];
    let mut changed = Vec::new();

    for require_label in [true, false] {
        for (ti, to_gem) in to_entries.iter().enumerate() {
            if matched_to[ti] {
                continue;
            }
            if let Some((fi, from_gem)) = from_entries.iter().enumerate().find(|(fi, fg)| {
                !matched_from[*fi]
                    && fg.gem_id == to_gem.gem_id
                    && (!require_label || fg.group_label == to_gem.group_label)
            }) {
                matched_from[fi] = true;
                matched_to[ti] = true;
                record_gem_change(from_gem, to_gem, &mut changed);
            }
        }
    }

    let added = to_entries
        .into_iter()
        .enumerate()
        .filter_map(|(ti, g)| (!matched_to[ti]).then_some(g))
        .collect();
    let removed = from_entries
        .into_iter()
        .enumerate()
        .filter_map(|(fi, g)| (!matched_from[fi]).then_some(g))
        .collect();

    GemDiffSummary {
        added,
        removed,
        changed,
    }
}

fn flatten_gems(groups: &[SkillGroup]) -> Vec<DiffGemEntry> {
    let mut out = Vec::new();
    for (g_idx, grp) in groups.iter().enumerate() {
        let group_label = grp
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        for gem in &grp.gems {
            let gem_id = if !gem.id.trim().is_empty() {
                gem.id.trim().to_string()
            } else if let Some(sid) = gem
                .skill_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                sid.to_string()
            } else {
                gem.name_spec.clone().unwrap_or_default()
            };
            out.push(DiffGemEntry {
                group_index: g_idx + 1,
                group_label: group_label.clone(),
                gem_id,
                skill_id: gem.skill_id.clone(),
                level: gem.level,
                quality: gem.quality,
                enabled: gem.enabled && grp.enabled,
            });
        }
    }
    out
}

fn record_gem_change(from: &DiffGemEntry, to: &DiffGemEntry, out: &mut Vec<DiffGemChange>) {
    if from.level != to.level || from.quality != to.quality || from.enabled != to.enabled {
        out.push(DiffGemChange {
            group_label: to.group_label.clone().or_else(|| from.group_label.clone()),
            gem_id: to.gem_id.clone(),
            from_level: from.level,
            to_level: to.level,
            from_quality: from.quality,
            to_quality: to.quality,
            from_enabled: from.enabled,
            to_enabled: to.enabled,
        });
    }
}

fn diff_item_slots(from: &BuildSpec, to: &BuildSpec) -> Vec<ItemSlotDiff> {
    let from_slots = collect_slot_items(from);
    let to_slots = collect_slot_items(to);
    let all_slots: BTreeSet<&str> = from_slots
        .keys()
        .chain(to_slots.keys())
        .map(String::as_str)
        .collect();
    let mut diffs = Vec::new();
    for slot in all_slots {
        let entry = match (from_slots.get(slot), to_slots.get(slot)) {
            (None, Some((to_l, _))) => Some((SlotDiffKind::Added, None, Some(to_l.clone()))),
            (Some((from_l, _)), None) => Some((SlotDiffKind::Removed, Some(from_l.clone()), None)),
            (Some((from_l, fn_)), Some((to_l, tn))) if fn_ != tn => Some((
                SlotDiffKind::Changed,
                Some(from_l.clone()),
                Some(to_l.clone()),
            )),
            _ => None,
        };
        if let Some((kind, from_item, to_item)) = entry {
            diffs.push(ItemSlotDiff {
                slot: slot.to_string(),
                kind,
                from_item,
                to_item,
            });
        }
    }
    diffs
}

fn collect_slot_items(spec: &BuildSpec) -> BTreeMap<String, (String, String)> {
    let mut slots = BTreeMap::new();
    let mut by_key = BTreeMap::new();
    let mut record = |slot: String, raw: &str, key: &str| {
        slots.insert(
            slot,
            (
                item_display_label(raw, key),
                normalize_item_raw_for_diff(raw),
            ),
        );
    };
    for item in &spec.items {
        by_key.insert(item.key.as_str(), item);
        if let Some(slot) = item
            .slot
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            record(slot.to_string(), &item.raw, &item.key);
        }
    }
    for (&node_id, item_key) in &spec.tree.jewels {
        if let Some(item) = by_key.get(item_key.as_str()) {
            record(format!("Jewel {node_id}"), &item.raw, &item.key);
        }
    }
    slots
}

fn item_display_label(raw: &str, fallback_key: &str) -> String {
    let lines: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|t| {
            !t.is_empty()
                && !t.starts_with("Rarity:")
                && !t.starts_with("Item Class:")
                && !t.starts_with("--------")
        })
        .take(2)
        .collect();
    if lines.is_empty() {
        fallback_key.to_string()
    } else {
        lines.join(" — ")
    }
}

fn normalize_item_raw_for_diff(raw: &str) -> String {
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}
