use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, InputFormat, buildspec_to_xml, load_buildspec_input};
use crate::config::WorkspacePaths;
use crate::eval::UpstreamPins;
use crate::guardrails::{
    OutputKeyRegistry, active_weapon_sets_for_spec, primary_skill_group_for_ws,
};
use crate::pob::{
    DeltaOverride, DeltaResult, EvalOutput, HelloFrame, ItemCoverage, PartialModLine,
    PobSupervisor, ValidSlotsResult,
};

/// Origin of the raw item text passed to `poe2lab item-eval`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ItemInputSource {
    File { path: String },
    Clipboard,
    Stdin,
    Inline,
}

/// How the target PoB2 equipment slot was determined for the candidate item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotResolutionKind {
    Explicit,
    ItemClassHeader,
    BaseLookup,
}

/// Options controlling `poe2lab item-eval` evaluation.
#[derive(Debug, Clone, Default)]
pub struct ItemEvalOptions {
    /// Explicit PoB2 slot name override (e.g. `"Helmet"`, `"Ring 2"`, `"Weapon 1 Swap"`, `"Jewel 32671"`).
    pub slot: Option<String>,
    /// Optional milestone override (defaults to the spec's milestone).
    pub milestone: Option<String>,
}

/// Numeric delta between baseline equipped gear and the candidate item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricDelta {
    #[serde(with = "json_f64")]
    pub base: f64,
    #[serde(with = "json_f64")]
    pub candidate: f64,
    #[serde(with = "json_f64")]
    pub delta: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pct: Option<f64>,
}

