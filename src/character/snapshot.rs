use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{
    BuildSpec, InputFormat, SkillGroup, buildspec_to_xml, load_buildspec_input, lookup_ascendancy,
    lookup_class,
};
use crate::config::WorkspacePaths;
use crate::copilot::{
    DpsDeltas, MaxHitDeltas, MetricDelta, ResistDeltas, SpiritDeltas, format_unix_secs_utc,
    read_windows_clipboard_raw,
};
use crate::eval::{EvalOptions, EvalReport, UpstreamPins, evaluate_with_supervisor};
use crate::pob::PobSupervisor;
use crate::tree::PassiveGraph;

use super::store::{
    character_dir, current_utc_iso8601, load_character, resolve_ascendancy_for_class,
    resolve_character_slug, save_character, validate_slug,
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

/// Save an immutable character snapshot under `builds/<slug>/snapshots/<ts>_<id>.toml`, append to
/// `snapshots/index.jsonl`, refresh `builds/<slug>/live.toml`, and update `current_level` if higher.
pub fn save_snapshot(
    paths: &WorkspacePaths,
    opts: &SaveSnapshotOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<SaveSnapshotReport> {
    let mut sup = PobSupervisor::new(paths.clone(), boot_timeout, request_timeout)?;
    let res = save_snapshot_with_supervisor(paths, &mut sup, opts);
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

    let loaded_cls = lookup_class(loaded.spec.character.class.trim()).ok_or_else(|| {
        anyhow::anyhow!(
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

    // Validate the parsed spec against the real PoB2 calculation engine before writing.
    let xml = buildspec_to_xml(&spec, &loaded.milestone_context).with_context(|| {
        format!(
            "failed to render PoB2 XML for snapshot of character '{slug}' (milestone '{}')",
            loaded.milestone
        )
    })?;
    sup.load_xml(&xml)
        .context("PoB2 worker rejected snapshot build during load")?;
    sup.eval(None, None)
        .context("PoB2 worker failed to evaluate snapshot build")?;

    let char_dir = character_dir(paths, &slug)?;
    let snapshots_dir = char_dir.join("snapshots");
    fs::create_dir_all(&snapshots_dir)
        .with_context(|| format!("failed to create {}", snapshots_dir.display()))?;

    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let timestamp_utc = format_unix_secs_utc(unix_secs);
    let ts_compact = timestamp_utc.replace(['-', ':'], "");

    let index_path = snapshots_dir.join("index.jsonl");
    let existing = read_snapshot_entries(&index_path)?;
    let mut seq = existing.len() + 1;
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
        .with_context(|| format!("failed to create immutable snapshot {}", snap_path.display()))?;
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
    let asc = if spec.character.ascendancy.trim().is_empty() {
        None
    } else {
        resolve_ascendancy_for_class(loaded_cls, Some(&spec.character.ascendancy))
            .ok()
            .flatten()
            .map(|a| a.internal_id.to_string())
            .or_else(|| Some(spec.character.ascendancy.clone()))
    };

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
    let graph = PassiveGraph::load_from_workspace(paths)?;
    let mut sup = PobSupervisor::new(paths.clone(), boot_timeout, request_timeout)?;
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
        || is_character_relative_ref(from_ref)
        || is_character_relative_ref(to_ref)
        || (!looks_like_direct_input(from_ref) || !looks_like_direct_input(to_ref));

    let char_slug = if needs_character {
        Some(resolve_character_slug(paths, opts.char_slug.as_deref())?.0)
    } else {
        None
    };

    let (from_label, from_input) =
        resolve_diff_endpoint(paths, char_slug.as_deref(), from_ref, "from")?;
    let (to_label, to_input) = resolve_diff_endpoint(paths, char_slug.as_deref(), to_ref, "to")?;

    let from_loaded = load_buildspec_input(&from_input, opts.milestone.as_deref(), Some(paths))
        .with_context(|| format!("failed to load diff source '{from_label}' ({from_input})"))?;
    let to_loaded = load_buildspec_input(&to_input, opts.milestone.as_deref(), Some(paths))
        .with_context(|| format!("failed to load diff target '{to_label}' ({to_input})"))?;

    let eval_opts = EvalOptions {
        milestone: opts.milestone.clone(),
        weapon_set: None,
        main_socket_group: None,
    };

    let from_eval = evaluate_with_supervisor(paths, sup, &from_input, &eval_opts)
        .with_context(|| format!("failed to evaluate diff source '{from_label}'"))?;
    let to_eval = evaluate_with_supervisor(paths, sup, &to_input, &eval_opts)
        .with_context(|| format!("failed to evaluate diff target '{to_label}'"))?;

    let dps = DpsDeltas {
        full_dps: eval_delta_default(&from_eval, &to_eval, "FullDPS"),
        combined_dps: eval_delta_default(&from_eval, &to_eval, "CombinedDPS"),
        total_dps: eval_delta_default(&from_eval, &to_eval, "TotalDPS"),
        total_dot_dps: eval_delta_default(&from_eval, &to_eval, "TotalDotDPS"),
    };

    let max_hits = MaxHitDeltas {
        total_ehp: eval_delta_default(&from_eval, &to_eval, "TotalEHP"),
        life: eval_delta_default(&from_eval, &to_eval, "Life"),
        energy_shield: eval_delta_default(&from_eval, &to_eval, "EnergyShield"),
        armour: eval_delta_default(&from_eval, &to_eval, "Armour"),
        evasion: eval_delta_default(&from_eval, &to_eval, "Evasion"),
        physical: eval_delta_default(&from_eval, &to_eval, "PhysicalMaximumHitTaken"),
        fire: eval_delta_default(&from_eval, &to_eval, "FireMaximumHitTaken"),
        cold: eval_delta_default(&from_eval, &to_eval, "ColdMaximumHitTaken"),
        lightning: eval_delta_default(&from_eval, &to_eval, "LightningMaximumHitTaken"),
        chaos: eval_delta_default(&from_eval, &to_eval, "ChaosMaximumHitTaken"),
    };

    let resists = ResistDeltas {
        fire: eval_delta_default(&from_eval, &to_eval, "FireResist"),
        cold: eval_delta_default(&from_eval, &to_eval, "ColdResist"),
        lightning: eval_delta_default(&from_eval, &to_eval, "LightningResist"),
        chaos: eval_delta_default(&from_eval, &to_eval, "ChaosResist"),
        fire_overcap: eval_delta_default(&from_eval, &to_eval, "FireResistOverCap"),
        cold_overcap: eval_delta_default(&from_eval, &to_eval, "ColdResistOverCap"),
        lightning_overcap: eval_delta_default(&from_eval, &to_eval, "LightningResistOverCap"),
        chaos_overcap: eval_delta_default(&from_eval, &to_eval, "ChaosResistOverCap"),
    };

    let spirit_total = eval_delta_default(&from_eval, &to_eval, "Spirit");
    let spirit_unreserved = eval_delta_default(&from_eval, &to_eval, "SpiritUnreserved");
    let mana = eval_delta_default(&from_eval, &to_eval, "Mana");
    let mana_unreserved = eval_delta_default(&from_eval, &to_eval, "ManaUnreserved");
    let spirit_deficit_after = spirit_unreserved.candidate < -1e-6;
    let spirit = SpiritDeltas {
        spirit: spirit_total,
        spirit_unreserved,
        mana,
        mana_unreserved,
        spirit_deficit_after,
    };

    let passives = diff_passive_trees(graph, &from_loaded.spec, &to_loaded.spec);
    let gems = diff_skill_groups(&from_loaded.spec.skills, &to_loaded.spec.skills);
    let item_slots = diff_item_slots(&from_loaded.spec, &to_loaded.spec);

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
        passives,
        gems,
        item_slots,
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
    let to_asc = (!to.character.ascendancy.trim().is_empty())
        .then_some(to.character.ascendancy.as_str());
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
                let name = resolve_passive_name(graph, nid, to_class, to_asc);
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
                graph,
                nid,
                to_mode,
                to_class,
                to_asc,
                to_choice,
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

fn resolve_snapshot_input_text(opts: &SaveSnapshotOptions) -> Result<String> {
    if let Some(raw) = opts.raw_text.as_deref() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            bail!("snapshot input is empty");
        }
        return Ok(trimmed.to_string());
    }
    if opts.clipboard {
        let clip = read_windows_clipboard_raw()?;
        let trimmed = clip.trim();
        if trimmed.is_empty() {
            bail!("Windows clipboard was empty");
        }
        return Ok(trimmed.to_string());
    }
    if let Some(from) = opts.from.as_deref() {
        if from.trim() == "-" {
            let mut buf = String::new();
            io::stdin()
                .read_to_string(&mut buf)
                .context("failed to read snapshot input from stdin")?;
            let trimmed = buf.trim();
            if trimmed.is_empty() {
                bail!("snapshot input from stdin was empty");
            }
            return Ok(trimmed.to_string());
        }
        return Ok(from.trim().to_string());
    }

    let mut buf = String::new();
    io::stdin()
        .read_to_string(&mut buf)
        .context("failed to read snapshot input from stdin")?;
    let trimmed = buf.trim();
    if trimmed.is_empty() {
        bail!("provide --from <spec|xml|code>, --clipboard, or pipe build input on stdin");
    }
    Ok(trimmed.to_string())
}

fn load_snapshot_buildspec(
    input: &str,
    paths: &WorkspacePaths,
) -> Result<crate::buildspec::LoadedBuildSpec> {
    if let Ok(loaded) = load_buildspec_input(input, None, Some(paths)) {
        return Ok(loaded);
    }

    // Fallback for inline TOML / JSON text (e.g. from stdin or clipboard).
    let trimmed = input.trim();
    let spec = if trimmed.starts_with('{') {
        BuildSpec::from_json_str(trimmed).context("failed to parse inline JSON BuildSpec")?
    } else {
        BuildSpec::from_toml_str(trimmed).map_err(|_| {
            anyhow::anyhow!(
                "could not parse snapshot input as a file path, PoB2 XML, PoB2 share code, TOML, or JSON BuildSpec"
            )
        })?
    };

    let milestone = if spec.meta.milestone.trim().is_empty() {
        crate::buildspec::MilestoneContext::default_milestone_for_workspace(Some(paths))?
    } else {
        spec.meta.milestone.trim().to_string()
    };
    let milestone_context =
        crate::buildspec::MilestoneContext::resolve_for_workspace(&milestone, Some(paths))?;
    Ok(crate::buildspec::LoadedBuildSpec {
        source: "<inline_spec>".to_string(),
        format: if trimmed.starts_with('{') {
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
    let mut entries = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let entry: SnapshotEntry = serde_json::from_str(trimmed).with_context(|| {
            format!(
                "failed to parse snapshot index line {} in {}",
                idx + 1,
                index_path.display()
            )
        })?;
        entries.push(entry);
    }
    Ok(entries)
}

fn count_allocated_non_start_passives(spec: &BuildSpec, class_start: u32) -> usize {
    let asc_start = if spec.character.ascendancy.trim().is_empty() {
        None
    } else {
        lookup_ascendancy(spec.character.ascendancy.trim()).map(|a| a.start_node_id)
    };
    let mut unique = BTreeSet::new();
    for &nid in spec
        .tree
        .nodes
        .iter()
        .chain(&spec.tree.weapon_set_1)
        .chain(&spec.tree.weapon_set_2)
        .chain(&spec.tree.weapon_set_3)
    {
        if nid != class_start && Some(nid) != asc_start {
            unique.insert(nid);
        }
    }
    unique.len()
}

fn is_character_relative_ref(s: &str) -> bool {
    s.eq_ignore_ascii_case("live") || s.eq_ignore_ascii_case("planned")
}

fn looks_like_direct_input(s: &str) -> bool {
    let path = Path::new(s);
    path.is_file() || s.starts_with('<') || s.len() > 48
}

fn resolve_diff_endpoint(
    paths: &WorkspacePaths,
    char_slug: Option<&str>,
    raw_ref: &str,
    role: &str,
) -> Result<(String, String)> {
    if raw_ref.eq_ignore_ascii_case("planned") {
        let slug = char_slug.ok_or_else(|| {
            anyhow::anyhow!("'--{role} planned' requires a character (--char or active character)")
        })?;
        let path = character_dir(paths, slug)?.join("spec.toml");
        if !path.is_file() {
            bail!(
                "planned spec not found for character '{slug}' at {}",
                path.display()
            );
        }
        return Ok(("planned".to_string(), path.display().to_string()));
    }

    if raw_ref.eq_ignore_ascii_case("live") {
        let slug = char_slug.ok_or_else(|| {
            anyhow::anyhow!("'--{role} live' requires a character (--char or active character)")
        })?;
        let path = character_dir(paths, slug)?.join("live.toml");
        if !path.is_file() {
            bail!(
                "live snapshot not found for character '{slug}' at {}; run 'poe2lab snapshot save --char {slug}' first",
                path.display()
            );
        }
        return Ok(("live".to_string(), path.display().to_string()));
    }

    if let Some(slug) = char_slug {
        let dir = character_dir(paths, slug)?;
        let index_path = dir.join("snapshots").join("index.jsonl");
        let snapshots = read_snapshot_entries(&index_path)?;
        if let Some(entry) = snapshots.into_iter().find(|e| {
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
            return Ok((entry.id, snap_path.display().to_string()));
        }
    }

    Ok((raw_ref.to_string(), raw_ref.to_string()))
}

fn eval_delta_default(from: &EvalReport, to: &EvalReport, key: &str) -> MetricDelta {
    let a = from.get_f64(key).unwrap_or(0.0);
    let b = to.get_f64(key).unwrap_or(0.0);
    MetricDelta::compute(a, b)
}

fn collect_non_start_allocations(graph: &PassiveGraph, spec: &BuildSpec) -> BTreeMap<u32, u8> {
    let class_start = graph
        .class(&spec.character.class)
        .map(|c| c.start_node_id)
        .or_else(|| lookup_class(&spec.character.class).map(|c| c.start_node_id));
    let asc_start = if spec.character.ascendancy.trim().is_empty() {
        None
    } else {
        graph
            .ascendancy(&spec.character.ascendancy)
            .map(|a| a.start_node_id)
            .or_else(|| lookup_ascendancy(&spec.character.ascendancy).map(|a| a.start_node_id))
    };

    let mut out = BTreeMap::new();
    for (mode, list) in [
        (0u8, &spec.tree.nodes),
        (1u8, &spec.tree.weapon_set_1),
        (2u8, &spec.tree.weapon_set_2),
        (3u8, &spec.tree.weapon_set_3),
    ] {
        for &nid in list {
            if Some(nid) == class_start || Some(nid) == asc_start {
                continue;
            }
            if graph.node(nid).is_some_and(|n| n.is_start_node()) {
                continue;
            }
            out.insert(nid, mode);
        }
    }
    out
}

fn build_attr_choice_map(spec: &BuildSpec) -> BTreeMap<u32, String> {
    let mut map = BTreeMap::new();
    for &nid in &spec.tree.attributes.str {
        map.insert(nid, "Str".to_string());
    }
    for &nid in &spec.tree.attributes.dex {
        map.insert(nid, "Dex".to_string());
    }
    for &nid in &spec.tree.attributes.int {
        map.insert(nid, "Int".to_string());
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
    let ascendancy_id = resolved.and_then(|n| n.ascendancy_id.clone());
    DiffPassiveNode {
        id: node_id,
        name,
        alloc_mode,
        ascendancy_id,
        attribute_choice,
    }
}

fn resolve_passive_name(
    graph: &PassiveGraph,
    node_id: u32,
    class_name: &str,
    asc_id: Option<&str>,
) -> String {
    graph
        .resolve_node(node_id, Some(class_name), asc_id)
        .map(|n| n.name.clone())
        .unwrap_or_else(|| format!("Node {node_id}"))
}

fn diff_skill_groups(from_groups: &[SkillGroup], to_groups: &[SkillGroup]) -> GemDiffSummary {
    let from_entries = flatten_gems(from_groups);
    let to_entries = flatten_gems(to_groups);

    let mut matched_from = vec![false; from_entries.len()];
    let mut matched_to = vec![false; to_entries.len()];
    let mut changed = Vec::new();

    // First pass: exact gem_id + group_label matches.
    for (ti, to_gem) in to_entries.iter().enumerate() {
        if let Some((fi, from_gem)) = from_entries.iter().enumerate().find(|(fi, fg)| {
            !matched_from[*fi]
                && fg.canonical_id == to_gem.canonical_id
                && fg.entry.group_label == to_gem.entry.group_label
        }) {
            matched_from[fi] = true;
            matched_to[ti] = true;
            record_gem_change(&from_gem.entry, &to_gem.entry, &mut changed);
        }
    }

    // Second pass: match remaining gems by canonical_id across reordered/relabeled groups.
    for (ti, to_gem) in to_entries.iter().enumerate() {
        if matched_to[ti] {
            continue;
        }
        if let Some((fi, from_gem)) = from_entries
            .iter()
            .enumerate()
            .find(|(fi, fg)| !matched_from[*fi] && fg.canonical_id == to_gem.canonical_id)
        {
            matched_from[fi] = true;
            matched_to[ti] = true;
            record_gem_change(&from_gem.entry, &to_gem.entry, &mut changed);
        }
    }

    let added = to_entries
        .into_iter()
        .enumerate()
        .filter(|(ti, _)| !matched_to[*ti])
        .map(|(_, g)| g.entry)
        .collect();
    let removed = from_entries
        .into_iter()
        .enumerate()
        .filter(|(fi, _)| !matched_from[*fi])
        .map(|(_, g)| g.entry)
        .collect();

    GemDiffSummary {
        added,
        removed,
        changed,
    }
}

struct FlattenedGem {
    canonical_id: String,
    entry: DiffGemEntry,
}

fn flatten_gems(groups: &[SkillGroup]) -> Vec<FlattenedGem> {
    let mut out = Vec::new();
    for (g_idx, grp) in groups.iter().enumerate() {
        let group_label = grp
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        for gem in &grp.gems {
            let canonical_id = if !gem.id.trim().is_empty() {
                gem.id.trim().to_string()
            } else if let Some(sid) = gem.skill_id.as_deref().map(str::trim).filter(|s| !s.is_empty())
            {
                sid.to_string()
            } else {
                gem.name_spec.clone().unwrap_or_default()
            };
            out.push(FlattenedGem {
                canonical_id: canonical_id.clone(),
                entry: DiffGemEntry {
                    group_index: g_idx + 1,
                    group_label: group_label.clone(),
                    gem_id: canonical_id,
                    skill_id: gem.skill_id.clone(),
                    level: gem.level,
                    quality: gem.quality,
                    enabled: gem.enabled && grp.enabled,
                },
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

    let all_slots: BTreeSet<String> = from_slots
        .keys()
        .chain(to_slots.keys())
        .cloned()
        .collect();

    let mut diffs = Vec::new();
    for slot in all_slots {
        match (from_slots.get(&slot), to_slots.get(&slot)) {
            (None, Some((to_label, _))) => diffs.push(ItemSlotDiff {
                slot,
                kind: SlotDiffKind::Added,
                from_item: None,
                to_item: Some(to_label.clone()),
            }),
            (Some((from_label, _)), None) => diffs.push(ItemSlotDiff {
                slot,
                kind: SlotDiffKind::Removed,
                from_item: Some(from_label.clone()),
                to_item: None,
            }),
            (Some((from_label, from_norm)), Some((to_label, to_norm))) => {
                if from_norm != to_norm {
                    diffs.push(ItemSlotDiff {
                        slot,
                        kind: SlotDiffKind::Changed,
                        from_item: Some(from_label.clone()),
                        to_item: Some(to_label.clone()),
                    });
                }
            }
            (None, None) => {}
        }
    }
    diffs
}

fn collect_slot_items(spec: &BuildSpec) -> BTreeMap<String, (String, String)> {
    let mut slots = BTreeMap::new();
    let mut by_key = BTreeMap::new();
    for item in &spec.items {
        by_key.insert(item.key.as_str(), item);
        if let Some(slot) = item.slot.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let label = item_display_label(&item.raw, &item.key);
            let norm = normalize_item_raw_for_diff(&item.raw);
            slots.insert(slot.to_string(), (label, norm));
        }
    }
    for (&node_id, item_key) in &spec.tree.jewels {
        if let Some(item) = by_key.get(item_key.as_str()) {
            let slot = format!("Jewel {node_id}");
            let label = item_display_label(&item.raw, &item.key);
            let norm = normalize_item_raw_for_diff(&item.raw);
            slots.insert(slot, (label, norm));
        }
    }
    slots
}

fn item_display_label(raw: &str, fallback_key: &str) -> String {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty()
            || t.starts_with("Rarity:")
            || t.starts_with("Item Class:")
            || t.starts_with("--------")
        {
            continue;
        }
        lines.push(t);
        if lines.len() == 2 {
            break;
        }
    }
    if lines.is_empty() {
        fallback_key.to_string()
    } else {
        lines.join(" — ")
    }
}

fn normalize_item_raw_for_diff(raw: &str) -> String {
    raw.replace("\r\n", "\n")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}
