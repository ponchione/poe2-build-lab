use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, xml_to_buildspec};
use crate::config::WorkspacePaths;
use crate::db::{IndexDb, default_db_path};
use crate::eval::{InputFormat, UpstreamPins, resolve_build_input};
use crate::guardrails::{
    OutputKeyRegistry, active_weapon_sets_for_spec, primary_skill_group_for_ws,
};
use crate::pob::{
    DeltaOverride, DeltaResult, EvalOutput, HelloFrame, ItemCoverage, PartialModLine,
    PobSupervisor,
};
use crate::tree::PassiveGraph;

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
/// Raw item text is passed straight to PoB2's own item parser (`new("Item"):Item(raw)`).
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

    let resolved = resolve_build_input(build_input, opts.milestone.as_deref())?;
    let spec_for_meta: Option<BuildSpec> = match &resolved.spec {
        Some(s) => Some(s.clone()),
        None => xml_to_buildspec(&resolved.xml).ok(),
    };

    // Load build into PoB2 worker (enforces APPLIED_STATE_MISMATCH).
    let loaded = sup
        .load_xml(&resolved.xml)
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

    let mut active_weapon_sets = spec_for_meta
        .as_ref()
        .map(active_weapon_sets_for_spec)
        .unwrap_or_else(|| vec![1]);

    // Determine primary & alternate slot targets (explicit --slot, Item Class header, or DB base lookup).
    let plan = resolve_slot_plan(
        paths,
        &raw_item,
        opts.slot.as_deref(),
        spec_for_meta.as_ref(),
        &loaded.applied_state.kept_passives,
    )?;

    // If user explicitly targeted a Swap (WS2) or Set 3 (WS3) slot, ensure that weapon set is evaluated.
    if let SlotTarget::Fixed(ref slot_name) = plan.primary
        && let Some(ws) = slot_weapon_set(slot_name)
        && !active_weapon_sets.contains(&ws)
    {
        active_weapon_sets.push(ws);
        active_weapon_sets.sort_unstable();
    }

    // 1. Evaluate baseline outputs for every active weapon set.
    let mut baselines: Vec<(u8, usize, EvalOutput)> = Vec::with_capacity(active_weapon_sets.len());
    for &ws in &active_weapon_sets {
        let group = spec_for_meta
            .as_ref()
            .map(|s| primary_skill_group_for_ws(s, ws))
            .unwrap_or(1);
        let base_eval = sup
            .eval(Some(ws), Some(group))
            .with_context(|| format!("failed to evaluate baseline on weapon set {ws}"))?;
        baselines.push((ws, group, base_eval));
    }

    // 2. Build one ordered Tier A `delta` batch covering primary + alternate slot targets across
    //    every active weapon set. Raw item text is passed verbatim to PoB2's item parser.
    struct BatchEntry {
        is_primary: bool,
        alt_index: usize,
        ws_index: usize,
        slot_name: String,
    }

    let mut batch_entries: Vec<BatchEntry> = Vec::new();
    let mut overrides: Vec<DeltaOverride> = Vec::new();

    for (ws_index, &(ws, group, _)) in baselines.iter().enumerate() {
        let slot_name = plan.primary.slot_for_ws(ws);
        overrides.push(DeltaOverride {
            rep_slot_name: Some(slot_name.clone()),
            rep_item_raw: Some(raw_item.clone()),
            weapon_set: Some(ws),
            main_socket_group: Some(group),
            use_full_dps: Some(true),
            skip_ehp: Some(false),
            ..Default::default()
        });
        batch_entries.push(BatchEntry {
            is_primary: true,
            alt_index: 0,
            ws_index,
            slot_name,
        });
    }

    for (alt_index, alt_target) in plan.alternates.iter().enumerate() {
        for (ws_index, &(ws, group, _)) in baselines.iter().enumerate() {
            let slot_name = alt_target.slot_for_ws(ws);
            overrides.push(DeltaOverride {
                rep_slot_name: Some(slot_name.clone()),
                rep_item_raw: Some(raw_item.clone()),
                weapon_set: Some(ws),
                main_socket_group: Some(group),
                use_full_dps: Some(true),
                skip_ehp: Some(false),
                ..Default::default()
            });
            batch_entries.push(BatchEntry {
                is_primary: false,
                alt_index,
                ws_index,
                slot_name,
            });
        }
    }

    let delta_results = sup
        .delta(&overrides)
        .context("PoB2 Tier A item-eval delta failed")?;

    if delta_results.len() != batch_entries.len() {
        bail!(
            "PoB2 worker returned {} delta results for {} overrides",
            delta_results.len(),
            batch_entries.len()
        );
    }

    // 3. Collect unparsed/partial item lines reported by PoB2 (`modLine.extra`).
    let rep_item_coverage = delta_results
        .iter()
        .find_map(|r| r.rep_item_coverage.clone());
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
        .unwrap_or_else(|| display_name_from_header(&raw_item));

    // 4. Assemble per-weapon-set metric diffs for primary & alternate slot targets.
    let mut primary_ws_deltas: Vec<WeaponSetItemDelta> = Vec::with_capacity(baselines.len());
    let mut alt_ws_buckets: Vec<Vec<WeaponSetItemDelta>> =
        vec![Vec::with_capacity(baselines.len()); plan.alternates.len()];

    for (entry, delta_res) in batch_entries.into_iter().zip(delta_results.iter()) {
        let (ws, group, ref base_eval) = baselines[entry.ws_index];
        let replaced_item = spec_for_meta
            .as_ref()
            .and_then(|s| equipped_item_label_for_slot(s, &entry.slot_name));
        let ws_delta = build_weapon_set_delta(
            &keys,
            ws,
            group,
            entry.slot_name,
            replaced_item,
            base_eval,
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
        .unwrap_or_else(|| plan.primary.slot_for_ws(active_weapon_sets[0]));
    let replaced_item = primary_ws_deltas
        .first()
        .and_then(|d| d.replaced_item.clone());

    let alternate_slot_comparisons: Vec<SlotItemComparison> = plan
        .alternates
        .iter()
        .zip(alt_ws_buckets)
        .map(|(target, ws_deltas)| SlotItemComparison {
            slot: ws_deltas
                .first()
                .map(|d| d.slot.clone())
                .unwrap_or_else(|| target.slot_for_ws(active_weapon_sets[0])),
            weapon_sets: ws_deltas,
        })
        .collect();

    Ok(ItemEvalReport {
        build_input: resolved.source,
        build_format: resolved.format,
        milestone: resolved.milestone,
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

fn build_weapon_set_delta(
    keys: &OutputKeyRegistry,
    weapon_set: u8,
    main_socket_group: usize,
    slot: String,
    replaced_item: Option<String>,
    base: &EvalOutput,
    cand: &DeltaResult,
) -> Result<WeaponSetItemDelta> {
    let md = |key: &str| -> Result<MetricDelta> {
        let b = keys
            .require_f64(base, key)
            .with_context(|| format!("missing verified baseline key '{key}'"))?;
        let c = require_delta_f64(keys, cand, key)
            .with_context(|| format!("missing verified candidate key '{key}'"))?;
        Ok(MetricDelta::compute(b, c))
    };

    let md_fallback = |primary: &str, fallback: &str| -> Result<MetricDelta> {
        let b = keys
            .require_f64_with_fallback(base, primary, fallback)
            .with_context(|| format!("missing verified baseline key '{primary}'/'{fallback}'"))?;
        let c = require_delta_f64_with_fallback(keys, cand, primary, fallback)
            .with_context(|| format!("missing verified candidate key '{primary}'/'{fallback}'"))?;
        Ok(MetricDelta::compute(b, c))
    };

    let md_dps = |key: &str| -> Result<MetricDelta> {
        // DPS keys (`FullDPS`, `CombinedDPS`, `TotalDPS`, `TotalDotDPS`) are verified against
        // `output_keys.json` and default to `0.0` when a weapon swap renders the active skill
        // unusable on that weapon set (e.g. testing a Bow in a melee Cyclone/Leap Slam set).
        let b = keys
            .optional_f64(base, key)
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
// Lightweight slot routing (NO item mod parsing — PoB2 parses the raw text!)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum SlotTarget {
    Fixed(String),
    WeaponHand { hand: u8 },
}

impl SlotTarget {
    fn slot_for_ws(&self, ws: u8) -> String {
        match self {
            Self::Fixed(name) => name.clone(),
            Self::WeaponHand { hand } => weapon_set_slot_name(*hand, ws),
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

fn slot_weapon_set(slot: &str) -> Option<u8> {
    if slot.ends_with(" Set 3") {
        Some(3)
    } else if slot.ends_with(" Swap") {
        Some(2)
    } else if slot == "Weapon 1" || slot == "Weapon 2" {
        Some(1)
    } else {
        None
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

fn resolve_slot_plan(
    paths: &WorkspacePaths,
    raw_item: &str,
    explicit_slot: Option<&str>,
    spec: Option<&BuildSpec>,
    kept_passives: &[crate::pob::AppliedPassive],
) -> Result<SlotPlan> {
    if let Some(slot) = explicit_slot {
        let canonical = normalize_slot_name(slot)?;
        return Ok(SlotPlan {
            primary: SlotTarget::Fixed(canonical),
            alternates: Vec::new(),
            resolution: SlotResolutionKind::Explicit,
        });
    }

    // 1. Check PoE 2 clipboard `Item Class:` header first.
    if let Some(item_class) = extract_item_class_header(raw_item)
        && let Some((primary, alternates)) =
            targets_for_item_class(&item_class, paths, spec, kept_passives)?
    {
        return Ok(SlotPlan {
            primary,
            alternates,
            resolution: SlotResolutionKind::ItemClassHeader,
        });
    }

    // 2. Fallback: look up base/unique type in `data/poe2.db` (no mod parsing).
    if let Some((base_type, sub_type)) = lookup_base_type_in_db(paths, raw_item)?
        && let Some((primary, alternates)) = targets_for_pob_base_type(
            &base_type,
            sub_type.as_deref(),
            paths,
            spec,
            kept_passives,
        )?
    {
        return Ok(SlotPlan {
            primary,
            alternates,
            resolution: SlotResolutionKind::BaseLookup,
        });
    }

    bail!(
        "could not infer target PoB2 slot from item header ('Item Class:') or data/poe2.db base lookup; pass --slot <slot> explicitly (e.g. --slot \"Helmet\", --slot \"Ring 1\", --slot \"Weapon 1\")"
    )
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

fn targets_for_item_class(
    item_class: &str,
    paths: &WorkspacePaths,
    spec: Option<&BuildSpec>,
    kept_passives: &[crate::pob::AppliedPassive],
) -> Result<Option<(SlotTarget, Vec<SlotTarget>)>> {
    let lower = item_class.trim().to_ascii_lowercase();
    let res = match lower.as_str() {
        "helmets" | "helmet" => Some((SlotTarget::Fixed("Helmet".to_string()), vec![])),
        "body armours" | "body armour" => {
            Some((SlotTarget::Fixed("Body Armour".to_string()), vec![]))
        }
        "gloves" => Some((SlotTarget::Fixed("Gloves".to_string()), vec![])),
        "boots" => Some((SlotTarget::Fixed("Boots".to_string()), vec![])),
        "amulets" | "amulet" => Some((SlotTarget::Fixed("Amulet".to_string()), vec![])),
        "belts" | "belt" => Some((SlotTarget::Fixed("Belt".to_string()), vec![])),
        "rings" | "ring" => Some(ring_targets(spec)),
        "life flasks" | "life flask" => Some((SlotTarget::Fixed("Flask 1".to_string()), vec![])),
        "mana flasks" | "mana flask" => Some((SlotTarget::Fixed("Flask 2".to_string()), vec![])),
        "charms" | "charm" => Some(charm_targets(spec)),
        "jewels" | "jewel" => Some(jewel_targets(paths, spec, kept_passives)?),
        "quivers" | "quiver" | "shields" | "shield" | "bucklers" | "buckler" | "foci" | "focus" => {
            Some((SlotTarget::WeaponHand { hand: 2 }, vec![]))
        }
        "wands" | "wand" | "staves" | "staff" | "quarterstaves" | "quarterstaff" | "warstaves"
        | "warstaff" | "bows" | "bow" | "crossbows" | "crossbow" | "one hand swords"
        | "one hand sword" | "two hand swords" | "two hand sword" | "one hand axes"
        | "one hand axe" | "two hand axes" | "two hand axe" | "one hand maces"
        | "one hand mace" | "two hand maces" | "two hand mace" | "claws" | "claw" | "daggers"
        | "dagger" | "flails" | "flail" | "spears" | "spear" | "sceptres" | "sceptre"
        | "talismans" | "talisman" | "trap tools" | "trap tool" | "traptool" | "fishing rods"
        | "fishing rod" => Some((SlotTarget::WeaponHand { hand: 1 }, vec![])),
        // Ambiguous classes ("Flasks", "Transcendent Limbs") fall through to DB base lookup.
        _ => None,
    };
    Ok(res)
}

fn targets_for_pob_base_type(
    base_type: &str,
    sub_type: Option<&str>,
    paths: &WorkspacePaths,
    spec: Option<&BuildSpec>,
    kept_passives: &[crate::pob::AppliedPassive],
) -> Result<Option<(SlotTarget, Vec<SlotTarget>)>> {
    // Mirrors `ItemClass:GetPrimarySlot()` (`Classes/Item.lua:2559-2575`) and
    // `ItemsTabClass:IsItemValidForSlot()` (`Classes/ItemsTab.lua:2650-2735`).
    let res = match base_type {
        "Helmet" => Some((SlotTarget::Fixed("Helmet".to_string()), vec![])),
        "Body Armour" => Some((SlotTarget::Fixed("Body Armour".to_string()), vec![])),
        "Gloves" => Some((SlotTarget::Fixed("Gloves".to_string()), vec![])),
        "Boots" => Some((SlotTarget::Fixed("Boots".to_string()), vec![])),
        "Amulet" => Some((SlotTarget::Fixed("Amulet".to_string()), vec![])),
        "Belt" => Some((SlotTarget::Fixed("Belt".to_string()), vec![])),
        "Ring" => Some(ring_targets(spec)),
        "Flask" => match sub_type {
            Some("Mana") => Some((SlotTarget::Fixed("Flask 2".to_string()), vec![])),
            _ => Some((SlotTarget::Fixed("Flask 1".to_string()), vec![])),
        },
        "Charm" => Some(charm_targets(spec)),
        "Jewel" => Some(jewel_targets(paths, spec, kept_passives)?),
        "Quiver" | "Shield" | "Focus" => Some((SlotTarget::WeaponHand { hand: 2 }, vec![])),
        "Wand" | "Sceptre" | "Staff" | "Bow" | "Crossbow" | "Claw" | "Dagger" | "Flail"
        | "Spear" | "Talisman" | "TrapTool" | "Fishing Rod" | "One Hand Axe" | "One Hand Mace"
        | "One Hand Sword" | "Two Hand Axe" | "Two Hand Mace" | "Two Hand Sword" => {
            Some((SlotTarget::WeaponHand { hand: 1 }, vec![]))
        }
        "Transcendent Limb" => match sub_type {
            Some("Transcendent Leg") => Some((
                SlotTarget::Fixed("Leg 1".to_string()),
                vec![SlotTarget::Fixed("Leg 2".to_string())],
            )),
            _ => Some((
                SlotTarget::Fixed("Arm 1".to_string()),
                vec![SlotTarget::Fixed("Arm 2".to_string())],
            )),
        },
        _ => None,
    };
    Ok(res)
}

fn ring_targets(spec: Option<&BuildSpec>) -> (SlotTarget, Vec<SlotTarget>) {
    let mut alts = vec![SlotTarget::Fixed("Ring 2".to_string())];
    let has_ring_3 = spec.is_some_and(|s| {
        s.character.ascendancy == "Huntress3"
            || s.items
                .iter()
                .any(|it| it.slot.as_deref() == Some("Ring 3"))
    });
    if has_ring_3 {
        alts.push(SlotTarget::Fixed("Ring 3".to_string()));
    }
    (SlotTarget::Fixed("Ring 1".to_string()), alts)
}

fn charm_targets(spec: Option<&BuildSpec>) -> (SlotTarget, Vec<SlotTarget>) {
    let mut slots: Vec<String> = Vec::new();
    if let Some(s) = spec {
        for cand in ["Charm 1", "Charm 2", "Charm 3"] {
            if s.items.iter().any(|it| it.slot.as_deref() == Some(cand)) {
                slots.push(cand.to_string());
            }
        }
    }
    if slots.is_empty() {
        slots.push("Charm 1".to_string());
    }
    let primary = SlotTarget::Fixed(slots.remove(0));
    let alts = slots.into_iter().map(SlotTarget::Fixed).collect();
    (primary, alts)
}

fn jewel_targets(
    paths: &WorkspacePaths,
    spec: Option<&BuildSpec>,
    kept_passives: &[crate::pob::AppliedPassive],
) -> Result<(SlotTarget, Vec<SlotTarget>)> {
    let mut socket_ids: BTreeSet<u32> = BTreeSet::new();
    if let Some(s) = spec {
        socket_ids.extend(s.tree.jewels.keys().copied());
    }
    if socket_ids.is_empty()
        && let Ok(graph) = PassiveGraph::load_from_workspace(paths)
    {
        for p in kept_passives {
            if let Some(node) = graph.node(p.node_id)
                && node.is_jewel_socket
            {
                socket_ids.insert(p.node_id);
            }
        }
    }
    let mut iter = socket_ids.into_iter();
    let Some(first) = iter.next() else {
        bail!(
            "cannot auto-select a jewel socket: build has no allocated jewel sockets (allocate a jewel socket or pass --slot \"Jewel <node_id>\")"
        );
    };
    let primary = SlotTarget::Fixed(format!("Jewel {first}"));
    let alts = iter
        .map(|nid| SlotTarget::Fixed(format!("Jewel {nid}")))
        .collect();
    Ok((primary, alts))
}

/// Extract header name lines (rarity + up to 2 title/base lines) strictly for base-type slot lookup
/// and display naming — never parses modifiers.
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
    if let Some(rest) = slot_name.strip_prefix("Jewel ")
        && let Ok(node_id) = rest.trim().parse::<u32>()
    {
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

fn lookup_base_type_in_db(
    paths: &WorkspacePaths,
    raw_item: &str,
) -> Result<Option<(String, Option<String>)>> {
    let db_path = default_db_path(paths);
    if !db_path.is_file() {
        return Ok(None);
    }
    let db = IndexDb::open_readonly(&db_path)?;
    let (rarity, names) = extract_header_candidates(raw_item);
    if names.is_empty() {
        return Ok(None);
    }

    // 1. Exact base name match (prefer line 2 for Rare/Unique, then line 1 for Normal/Unidentified).
    let search_order: Vec<&str> = if names.len() >= 2 {
        vec![names[1].as_str(), names[0].as_str()]
    } else {
        vec![names[0].as_str()]
    };

    for candidate in &search_order {
        if let Some(found) = query_exact_base_type(&db, candidate)? {
            return Ok(Some(found));
        }
    }

    // 2. If Unique/Relic, look up `entities WHERE kind = 'unique'` by title to find its base type.
    if matches!(rarity.as_str(), "UNIQUE" | "RELIC") {
        let mut stmt = db.connection().prepare(
            "SELECT json FROM entities WHERE kind = 'unique' AND LOWER(name) = LOWER(?1) LIMIT 1",
        )?;
        let mut rows = stmt.query_map([names[0].as_str()], |r| r.get::<_, String>(0))?;
        if let Some(Ok(json_str)) = rows.next()
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&json_str)
        {
            if let Some(base_name) = val.get("base_name").and_then(serde_json::Value::as_str)
                && let Some(found) = query_exact_base_type(&db, base_name)?
            {
                return Ok(Some(found));
            }
            if let Some(t) = val.get("type").and_then(serde_json::Value::as_str) {
                return Ok(Some((t.to_string(), None)));
            }
        }
    }

    // 3. Magic / Runeforged / prefixed base name match: longest known base name contained as a
    //    word-bounded substring inside the header line.
    let mut stmt = db
        .connection()
        .prepare("SELECT name, json FROM entities WHERE kind = 'base'")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;

    let mut best: Option<(usize, String, Option<String>)> = None;
    for row in rows {
        let (base_name, json_str) = row?;
        if base_name.len() < 3 {
            continue;
        }
        let base_lower = base_name.to_ascii_lowercase();
        let matched = search_order
            .iter()
            .any(|cand| contains_word_bounded(&cand.to_ascii_lowercase(), &base_lower));
        if matched
            && best.as_ref().is_none_or(|(len, _, _)| base_name.len() > *len)
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&json_str)
            && let Some(t) = val.get("type").and_then(serde_json::Value::as_str)
        {
            let sub = val
                .get("sub_type")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            best = Some((base_name.len(), t.to_string(), sub));
        }
    }

    Ok(best.map(|(_, t, sub)| (t, sub)))
}

fn query_exact_base_type(db: &IndexDb, name: &str) -> Result<Option<(String, Option<String>)>> {
    let mut stmt = db.connection().prepare(
        "SELECT json FROM entities WHERE kind = 'base' AND LOWER(name) = LOWER(?1) LIMIT 1",
    )?;
    let mut rows = stmt.query_map([name], |r| r.get::<_, String>(0))?;
    if let Some(row) = rows.next() {
        let json_str = row?;
        let val: serde_json::Value = serde_json::from_str(&json_str)?;
        if let Some(t) = val.get("type").and_then(serde_json::Value::as_str) {
            let sub = val
                .get("sub_type")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            return Ok(Some((t.to_string(), sub)));
        }
    }
    Ok(None)
}

fn contains_word_bounded(haystack: &str, needle: &str) -> bool {
    let mut search_start = 0;
    while let Some(pos) = haystack[search_start..].find(needle) {
        let abs_start = search_start + pos;
        let abs_end = abs_start + needle.len();
        let before_ok = abs_start == 0
            || !haystack[..abs_start]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
        let after_ok = abs_end == haystack.len()
            || !haystack[abs_end..]
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric);
        if before_ok && after_ok {
            return true;
        }
        search_start = abs_start + 1;
    }
    false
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