impl MetricDelta {
    pub fn compute(base: f64, candidate: f64) -> Self {
        let (delta, pct) = if base.is_infinite() && candidate.is_infinite() {
            if base.is_sign_positive() == candidate.is_sign_positive() {
                (0.0, Some(0.0))
            } else if candidate.is_sign_positive() {
                (f64::INFINITY, None)
            } else {
                (f64::NEG_INFINITY, None)
            }
        } else if base.is_infinite() {
            (
                if base.is_sign_positive() {
                    f64::NEG_INFINITY
                } else {
                    f64::INFINITY
                },
                None,
            )
        } else if candidate.is_infinite() {
            (
                if candidate.is_sign_positive() {
                    f64::INFINITY
                } else {
                    f64::NEG_INFINITY
                },
                None,
            )
        } else {
            let diff = candidate - base;
            let pct = if base.abs() > 1e-9 {
                Some((diff / base.abs()) * 100.0)
            } else if diff.abs() <= 1e-9 {
                Some(0.0)
            } else {
                None
            };
            (diff, pct)
        };

        Self {
            base,
            candidate,
            delta,
            pct,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DpsDeltas {
    pub full_dps: MetricDelta,
    pub combined_dps: MetricDelta,
    pub total_dps: MetricDelta,
    pub total_dot_dps: MetricDelta,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaxHitDeltas {
    pub total_ehp: MetricDelta,
    pub life: MetricDelta,
    pub energy_shield: MetricDelta,
    pub armour: MetricDelta,
    pub evasion: MetricDelta,
    pub physical: MetricDelta,
    pub fire: MetricDelta,
    pub cold: MetricDelta,
    pub lightning: MetricDelta,
    pub chaos: MetricDelta,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResistDeltas {
    pub fire: MetricDelta,
    pub cold: MetricDelta,
    pub lightning: MetricDelta,
    pub chaos: MetricDelta,
    pub fire_overcap: MetricDelta,
    pub cold_overcap: MetricDelta,
    pub lightning_overcap: MetricDelta,
    pub chaos_overcap: MetricDelta,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttributeDeltas {
    pub str_val: MetricDelta,
    pub dex_val: MetricDelta,
    pub int_val: MetricDelta,
    pub req_str: MetricDelta,
    pub req_dex: MetricDelta,
    pub req_int: MetricDelta,
    pub requirements_met_before: bool,
    pub requirements_met_after: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deficits_after: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpiritDeltas {
    pub spirit: MetricDelta,
    pub spirit_unreserved: MetricDelta,
    pub mana: MetricDelta,
    pub mana_unreserved: MetricDelta,
    pub spirit_deficit_after: bool,
}

/// Tier A item replacement delta computed for one active weapon set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeaponSetItemDelta {
    pub weapon_set: u8,
    pub main_socket_group: usize,
    pub slot: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_item: Option<String>,
    /// True when an inactive Charm or Flask slot was toggled active during evaluation so the
    /// delta captures its active-state effect rather than a trivial inactive `0.0` diff.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub evaluated_active: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub dps: DpsDeltas,
    pub max_hits: MaxHitDeltas,
    pub resists: ResistDeltas,
    pub attributes: AttributeDeltas,
    pub spirit: SpiritDeltas,
}

/// Alternate candidate slot comparison (e.g. `Ring 2` when `--slot` was omitted for a ring).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlotItemComparison {
    pub slot: String,
    pub weapon_sets: Vec<WeaponSetItemDelta>,
}

/// Structured output emitted by `poe2lab item-eval` (§6.8).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemEvalReport {
    pub build_input: String,
    pub build_format: InputFormat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    pub upstream: UpstreamPins,
    pub worker: HelloFrame,
    pub item_source: ItemInputSource,
    pub item_name: String,
    pub resolved_slot: String,
    pub slot_resolution: SlotResolutionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_item: Option<String>,
    pub active_weapon_sets: Vec<u8>,
    pub weapon_sets: Vec<WeaponSetItemDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternate_slot_comparisons: Vec<SlotItemComparison>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub has_unparsed_lines: bool,
    #[serde(default)]
    pub unparsed_lines: Vec<String>,
    #[serde(default)]
    pub partial_lines: Vec<PartialModLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rep_item_coverage: Option<ItemCoverage>,
}

/// Normalize line endings and leading UTF-8 BOM without modifying item syntax or parsing mods.
pub fn normalize_raw_item_text(raw: &str) -> Result<String> {
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let normalized = stripped.replace("\r\n", "\n").replace('\r', "\n");
    if normalized.trim().is_empty() {
        bail!("item text is empty; provide --item <file>, --clipboard, or pipe item text on stdin");
    }
    Ok(normalized)
}

/// Read raw item text from a file path (or stdin when `path` is `"-"`).
pub fn read_item_from_file(path: &Path) -> Result<(String, ItemInputSource)> {
    if path == Path::new("-") {
        return read_item_from_stdin();
    }
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read item file {}", path.display()))?;
    let normalized = normalize_raw_item_text(&raw)?;
    Ok((
        normalized,
        ItemInputSource::File {
            path: path.display().to_string(),
        },
    ))
}

/// Read raw item text from standard input.
pub fn read_item_from_stdin() -> Result<(String, ItemInputSource)> {
    let mut buf = String::new();
    io::stdin()
        .read_to_string(&mut buf)
        .context("failed to read item text from stdin")?;
    let normalized = normalize_raw_item_text(&buf)?;
    Ok((normalized, ItemInputSource::Stdin))
}

/// Read raw item text from the Windows clipboard via WSL2 interop (`powershell.exe -NoProfile Get-Clipboard`).
pub fn read_item_from_clipboard() -> Result<(String, ItemInputSource)> {
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; Get-Clipboard -Raw",
        ])
        .output()
        .context(
            "failed to run powershell.exe to read Windows clipboard (pass --item <file> or pipe via stdin if outside WSL2)",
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

    let raw = String::from_utf8_lossy(&output.stdout).into_owned();
    let normalized = normalize_raw_item_text(&raw).context(
        "Windows clipboard did not contain non-empty item text (copy an item in PoE 2 with Ctrl+C first)",
    )?;
    Ok((normalized, ItemInputSource::Clipboard))
}

/// Evaluate a candidate item's raw text against `build_input` across every active weapon set
/// using an already-running [`PobSupervisor`] (Tier A `repSlotName`/`repItem` delta).
///
/// Raw item text is passed straight to PoB2's own item parser (`new("Item"):Item(raw)`), and slot
/// compatibility is queried directly from PoB2 via `PobSupervisor::valid_slots`.
pub fn evaluate_item_with_supervisor(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    build_input: &str,
    raw_item: &str,
    item_source: ItemInputSource,
    opts: &ItemEvalOptions,
) -> Result<ItemEvalReport> {
    let raw_item = normalize_raw_item_text(raw_item)?;
    let lock = paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);
    let keys = OutputKeyRegistry::load_from_workspace(paths)?;

    // Reuse F2's canonical build-input loader (honors workspace `profiles/milestones.toml`, M10,
    // and strips milestone-owned config keys on XML/share-code overrides, H6).
    let loaded_build = load_buildspec_input(build_input, opts.milestone.as_deref(), Some(paths))?;
    let is_xml_or_code = matches!(
        loaded_build.format,
        InputFormat::Pob2Xml | InputFormat::ShareCode
    );
    let (resolved_milestone, xml) = if is_xml_or_code && opts.milestone.is_none() {
        let raw_xml = loaded_build
            .raw_xml
            .clone()
            .expect("XML/share-code load always populates raw_xml");
        (None, raw_xml)
    } else {
        let rendered = buildspec_to_xml(&loaded_build.spec, &loaded_build.milestone_context)
            .with_context(|| {
                format!(
                    "failed to render milestone `{}` PoB2 XML for {}",
                    loaded_build.milestone, loaded_build.source
                )
            })?;
        (Some(loaded_build.milestone.clone()), rendered)
    };
    let spec = &loaded_build.spec;

    // Load build into PoB2 worker (enforces APPLIED_STATE_MISMATCH).
    sup.load_xml(&xml)
        .context("failed to load build into PoB2 worker for item-eval")?;

    let worker = sup
        .boot_info()
        .map(|b| b.hello.clone())
        .unwrap_or(HelloFrame {
            event: "hello".to_string(),
            tree_version: String::new(),
            luajit_version: String::new(),
            pob2_version: String::new(),
        });

    let mut active_weapon_sets = active_weapon_sets_for_spec(spec);

    // Query PoB2 directly (`build.itemsTab:IsItemValidForSlot`) for valid target slots (H22).
    let valid_info = sup
        .valid_slots(&raw_item)
        .context("PoB2 failed to parse candidate item or resolve valid slots")?;

    let (plan, mut report_warnings) = build_slot_plan(
        &raw_item,
        opts.slot.as_deref(),
        &valid_info,
        spec,
        &mut active_weapon_sets,
    )?;

    // 1. Evaluate baseline outputs for every active weapon set.
    let mut baselines: Vec<(u8, usize, EvalOutput)> = Vec::with_capacity(active_weapon_sets.len());
    for &ws in &active_weapon_sets {
        let group = primary_skill_group_for_ws(spec, ws);
        let base_eval = sup
            .eval(Some(ws), Some(group))
            .with_context(|| format!("failed to evaluate baseline on weapon set {ws}"))?;
        baselines.push((ws, group, base_eval));
    }

    // Cache PoB2 `item_type` of currently equipped `Weapon 2*` items when needed to detect
    // upstream CalcSetup.lua off-hand quirks (Sceptre unequip / Wand+Quiver remnants).
    let mut offhand_type_cache: BTreeMap<String, Option<String>> = BTreeMap::new();

    // 2. Build one ordered Tier A `delta` batch covering primary + alternate slot targets across
    //    every eligible active weapon set (plus active-state baselines for inactive Charms/Flasks).
    struct BatchEntry {
        is_primary: bool,
        alt_index: usize,
        ws_index: usize,
        slot_name: String,
        candidate_override_idx: usize,
        active_baseline_override_idx: Option<usize>,
        evaluated_active: bool,
        warnings: Vec<String>,
    }

    let mut batch_entries: Vec<BatchEntry> = Vec::new();
    let mut overrides: Vec<DeltaOverride> = Vec::new();
    let mut active_baseline_map: BTreeMap<(usize, String), usize> = BTreeMap::new();

    let mut enqueue_target = |sup: &mut PobSupervisor,
                              is_primary: bool,
                              alt_index: usize,
                              target: &SlotTarget| {
        for (ws_index, slot_name) in target.entries_for_baselines(&baselines) {
            let (ws, group, _) = baselines[ws_index];
            let is_charm = is_charm_slot(&slot_name);
            let is_flask = is_flask_slot(&slot_name);
            let occupied = is_slot_occupied(spec, &slot_name);
            let active = is_slot_active(spec, &slot_name);

            let mut evaluated_active = false;
            let mut active_baseline_override_idx = None;
            let mut toggle_charm = None;
            let mut toggle_flask = None;

            if (is_charm || is_flask) && !active {
                evaluated_active = true;
                if is_charm {
                    toggle_charm = Some(slot_name.clone());
                } else {
                    toggle_flask = Some(slot_name.clone());
                }

                // When replacing an inactive equipped Charm/Flask, compare candidate (active)
                // against the equipped item (also toggled active) for a true active-state delta.
                if occupied {
                    let key = (ws_index, slot_name.clone());
                    let base_idx = *active_baseline_map.entry(key).or_insert_with(|| {
                        let idx = overrides.len();
                        overrides.push(DeltaOverride {
                            toggle_charm: toggle_charm.clone(),
                            toggle_flask: toggle_flask.clone(),
                            weapon_set: Some(ws),
                            main_socket_group: Some(group),
                            use_full_dps: Some(true),
                            skip_ehp: Some(false),
                            ..Default::default()
                        });
                        idx
                    });
                    active_baseline_override_idx = Some(base_idx);
                }
            }

            let entry_warnings = detect_weapon_slot_warnings(
                sup,
                spec,
                &valid_info,
                &slot_name,
                ws,
                &mut offhand_type_cache,
            );
            for w in &entry_warnings {
                push_unique_warning(&mut report_warnings, w);
            }

            let candidate_override_idx = overrides.len();
            overrides.push(DeltaOverride {
                rep_slot_name: Some(slot_name.clone()),
                rep_item_raw: Some(raw_item.clone()),
                toggle_charm,
                toggle_flask,
                weapon_set: Some(ws),
                main_socket_group: Some(group),
                use_full_dps: Some(true),
                skip_ehp: Some(false),
                ..Default::default()
            });

            batch_entries.push(BatchEntry {
                is_primary,
                alt_index,
                ws_index,
                slot_name,
                candidate_override_idx,
                active_baseline_override_idx,
                evaluated_active,
                warnings: entry_warnings,
            });
        }
    };

    enqueue_target(sup, true, 0, &plan.primary);
    for (alt_index, alt_target) in plan.alternates.iter().enumerate() {
        enqueue_target(sup, false, alt_index, alt_target);
    }

    let delta_results = sup
        .delta(&overrides)
        .context("PoB2 Tier A item-eval delta failed")?;

    if delta_results.len() != overrides.len() {
        bail!(
            "PoB2 worker returned {} delta results for {} overrides",
            delta_results.len(),
            overrides.len()
        );
    }

    // 3. Collect unparsed/partial item lines reported by PoB2 (`modLine.extra`).
    let rep_item_coverage = delta_results
        .iter()
        .find_map(|r| r.rep_item_coverage.clone())
        .or_else(|| valid_info.item_coverage.clone());
    let unparsed_lines = rep_item_coverage
        .as_ref()
        .map(|c| c.unparsed_lines.clone())
        .unwrap_or_default();
    let partial_lines = rep_item_coverage
        .as_ref()
        .map(|c| c.partial_lines.clone())
        .unwrap_or_default();
    let has_unparsed_lines = !unparsed_lines.is_empty() || !partial_lines.is_empty();

    let item_name = rep_item_coverage
        .as_ref()
        .map(|c| c.name.trim())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            let trimmed = valid_info.item_name.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        })
        .unwrap_or_else(|| display_name_from_header(&raw_item));

    // 4. Assemble per-weapon-set metric diffs for primary & alternate slot targets.
    let mut primary_ws_deltas: Vec<WeaponSetItemDelta> = Vec::with_capacity(baselines.len());
    let mut alt_ws_buckets: Vec<Vec<WeaponSetItemDelta>> =
        vec![Vec::with_capacity(baselines.len()); plan.alternates.len()];

    for entry in batch_entries {
        let (ws, group, ref base_eval) = baselines[entry.ws_index];
        let replaced_item = equipped_item_label_for_slot(spec, &entry.slot_name);
        let base_view = match entry.active_baseline_override_idx {
            Some(idx) => MetricBaseline::Delta(&delta_results[idx]),
            None => MetricBaseline::Eval(base_eval),
        };
        let delta_res = &delta_results[entry.candidate_override_idx];
        let ws_delta = build_weapon_set_delta(
            &keys,
            ws,
            group,
            entry.slot_name,
            replaced_item,
            entry.evaluated_active,
            entry.warnings,
            base_view,
            delta_res,
        )?;
        if entry.is_primary {
            primary_ws_deltas.push(ws_delta);
        } else {
            alt_ws_buckets[entry.alt_index].push(ws_delta);
        }
    }

    let resolved_slot = primary_ws_deltas
        .first()
        .map(|d| d.slot.clone())
        .unwrap_or_else(|| plan.primary.display_slot());
    let replaced_item = primary_ws_deltas
        .first()
        .and_then(|d| d.replaced_item.clone());

    let alternate_slot_comparisons: Vec<SlotItemComparison> = plan
        .alternates
        .iter()
        .zip(alt_ws_buckets)
        .filter(|(_, ws_deltas)| !ws_deltas.is_empty())
        .map(|(target, ws_deltas)| SlotItemComparison {
            slot: ws_deltas
                .first()
                .map(|d| d.slot.clone())
                .unwrap_or_else(|| target.display_slot()),
            weapon_sets: ws_deltas,
        })
        .collect();

    Ok(ItemEvalReport {
        build_input: loaded_build.source,
        build_format: loaded_build.format,
        milestone: resolved_milestone,
        upstream,
        worker,
        item_source,
        item_name,
        resolved_slot,
        slot_resolution: plan.resolution,
        replaced_item,
        active_weapon_sets,
        weapon_sets: primary_ws_deltas,
        alternate_slot_comparisons,
        warnings: report_warnings,
        has_unparsed_lines,
        unparsed_lines,
        partial_lines,
        rep_item_coverage,
    })
}

/// Top-level convenience entry point for `poe2lab item-eval`: spawns a [`PobSupervisor`],
/// runs [`evaluate_item_with_supervisor`], and shuts the worker down cleanly.
pub fn evaluate_item(
    paths: &WorkspacePaths,
    build_input: &str,
    raw_item: &str,
    item_source: ItemInputSource,
    opts: &ItemEvalOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<ItemEvalReport> {
    let mut sup = PobSupervisor::new(paths.clone(), boot_timeout, request_timeout)?;
    let res = evaluate_item_with_supervisor(paths, &mut sup, build_input, raw_item, item_source, opts);
    let _ = sup.shutdown();
    res
}

// ---------------------------------------------------------------------------
// Metric extraction (strictly verified against tests/fixtures/output_keys.json)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum MetricBaseline<'a> {
    Eval(&'a EvalOutput),
    Delta(&'a DeltaResult),
}

impl MetricBaseline<'_> {
    fn require_f64(&self, keys: &OutputKeyRegistry, key: &str) -> Result<f64> {
        match self {
            Self::Eval(eval) => keys.require_f64(eval, key).map_err(anyhow::Error::from),
            Self::Delta(delta) => require_delta_f64(keys, delta, key),
        }
    }

    fn require_f64_with_fallback(
        &self,
        keys: &OutputKeyRegistry,
        primary: &str,
        fallback: &str,
    ) -> Result<f64> {
        match self {
            Self::Eval(eval) => keys
                .require_f64_with_fallback(eval, primary, fallback)
                .map_err(anyhow::Error::from),
            Self::Delta(delta) => require_delta_f64_with_fallback(keys, delta, primary, fallback),
        }
    }

    fn optional_f64(&self, keys: &OutputKeyRegistry, key: &str) -> Result<Option<f64>> {
        match self {
            Self::Eval(eval) => keys.optional_f64(eval, key).map_err(anyhow::Error::from),
            Self::Delta(delta) => optional_delta_f64(keys, delta, key),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_weapon_set_delta(
    keys: &OutputKeyRegistry,
    weapon_set: u8,
    main_socket_group: usize,
    slot: String,
    replaced_item: Option<String>,
    evaluated_active: bool,
    warnings: Vec<String>,
    base: MetricBaseline<'_>,
    cand: &DeltaResult,
) -> Result<WeaponSetItemDelta> {
    let md = |key: &str| -> Result<MetricDelta> {
        let b = base
            .require_f64(keys, key)
            .with_context(|| format!("missing verified baseline key '{key}'"))?;
        let c = require_delta_f64(keys, cand, key)
            .with_context(|| format!("missing verified candidate key '{key}'"))?;
        Ok(MetricDelta::compute(b, c))
    };

    let md_fallback = |primary: &str, fallback: &str| -> Result<MetricDelta> {
        let b = base
            .require_f64_with_fallback(keys, primary, fallback)
            .with_context(|| format!("missing verified baseline key '{primary}'/'{fallback}'"))?;
        let c = require_delta_f64_with_fallback(keys, cand, primary, fallback)
            .with_context(|| format!("missing verified candidate key '{primary}'/'{fallback}'"))?;
        Ok(MetricDelta::compute(b, c))
    };

    let md_dps = |key: &str| -> Result<MetricDelta> {
        // DPS keys (`FullDPS`, `CombinedDPS`, `TotalDPS`, `TotalDotDPS`) are verified against
        // `output_keys.json` and default to `0.0` when a weapon swap renders the active skill
        // unusable on that weapon set (e.g. testing a Bow in a melee Cyclone/Leap Slam set).
        let b = base
            .optional_f64(keys, key)
            .with_context(|| format!("unverified baseline DPS key '{key}'"))?
            .unwrap_or(0.0);
        let c = optional_delta_f64(keys, cand, key)
            .with_context(|| format!("unverified candidate DPS key '{key}'"))?
            .unwrap_or(0.0);
        Ok(MetricDelta::compute(b, c))
    };

    let dps = DpsDeltas {
        full_dps: md_dps("FullDPS")?,
        combined_dps: md_dps("CombinedDPS")?,
        total_dps: md_dps("TotalDPS")?,
        total_dot_dps: md_dps("TotalDotDPS")?,
    };

    let max_hits = MaxHitDeltas {
        total_ehp: md("TotalEHP")?,
        life: md("Life")?,
        energy_shield: md("EnergyShield")?,
        armour: md("Armour")?,
        evasion: md("Evasion")?,
        physical: md("PhysicalMaximumHitTaken")?,
        fire: md("FireMaximumHitTaken")?,
        cold: md("ColdMaximumHitTaken")?,
        lightning: md("LightningMaximumHitTaken")?,
        chaos: md("ChaosMaximumHitTaken")?,
    };

    let resists = ResistDeltas {
        fire: md("FireResist")?,
        cold: md("ColdResist")?,
        lightning: md("LightningResist")?,
        chaos: md("ChaosResist")?,
        fire_overcap: md("FireResistOverCap")?,
        cold_overcap: md("ColdResistOverCap")?,
        lightning_overcap: md("LightningResistOverCap")?,
        chaos_overcap: md("ChaosResistOverCap")?,
    };

    let str_val = md("Str")?;
    let dex_val = md("Dex")?;
    let int_val = md("Int")?;
    let req_str = md_fallback("ReqStr", "ReqStrString")?;
    let req_dex = md_fallback("ReqDex", "ReqDexString")?;
    let req_int = md_fallback("ReqInt", "ReqIntString")?;

    let requirements_met_before = str_val.base + 1e-6 >= req_str.base
        && dex_val.base + 1e-6 >= req_dex.base
        && int_val.base + 1e-6 >= req_int.base;
    let mut deficits_after = Vec::new();
    if str_val.candidate + 1e-6 < req_str.candidate {
        deficits_after.push(format!(
            "Str {:.0} < ReqStr {:.0} (short {:.0})",
            str_val.candidate,
            req_str.candidate,
            req_str.candidate - str_val.candidate
        ));
    }
    if dex_val.candidate + 1e-6 < req_dex.candidate {
        deficits_after.push(format!(
            "Dex {:.0} < ReqDex {:.0} (short {:.0})",
            dex_val.candidate,
            req_dex.candidate,
            req_dex.candidate - dex_val.candidate
        ));
    }
    if int_val.candidate + 1e-6 < req_int.candidate {
        deficits_after.push(format!(
            "Int {:.0} < ReqInt {:.0} (short {:.0})",
            int_val.candidate,
            req_int.candidate,
            req_int.candidate - int_val.candidate
        ));
    }
    let requirements_met_after = deficits_after.is_empty();

    let attributes = AttributeDeltas {
        str_val,
        dex_val,
        int_val,
        req_str,
        req_dex,
        req_int,
        requirements_met_before,
        requirements_met_after,
        deficits_after,
    };

    let spirit_total = md("Spirit")?;
    let spirit_unreserved = md("SpiritUnreserved")?;
    let mana = md("Mana")?;
    let mana_unreserved = md("ManaUnreserved")?;
    let spirit_deficit_after = spirit_unreserved.candidate < -1e-6;

    let spirit = SpiritDeltas {
        spirit: spirit_total,
        spirit_unreserved,
        mana,
        mana_unreserved,
        spirit_deficit_after,
    };

    Ok(WeaponSetItemDelta {
        weapon_set,
        main_socket_group,
        slot,
        replaced_item,
        evaluated_active,
        warnings,
        dps,
        max_hits,
        resists,
        attributes,
        spirit,
    })
}

fn optional_delta_f64(
    keys: &OutputKeyRegistry,
    delta: &DeltaResult,
    key: &str,
) -> Result<Option<f64>> {
    let meta = keys
        .meta(key)
        .ok_or_else(|| anyhow::anyhow!("output key '{key}' is not recorded in output_keys.json"))?;
    if meta.value_type != "number" {
        bail!("output key '{key}' is not numeric (type={})", meta.value_type);
    }
    Ok(delta.get_f64(key))
}

fn require_delta_f64(keys: &OutputKeyRegistry, delta: &DeltaResult, key: &str) -> Result<f64> {
    let meta = keys
        .meta(key)
        .ok_or_else(|| anyhow::anyhow!("output key '{key}' is not recorded in output_keys.json"))?;
    if meta.value_type != "number" {
        bail!("output key '{key}' is not numeric (type={})", meta.value_type);
    }
    delta
        .get_f64(key)
        .ok_or_else(|| anyhow::anyhow!("delta output missing verified numeric key '{key}'"))
}

fn require_delta_f64_with_fallback(
    keys: &OutputKeyRegistry,
    delta: &DeltaResult,
    primary: &str,
    fallback: &str,
) -> Result<f64> {
    if !keys.is_verified(primary) {
        bail!("output key '{primary}' is not recorded in output_keys.json");
    }
    if !keys.is_verified(fallback) {
        bail!("output key '{fallback}' is not recorded in output_keys.json");
    }
    if let Some(v) = delta.get_f64(primary) {
        return Ok(v);
    }
    delta
        .get_f64(fallback)
        .ok_or_else(|| anyhow::anyhow!("delta output missing verified key '{primary}' and fallback '{fallback}'"))
}

// ---------------------------------------------------------------------------
// PoB2-authoritative slot routing (`PobSupervisor::valid_slots`, H22)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum SlotTarget {
    /// A single slot evaluated across every active weapon set (armor, rings, jewels, charms,
    /// flasks, or an explicit `--slot` override).
    Fixed(String),
    /// Weapon-hand slot mapping validated per weapon set via PoB2's `IsItemValidForSlot`.
    WeaponHand { per_ws: Vec<(u8, String)> },
}

impl SlotTarget {
    fn entries_for_baselines(&self, baselines: &[(u8, usize, EvalOutput)]) -> Vec<(usize, String)> {
        match self {
            Self::Fixed(slot) => (0..baselines.len()).map(|i| (i, slot.clone())).collect(),
            Self::WeaponHand { per_ws } => per_ws
                .iter()
                .filter_map(|(ws, slot)| {
                    baselines
                        .iter()
                        .position(|(b_ws, _, _)| b_ws == ws)
                        .map(|ws_index| (ws_index, slot.clone()))
                })
                .collect(),
        }
    }

    fn display_slot(&self) -> String {
        match self {
            Self::Fixed(slot) => slot.clone(),
            Self::WeaponHand { per_ws } => per_ws
                .first()
                .map(|(_, slot)| slot.clone())
                .unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone)]
struct SlotPlan {
    primary: SlotTarget,
    alternates: Vec<SlotTarget>,
    resolution: SlotResolutionKind,
}

fn weapon_set_slot_name(hand: u8, ws: u8) -> String {
    match ws {
        2 => format!("Weapon {hand} Swap"),
        3 => format!("Weapon {hand} Set 3"),
        _ => format!("Weapon {hand}"),
    }
}

fn parse_weapon_slot(slot: &str) -> Option<(u8, u8)> {
    match slot {
        "Weapon 1" => Some((1, 1)),
        "Weapon 2" => Some((2, 1)),
        "Weapon 1 Swap" => Some((1, 2)),
        "Weapon 2 Swap" => Some((2, 2)),
        "Weapon 1 Set 3" => Some((1, 3)),
        "Weapon 2 Set 3" => Some((2, 3)),
        _ => None,
    }
}

fn slot_weapon_set(slot: &str) -> Option<u8> {
    parse_weapon_slot(slot).map(|(_, ws)| ws)
}

fn is_charm_slot(slot: &str) -> bool {
    slot.starts_with("Charm ")
}

fn is_flask_slot(slot: &str) -> bool {
    slot.starts_with("Flask ")
}

fn charm_slot_index(slot: &str) -> Option<usize> {
    slot.strip_prefix("Charm ")?.trim().parse::<usize>().ok()
}

fn parse_jewel_socket_node_id(slot: &str) -> Option<u32> {
    slot.strip_prefix("Jewel ")?.trim().parse::<u32>().ok()
}

fn is_slot_occupied(spec: &BuildSpec, slot_name: &str) -> bool {
    if let Some(node_id) = parse_jewel_socket_node_id(slot_name) {
        return spec.tree.jewels.contains_key(&node_id);
    }
    spec.items
        .iter()
        .any(|it| it.slot.as_deref() == Some(slot_name))
}

fn is_slot_active(spec: &BuildSpec, slot_name: &str) -> bool {
    spec.items
        .iter()
        .find(|it| it.slot.as_deref() == Some(slot_name))
        .is_some_and(|it| it.active)
}

fn push_unique_warning(warnings: &mut Vec<String>, msg: &str) {
    if !warnings.iter().any(|existing| existing == msg) {
        warnings.push(msg.to_string());
    }
}

/// Canonicalize a user-supplied `--slot` value to PoB2's exact slot key casing.
pub fn normalize_slot_name(slot: &str) -> Result<String> {
    let trimmed = slot.trim();
    if trimmed.is_empty() {
        bail!("--slot must not be empty");
    }

    const CANONICAL_SLOTS: &[&str] = &[
        "Weapon 1",
        "Weapon 2",
        "Weapon 1 Swap",
        "Weapon 2 Swap",
        "Weapon 1 Set 3",
        "Weapon 2 Set 3",
        "Helmet",
        "Body Armour",
        "Gloves",
        "Boots",
        "Amulet",
        "Ring 1",
        "Ring 2",
        "Ring 3",
        "Belt",
        "Flask 1",
        "Flask 2",
        "Charm 1",
        "Charm 2",
        "Charm 3",
        "Arm 1",
        "Arm 2",
        "Leg 1",
        "Leg 2",
    ];

    for &canon in CANONICAL_SLOTS {
        if canon.eq_ignore_ascii_case(trimmed) {
            return Ok(canon.to_string());
        }
    }

    // Accept "Jewel <node_id>" (case-insensitive prefix) and pass through other PoB2 slot names
    // (such as item jewel sockets like "Ring 1 Jewel Socket 1") so PoB2 validates them cleanly.
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("jewel ") {
        let rest_trimmed = rest.trim();
        if rest_trimmed.chars().all(|c| c.is_ascii_digit()) && !rest_trimmed.is_empty() {
            return Ok(format!("Jewel {rest_trimmed}"));
        }
    }

    Ok(trimmed.to_string())
}

fn build_slot_plan(
    raw_item: &str,
    explicit_slot: Option<&str>,
    valid_info: &ValidSlotsResult,
    spec: &BuildSpec,
    active_weapon_sets: &mut Vec<u8>,
) -> Result<(SlotPlan, Vec<String>)> {
    let mut warnings = Vec::new();

    if let Some(slot) = explicit_slot {
        let canonical = normalize_slot_name(slot)?;
        if !valid_info.valid_slots.iter().any(|s| s == &canonical) {
            bail!(
                "INVALID_ITEM: item '{}' ({}) is not valid for slot '{}'; valid slots in this build: {:?}",
                valid_info.item_name,
                valid_info.item_type,
                canonical,
                valid_info.valid_slots
            );
        }
        if let Some(ws) = slot_weapon_set(&canonical)
            && !active_weapon_sets.contains(&ws)
        {
            active_weapon_sets.push(ws);
            active_weapon_sets.sort_unstable();
        }
        return Ok((
            SlotPlan {
                primary: SlotTarget::Fixed(canonical),
                alternates: Vec::new(),
                resolution: SlotResolutionKind::Explicit,
            },
            warnings,
        ));
    }

    let resolution = if extract_item_class_header(raw_item).is_some() {
        SlotResolutionKind::ItemClassHeader
    } else {
        SlotResolutionKind::BaseLookup
    };

    if valid_info.valid_slots.is_empty() {
        if valid_info.item_type == "Jewel" {
            bail!(
                "cannot auto-select a jewel socket: build has no allocated compatible jewel sockets for '{}' (allocate a jewel socket or pass --slot \"Jewel <node_id>\")",
                valid_info.item_name
            );
        }
        bail!(
            "item '{}' ({}) has no valid equipment slots in this build",
            valid_info.item_name,
            valid_info.item_type
        );
    }

    // 1. Weapon / off-hand slots: partition by hand (1 vs 2) and weapon set using PoB2's
    //    `IsItemValidForSlot` output so Sceptres, dual-wieldable 1H weapons, Quivers, and Foci
    //    only target valid hands on each weapon set (H22).
    let mut all_hand1: Vec<(u8, String)> = Vec::new();
    let mut all_hand2: Vec<(u8, String)> = Vec::new();
    for s in &valid_info.valid_slots {
        if let Some((hand, ws)) = parse_weapon_slot(s) {
            if hand == 1 {
                all_hand1.push((ws, s.clone()));
            } else {
                all_hand2.push((ws, s.clone()));
            }
        }
    }
    if !all_hand1.is_empty() || !all_hand2.is_empty() {
        all_hand1.sort_by_key(|(ws, _)| *ws);
        all_hand2.sort_by_key(|(ws, _)| *ws);

        let mut hand1: Vec<(u8, String)> = all_hand1
            .iter()
            .filter(|(ws, _)| active_weapon_sets.contains(ws))
            .cloned()
            .collect();
        let mut hand2: Vec<(u8, String)> = all_hand2
            .iter()
            .filter(|(ws, _)| active_weapon_sets.contains(ws))
            .cloned()
            .collect();

        if hand1.is_empty() && hand2.is_empty() {
            hand1 = all_hand1;
            hand2 = all_hand2;
            for (ws, _) in hand1.iter().chain(hand2.iter()) {
                if !active_weapon_sets.contains(ws) {
                    active_weapon_sets.push(*ws);
                }
            }
            active_weapon_sets.sort_unstable();
        }

        let skipped_ws: Vec<u8> = active_weapon_sets
            .iter()
            .copied()
            .filter(|ws| {
                !hand1.iter().any(|(w, _)| w == ws) && !hand2.iter().any(|(w, _)| w == ws)
            })
            .collect();
        if !skipped_ws.is_empty() {
            warnings.push(format!(
                "Skipped weapon set(s) {:?}: {} '{}' is not valid in either hand on those weapon sets.",
                skipped_ws, valid_info.item_type, valid_info.item_name
            ));
        }

        // For Sceptres, PoE 2 typically equips them in Weapon 2 alongside a main-hand Wand/1H
        // weapon, AND PoB2's Tier A `CalcSetup.lua:1267` omits `Sceptre` from `weaponTypeInfo`
        // (falsely unequipping Weapon 2 when replacing Weapon 1). Route Weapon 2 as primary
        // whenever valid, keeping Weapon 1 as an alternate comparison with an explicit warning.
        let (primary, alternates) = if valid_info.item_type == "Sceptre" && !hand2.is_empty() {
            let alts = if !hand1.is_empty() {
                vec![SlotTarget::WeaponHand { per_ws: hand1 }]
            } else {
                Vec::new()
            };
            (SlotTarget::WeaponHand { per_ws: hand2 }, alts)
        } else if !hand1.is_empty() {
            let alts = if !hand2.is_empty() {
                vec![SlotTarget::WeaponHand { per_ws: hand2 }]
            } else {
                Vec::new()
            };
            (SlotTarget::WeaponHand { per_ws: hand1 }, alts)
        } else {
            (SlotTarget::WeaponHand { per_ws: hand2 }, Vec::new())
        };

        return Ok((
            SlotPlan {
                primary,
                alternates,
                resolution,
            },
            warnings,
        ));
    }

    // 2. Jewel sockets: always scan ALL allocated compatible sockets, prioritizing empty sockets
    //    ahead of already-filled sockets (H22).
    if valid_info.item_type == "Jewel" {
        let mut jewel_slots = valid_info.valid_slots.clone();
        jewel_slots.sort_by(|a, b| {
            let ka = (
                is_slot_occupied(spec, a),
                parse_jewel_socket_node_id(a).is_none(),
                parse_jewel_socket_node_id(a).unwrap_or(u32::MAX),
                a.as_str(),
            );
            let kb = (
                is_slot_occupied(spec, b),
                parse_jewel_socket_node_id(b).is_none(),
                parse_jewel_socket_node_id(b).unwrap_or(u32::MAX),
                b.as_str(),
            );
            ka.cmp(&kb)
        });
        let primary = SlotTarget::Fixed(jewel_slots.remove(0));
        let alternates = jewel_slots.into_iter().map(SlotTarget::Fixed).collect();
        return Ok((
            SlotPlan {
                primary,
                alternates,
                resolution,
            },
            warnings,
        ));
    }

    // 3. Charms: scan ALL `Charm 1..3` slots returned by PoB2 (including empty slots!).
    //    When no charms are currently active in baseline, prioritize empty Charm slots first;
    //    when charms are already active, prioritize active/filled slots first so primary evaluation
    //    cannot be silently capped by the belt's charm-slot limit (H22).
    if valid_info.item_type == "Charm" {
        let mut charm_slots = valid_info.valid_slots.clone();
        let active_charm_count = spec
            .items
            .iter()
            .filter(|it| it.slot.as_deref().is_some_and(is_charm_slot) && it.active)
            .count();
        if active_charm_count == 0 {
            charm_slots.sort_by(|a, b| {
                let ka = (
                    is_slot_occupied(spec, a),
                    charm_slot_index(a).unwrap_or(usize::MAX),
                    a.as_str(),
                );
                let kb = (
                    is_slot_occupied(spec, b),
                    charm_slot_index(b).unwrap_or(usize::MAX),
                    b.as_str(),
                );
                ka.cmp(&kb)
            });
        } else {
            charm_slots.sort_by(|a, b| {
                let ka = (
                    !is_slot_active(spec, a),
                    !is_slot_occupied(spec, a),
                    charm_slot_index(a).unwrap_or(usize::MAX),
                    a.as_str(),
                );
                let kb = (
                    !is_slot_active(spec, b),
                    !is_slot_occupied(spec, b),
                    charm_slot_index(b).unwrap_or(usize::MAX),
                    b.as_str(),
                );
                ka.cmp(&kb)
            });
        }
        let primary = SlotTarget::Fixed(charm_slots.remove(0));
        let alternates = charm_slots.into_iter().map(SlotTarget::Fixed).collect();
        return Ok((
            SlotPlan {
                primary,
                alternates,
                resolution,
            },
            warnings,
        ));
    }

    // 4. All remaining fixed slots (Helmet, Body Armour, Gloves, Boots, Amulet, Belt, Ring 1..3,
    //    Flask 1/2, Arm 1..2, Leg 1..2) preserve PoB2's canonical `orderedSlots` order.
    let mut slots = valid_info.valid_slots.clone();
    let primary = SlotTarget::Fixed(slots.remove(0));
    let alternates = slots.into_iter().map(SlotTarget::Fixed).collect();
    Ok((
        SlotPlan {
            primary,
            alternates,
            resolution,
        },
        warnings,
    ))
}

/// Detect known upstream PoB2 Tier A `CalcSetup.lua:1267-1278` off-hand quirks when replacing a
/// main-hand weapon (`Weapon 1*`):
/// 1. `Sceptre` is omitted from `data.weaponTypeInfo`, so PoB2 treats it as two-handed and
///    unequips legal off-hands (`Focus`, `Shield`, `Sceptre`) in `Weapon 2*`.
/// 2. 1H weapons with `weaponTypeInfo[type].oneHand == true` (`Wand`, 1H melee weapons) bypass
///    PoB2's off-hand unequip check, leaving incompatible `Quiver` (or Wand + melee / non-Bow +
///    off-hand Wand) remnants equipped in `Weapon 2*`.
fn detect_weapon_slot_warnings(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    valid_info: &ValidSlotsResult,
    slot_name: &str,
    ws: u8,
    offhand_type_cache: &mut BTreeMap<String, Option<String>>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let Some((hand, slot_ws)) = parse_weapon_slot(slot_name) else {
        return warnings;
    };
    if hand != 1 || slot_ws != ws {
        return warnings;
    }

    let w2_slot = weapon_set_slot_name(2, ws);
    let Some(w2_item) = spec
        .items
        .iter()
        .find(|it| it.slot.as_deref() == Some(w2_slot.as_str()))
    else {
        return warnings;
    };

    let w2_type = offhand_type_cache
        .entry(w2_slot.clone())
        .or_insert_with(|| {
            sup.valid_slots(&w2_item.raw)
                .ok()
                .map(|info| info.item_type)
        })
        .clone();
    let Some(w2_type) = w2_type else {
        return warnings;
    };
    let w2_label = display_name_from_header(&w2_item.raw);

    if valid_info.item_type == "Sceptre" {
        if matches!(w2_type.as_str(), "Focus" | "Shield" | "Sceptre") {
            warnings.push(format!(
                "PoB2 Tier A delta treats Sceptre in '{slot_name}' as two-handed (`weaponTypeInfo` omits Sceptre) and unequips legal off-hand {w2_type} '{w2_label}' in '{w2_slot}', inflating stat losses; compare the Sceptre in '{w2_slot}' instead."
            ));
        }
        return warnings;
    }

    // Non-Sceptre 1H weapons have `weaponTypeInfo[type].oneHand == true`, so CalcSetup.lua:1267
    // skips off-hand cleanup and leaves incompatible Weapon 2 items equipped during Tier A delta.
    if !valid_info.is_two_handed {
        if w2_type == "Quiver" && valid_info.item_type != "Bow" {
            warnings.push(format!(
                "PoB2 Tier A delta kept incompatible Quiver '{w2_label}' equipped in '{w2_slot}' alongside {} in '{slot_name}' (Quivers require a Bow; deltas include remnant Quiver stats).",
                valid_info.item_type
            ));
        } else if valid_info.item_type == "Wand"
            && !matches!(w2_type.as_str(), "Focus" | "Shield" | "Sceptre")
        {
            warnings.push(format!(
                "PoB2 Tier A delta kept incompatible off-hand {w2_type} '{w2_label}' equipped in '{w2_slot}' alongside Wand in '{slot_name}' (Wands can only pair with a Focus, Shield, or Sceptre; deltas include remnant off-hand stats)."
            ));
        } else if w2_type == "Wand" && valid_info.item_type != "Bow" {
            warnings.push(format!(
                "PoB2 Tier A delta kept incompatible off-hand Wand '{w2_label}' equipped in '{w2_slot}' alongside {} in '{slot_name}' (off-hand Wands require a Bow with Arcane Archery; deltas include remnant off-hand stats).",
                valid_info.item_type
            ));
        }
    }

    warnings
}

fn extract_item_class_header(raw: &str) -> Option<String> {
    // Item Class is always the first non-empty line in PoE 2 clipboard text.
    let line = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    let rest = line
        .strip_prefix("Item Class:")
        .or_else(|| line.strip_prefix("item class:"))?;
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Extract header name lines (rarity + up to 2 title/base lines) strictly for display naming —
/// never parses modifiers.
fn extract_header_candidates(raw: &str) -> (String, Vec<String>) {
    let mut rarity = String::new();
    let mut names = Vec::new();

    for line in raw.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line.starts_with("Item Class:") || line.starts_with("item class:") {
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("Rarity:")
            .or_else(|| line.strip_prefix("rarity:"))
        {
            rarity = rest.trim().to_ascii_uppercase();
            continue;
        }
        if line == "--------"
            || line.starts_with("Quality:")
            || line.starts_with("LevelReq:")
            || line.starts_with("Implicits:")
            || line.starts_with("Sockets:")
            || line.starts_with("Item Level:")
            || line.starts_with("Requirements:")
            || line.starts_with("Unique ID:")
            || line.starts_with("Base Type Id:")
        {
            break;
        }
        names.push(line.to_string());
        if names.len() >= 2 {
            break;
        }
    }

    (rarity, names)
}

fn display_name_from_header(raw: &str) -> String {
    let (_rarity, names) = extract_header_candidates(raw);
    match names.len() {
        0 => "Candidate Item".to_string(),
        1 => names[0].clone(),
        _ => format!("{}, {}", names[0], names[1]),
    }
}

fn equipped_item_label_for_slot(spec: &BuildSpec, slot_name: &str) -> Option<String> {
    if let Some(node_id) = parse_jewel_socket_node_id(slot_name) {
        let key = spec.tree.jewels.get(&node_id)?;
        let item = spec.items.iter().find(|it| &it.key == key)?;
        return Some(display_name_from_header(&item.raw));
    }
    let item = spec
        .items
        .iter()
        .find(|it| it.slot.as_deref() == Some(slot_name))?;
    Some(display_name_from_header(&item.raw))
}

/// JSON-safe `f64` codec that emits ordinary JSON numbers for all finite values while preserving
/// `+inf`/`-inf` (such as Chaos Inoculation `ChaosMaximumHitTaken`) across JSON round-trips.
mod json_f64 {
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub fn serialize<S>(value: &f64, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        if value.is_finite() {
            serializer.serialize_f64(*value)
        } else if value.is_infinite() {
            if value.is_sign_positive() {
                serializer.serialize_str("inf")
            } else {
                serializer.serialize_str("-inf")
            }
        } else {
            serializer.serialize_str("nan")
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<f64, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum RawF64 {
            Num(f64),
            Str(String),
        }

        match RawF64::deserialize(deserializer)? {
            RawF64::Num(v) => Ok(v),
            RawF64::Str(s) => match s.as_str() {
                "inf" | "+inf" | "Infinity" => Ok(f64::INFINITY),
                "-inf" | "-Infinity" => Ok(f64::NEG_INFINITY),
                "nan" | "NaN" => Ok(f64::NAN),
                other => other
                    .parse::<f64>()
                    .map_err(|_| de::Error::custom(format!("invalid float '{other}'"))),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_delta_handles_finite_and_infinite_values() {
        let d = MetricDelta::compute(100.0, 125.0);
        assert!((d.delta - 25.0).abs() < 1e-9);
        assert!((d.pct.unwrap() - 25.0).abs() < 1e-9);

        let ci = MetricDelta::compute(f64::INFINITY, f64::INFINITY);
        assert_eq!(ci.delta, 0.0);
        assert_eq!(ci.pct, Some(0.0));

        let json = serde_json::to_string(&ci).expect("serialize inf");
        let parsed: MetricDelta = serde_json::from_str(&json).expect("deserialize inf");
        assert!(parsed.base.is_infinite() && parsed.base.is_sign_positive());
        assert_eq!(parsed.delta, 0.0);
    }

    #[test]
    fn normalize_slot_name_canonicalizes_case() {
        assert_eq!(normalize_slot_name("helmet").unwrap(), "Helmet");
        assert_eq!(normalize_slot_name("body armour").unwrap(), "Body Armour");
        assert_eq!(
            normalize_slot_name("weapon 1 swap").unwrap(),
            "Weapon 1 Swap"
        );
        assert_eq!(
            normalize_slot_name("weapon 2 set 3").unwrap(),
            "Weapon 2 Set 3"
        );
        assert_eq!(normalize_slot_name("jewel 32671").unwrap(), "Jewel 32671");
    }
}
