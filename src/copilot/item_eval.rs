use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, InputFormat};
use crate::config::WorkspacePaths;
use crate::eval::UpstreamPins;
use crate::guardrails::json_f64;
use crate::guardrails::{
    OutputKeyRegistry, active_weapon_sets_for_spec, primary_skill_group_for_ws,
};
use crate::pob::{
    DeltaOverride, DeltaResult, EvalOutput, HelloFrame, ItemCoverage, PartialModLine,
    PobSupervisor, ValidSlotsResult,
};

use super::clipboard::read_windows_clipboard_raw;
use super::clipboard_filter::{extract_item_header_lines, starts_with_ascii_ci};
use super::item_session::{ITEM_EVAL_DELTA_OPTS, ItemEvalSession};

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_name: Option<String>,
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
    let raw = read_windows_clipboard_raw().context(
        "failed to read Windows clipboard (pass --item <file> or pipe via stdin if outside WSL2)",
    )?;
    let normalized = normalize_raw_item_text(&raw).context(
        "Windows clipboard did not contain non-empty item text (copy an item in PoE 2 with Ctrl+C first)",
    )?;
    Ok((normalized, ItemInputSource::Clipboard))
}

/// Evaluate a candidate item's raw text against `build_input` across every active weapon set
/// using an already-running [`PobSupervisor`] and a reusable [`ItemEvalSession`] cache.
pub fn evaluate_item_with_session(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    session: &mut ItemEvalSession,
    build_input: &str,
    raw_item: &str,
    item_source: ItemInputSource,
    opts: &ItemEvalOptions,
) -> Result<ItemEvalReport> {
    let raw_item = normalize_raw_item_text(raw_item)?;
    let _state_id = session.prepare_build(paths, sup, build_input, opts.milestone.as_deref())?;

    let worker = sup
        .boot_info()
        .map(|b| b.hello.clone())
        .unwrap_or(HelloFrame {
            event: "hello".to_string(),
            tree_version: String::new(),
            luajit_version: String::new(),
            pob2_version: String::new(),
        });

    let valid_info = sup
        .valid_slots(&raw_item)
        .context("PoB2 failed to parse candidate item or resolve valid slots")?;

    let mut active_weapon_sets = active_weapon_sets_for_spec(&session.cached_build().spec);
    let (plan, mut report_warnings) = build_slot_plan(
        &raw_item,
        opts.slot.as_deref(),
        &valid_info,
        &session.cached_build().spec,
        &mut active_weapon_sets,
    )?;

    let referenced_ws = plan.referenced_weapon_sets(&active_weapon_sets);
    let mut baseline_keys: Vec<(u8, usize)> = Vec::with_capacity(referenced_ws.len());
    for &ws in &referenced_ws {
        let group = primary_skill_group_for_ws(&session.cached_build().spec, ws);
        session.ensure_baseline(sup, ws, group)?;
        baseline_keys.push((ws, group));
    }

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
    let mut empty_non_radius_jewel_override: BTreeMap<usize, usize> = BTreeMap::new();
    let charm_limit = valid_info.charm_limit as usize;
    let active_charm_count = if valid_info.active_charm_count > 0 {
        valid_info.active_charm_count as usize
    } else {
        session
            .cached_build()
            .spec
            .items
            .iter()
            .filter(|it| it.slot.as_deref().is_some_and(is_charm_slot) && it.active)
            .count()
    };

    let mut enqueue_target = |session: &mut ItemEvalSession,
                              is_primary: bool,
                              alt_index: usize,
                              target: &SlotTarget| {
        for (ws_index, slot_name) in target.entries_for_baselines(&baseline_keys) {
            let (ws, group) = baseline_keys[ws_index];
            let is_charm = is_charm_slot(&slot_name);
            let is_flask = is_flask_slot(&slot_name);
            let occupied = is_slot_occupied(&session.cached_build().spec, &slot_name);
            let active = is_slot_active(&session.cached_build().spec, &slot_name);

            let mut evaluated_active = false;
            let mut active_baseline_override_idx = None;
            let mut toggle_charm = None;
            let mut toggle_flask = None;
            let mut entry_warnings = detect_weapon_slot_warnings(&valid_info, &slot_name, ws);

            if (is_charm || is_flask) && !active {
                if is_charm && active_charm_count >= charm_limit {
                    entry_warnings.push(if charm_limit == 0 {
                        format!(
                            "Build charm limit is 0 (no belt charm slots or Charms disabled); activating '{slot_name}' would exceed the build's charm limit."
                        )
                    } else {
                        format!(
                            "Belt charm limit ({charm_limit}) already reached ({active_charm_count} active); activating '{slot_name}' would exceed the build's charm limit — compare against an active charm slot instead."
                        )
                    });
                } else {
                    evaluated_active = true;
                    if is_charm {
                        toggle_charm = Some(slot_name.clone());
                    } else {
                        toggle_flask = Some(slot_name.clone());
                    }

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
            }

            for w in &entry_warnings {
                push_unique_warning(&mut report_warnings, w);
            }

            let is_empty_non_radius_tree_jewel = valid_info.item_type == "Jewel"
                && !valid_info.has_radius
                && !occupied
                && parse_jewel_socket_node_id(&slot_name).is_some();

            let candidate_override_idx = if is_empty_non_radius_tree_jewel
                && let Some(&reused_idx) = empty_non_radius_jewel_override.get(&ws_index)
            {
                reused_idx
            } else {
                let idx = overrides.len();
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
                if is_empty_non_radius_tree_jewel {
                    empty_non_radius_jewel_override.insert(ws_index, idx);
                }
                idx
            };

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

    enqueue_target(session, true, 0, &plan.primary);
    for (alt_index, alt_target) in plan.alternates.iter().enumerate() {
        enqueue_target(session, false, alt_index, alt_target);
    }

    let delta_results = if overrides.is_empty() {
        Vec::new()
    } else {
        sup.delta_with_options(&overrides, &ITEM_EVAL_DELTA_OPTS)
            .context("PoB2 Tier A item-eval delta failed")?
    };

    if delta_results.len() != overrides.len() {
        bail!(
            "PoB2 worker returned {} delta results for {} overrides",
            delta_results.len(),
            overrides.len()
        );
    }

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
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
        .unwrap_or_else(|| display_name_from_header(&raw_item));

    let cached = session.cached_build();
    let keys = session.keys();
    let mut primary_ws_deltas: Vec<WeaponSetItemDelta> = Vec::with_capacity(baseline_keys.len());
    let mut alt_ws_buckets: Vec<Vec<WeaponSetItemDelta>> =
        vec![Vec::with_capacity(baseline_keys.len()); plan.alternates.len()];

    for entry in batch_entries {
        let (ws, group) = baseline_keys[entry.ws_index];
        let base_eval = cached
            .baselines
            .get(&(ws, group))
            .expect("baseline ensured for weapon set");
        let replaced_item = equipped_item_label_for_slot(&cached.spec, &entry.slot_name);
        let base_view = match entry.active_baseline_override_idx {
            Some(idx) => MetricBaseline::Delta(&delta_results[idx]),
            None => MetricBaseline::Eval(base_eval),
        };
        let delta_res = &delta_results[entry.candidate_override_idx];
        let ws_delta = build_weapon_set_delta(
            keys,
            WeaponSetDeltaMeta {
                weapon_set: ws,
                main_socket_group: group,
                slot: entry.slot_name,
                replaced_item,
                evaluated_active: entry.evaluated_active,
                warnings: entry.warnings,
            },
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

    let base_name =
        (!valid_info.base_name.trim().is_empty()).then(|| valid_info.base_name.trim().to_string());

    Ok(ItemEvalReport {
        build_input: cached.source.clone(),
        build_format: cached.format,
        milestone: cached.resolved_milestone.clone(),
        upstream: session.upstream().clone(),
        worker,
        item_source,
        item_name,
        base_name,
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
    let mut session = ItemEvalSession::new();
    evaluate_item_with_session(
        paths,
        sup,
        &mut session,
        build_input,
        raw_item,
        item_source,
        opts,
    )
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
    let (sup_res, session_res) = std::thread::scope(|s| {
        let sup_handle =
            s.spawn(|| PobSupervisor::new(paths.clone(), boot_timeout, request_timeout));
        let mut session = ItemEvalSession::new();
        let meta_res = session.ensure_metadata(paths).map(|()| session);
        let sup_res = sup_handle
            .join()
            .map_err(|_| anyhow::anyhow!("PoB2 supervisor boot thread panicked"))
            .and_then(|r| r.map_err(anyhow::Error::from));
        (sup_res, meta_res)
    });
    match (sup_res, session_res) {
        (Ok(mut sup), Ok(mut session)) => {
            let res = evaluate_item_with_session(
                paths,
                &mut sup,
                &mut session,
                build_input,
                raw_item,
                item_source,
                opts,
            );
            let _ = sup.shutdown();
            res
        }
        (Ok(sup), Err(err)) => {
            let _ = sup.shutdown();
            Err(err)
        }
        (Err(err), _) => Err(err),
    }
}

#[derive(Clone, Copy)]
enum MetricBaseline<'a> {
    Eval(&'a EvalOutput),
    Delta(&'a DeltaResult),
}

impl MetricBaseline<'_> {
    fn require_f64(&self, keys: &OutputKeyRegistry, key: &str) -> Result<f64> {
        match self {
            Self::Eval(eval) => keys.require_f64(eval, key).map_err(anyhow::Error::from),
            Self::Delta(delta) => keys.require_delta_f64(delta, key),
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
            Self::Delta(delta) => keys.require_delta_f64_with_fallback(delta, primary, fallback),
        }
    }

    fn optional_f64(&self, keys: &OutputKeyRegistry, key: &str) -> Result<Option<f64>> {
        match self {
            Self::Eval(eval) => keys.optional_f64(eval, key).map_err(anyhow::Error::from),
            Self::Delta(delta) => keys.optional_delta_f64(delta, key),
        }
    }
}

struct WeaponSetDeltaMeta {
    weapon_set: u8,
    main_socket_group: usize,
    slot: String,
    replaced_item: Option<String>,
    evaluated_active: bool,
    warnings: Vec<String>,
}

fn build_weapon_set_delta(
    keys: &OutputKeyRegistry,
    meta: WeaponSetDeltaMeta,
    base: MetricBaseline<'_>,
    cand: &DeltaResult,
) -> Result<WeaponSetItemDelta> {
    let md = |key: &str| -> Result<MetricDelta> {
        let b = base
            .require_f64(keys, key)
            .with_context(|| format!("missing verified baseline key '{key}'"))?;
        let c = keys
            .require_delta_f64(cand, key)
            .with_context(|| format!("missing verified candidate key '{key}'"))?;
        Ok(MetricDelta::compute(b, c))
    };

    let md_fallback = |primary: &str, fallback: &str| -> Result<MetricDelta> {
        let b = base
            .require_f64_with_fallback(keys, primary, fallback)
            .with_context(|| format!("missing verified baseline key '{primary}'/'{fallback}'"))?;
        let c = keys
            .require_delta_f64_with_fallback(cand, primary, fallback)
            .with_context(|| format!("missing verified candidate key '{primary}'/'{fallback}'"))?;
        Ok(MetricDelta::compute(b, c))
    };

    let md_dps = |key: &str| -> Result<MetricDelta> {
        let b = base
            .optional_f64(keys, key)
            .with_context(|| format!("unverified baseline DPS key '{key}'"))?
            .unwrap_or(0.0);
        let c = keys
            .optional_delta_f64(cand, key)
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
    for (label, val, req) in [
        ("Str", &str_val, &req_str),
        ("Dex", &dex_val, &req_dex),
        ("Int", &int_val, &req_int),
    ] {
        if val.candidate + 1e-6 < req.candidate {
            deficits_after.push(format!(
                "{label} {:.0} < Req{label} {:.0} (short {:.0})",
                val.candidate,
                req.candidate,
                req.candidate - val.candidate
            ));
        }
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
        weapon_set: meta.weapon_set,
        main_socket_group: meta.main_socket_group,
        slot: meta.slot,
        replaced_item: meta.replaced_item,
        evaluated_active: meta.evaluated_active,
        warnings: meta.warnings,
        dps,
        max_hits,
        resists,
        attributes,
        spirit,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SlotTarget {
    /// A single slot evaluated across every active weapon set (armor, rings, jewels, charms,
    /// flasks, or an explicit `--slot` override).
    Fixed(String),
    /// Weapon-hand slot mapping validated per weapon set via PoB2's `IsItemValidForSlot`.
    WeaponHand { per_ws: Vec<(u8, String)> },
}

impl SlotTarget {
    fn entries_for_baselines(&self, baselines: &[(u8, usize)]) -> Vec<(usize, String)> {
        match self {
            Self::Fixed(slot) => (0..baselines.len()).map(|i| (i, slot.clone())).collect(),
            Self::WeaponHand { per_ws } => per_ws
                .iter()
                .filter_map(|(ws, slot)| {
                    baselines
                        .iter()
                        .position(|(b_ws, _)| b_ws == ws)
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

impl SlotPlan {
    fn referenced_weapon_sets(&self, active_weapon_sets: &[u8]) -> Vec<u8> {
        let mut needed = Vec::with_capacity(active_weapon_sets.len());
        for target in std::iter::once(&self.primary).chain(self.alternates.iter()) {
            match target {
                SlotTarget::Fixed(_) => return active_weapon_sets.to_vec(),
                SlotTarget::WeaponHand { per_ws } => {
                    for &(ws, _) in per_ws {
                        if active_weapon_sets.contains(&ws) && !needed.contains(&ws) {
                            needed.push(ws);
                        }
                    }
                }
            }
        }
        needed.sort_unstable();
        needed
    }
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
        "Prospero's Coin 1",
        "Prospero's Coin 2",
        "Trinket",
    ];

    for &canon in CANONICAL_SLOTS {
        if canon.eq_ignore_ascii_case(trimmed) {
            return Ok(canon.to_string());
        }
    }

    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("jewel ") {
        let rest_trimmed = rest.trim();
        if rest_trimmed.chars().all(|c| c.is_ascii_digit()) && !rest_trimmed.is_empty() {
            return Ok(format!("Jewel {rest_trimmed}"));
        }
    }
    if let Some((parent_raw, idx_raw)) = lower.rsplit_once(" jewel socket ") {
        let idx_trimmed = idx_raw.trim();
        if !idx_trimmed.is_empty() && idx_trimmed.chars().all(|c| c.is_ascii_digit()) {
            let parent_trimmed = parent_raw.trim();
            if let Some(&canon_parent) = CANONICAL_SLOTS
                .iter()
                .find(|c| c.eq_ignore_ascii_case(parent_trimmed))
            {
                return Ok(format!("{canon_parent} Jewel Socket {idx_trimmed}"));
            }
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
            .filter(|ws| !hand1.iter().any(|(w, _)| w == ws) && !hand2.iter().any(|(w, _)| w == ws))
            .collect();
        if !skipped_ws.is_empty() {
            warnings.push(format!(
                "Skipped weapon set(s) {:?}: {} '{}' is not valid in either hand on those weapon sets.",
                skipped_ws, valid_info.item_type, valid_info.item_name
            ));
        }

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

    if valid_info.item_type == "Charm" {
        let mut charm_slots = valid_info.valid_slots.clone();
        let active_charm_count = if valid_info.active_charm_count > 0 {
            valid_info.active_charm_count as usize
        } else {
            spec.items
                .iter()
                .filter(|it| it.slot.as_deref().is_some_and(is_charm_slot) && it.active)
                .count()
        };
        charm_slots.sort_by(|a, b| {
            let ka = (
                if active_charm_count == 0 {
                    false
                } else {
                    !is_slot_active(spec, a)
                },
                if active_charm_count == 0 {
                    is_slot_occupied(spec, a)
                } else {
                    !is_slot_occupied(spec, a)
                },
                charm_slot_index(a).unwrap_or(usize::MAX),
                a.as_str(),
            );
            let kb = (
                if active_charm_count == 0 {
                    false
                } else {
                    !is_slot_active(spec, b)
                },
                if active_charm_count == 0 {
                    is_slot_occupied(spec, b)
                } else {
                    !is_slot_occupied(spec, b)
                },
                charm_slot_index(b).unwrap_or(usize::MAX),
                b.as_str(),
            );
            ka.cmp(&kb)
        });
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

fn detect_weapon_slot_warnings(
    valid_info: &ValidSlotsResult,
    slot_name: &str,
    ws: u8,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let Some((hand, slot_ws)) = parse_weapon_slot(slot_name) else {
        return warnings;
    };
    if hand != 1 || slot_ws != ws {
        return warnings;
    }
    let eff_two_handed = valid_info.is_two_handed
        && !(valid_info.flag_state.giants_blood
            && matches!(
                valid_info.item_type.as_str(),
                "Two Handed Axe" | "Two Handed Mace" | "Two Handed Sword"
            ))
        && !(valid_info.flag_state.lord_of_the_wilds && valid_info.item_type == "Talisman");
    if valid_info.item_type != "Sceptre" && eff_two_handed {
        return warnings;
    }

    let w2_slot = weapon_set_slot_name(2, ws);
    let Some(w2_info) = valid_info.equipped_weapon2.get(&ws.to_string()) else {
        return warnings;
    };
    let w2_type = w2_info.item_type.as_str();
    let w2_label = if w2_info.base_name.is_empty() {
        w2_type
    } else {
        w2_info.base_name.as_str()
    };

    if valid_info.item_type == "Sceptre" {
        if matches!(w2_type, "Focus" | "Shield" | "Sceptre") {
            warnings.push(format!(
                "PoB2 Tier A delta treats Sceptre in '{slot_name}' as two-handed (`weaponTypeInfo` omits Sceptre) and unequips legal off-hand {w2_type} '{w2_label}' in '{w2_slot}', inflating stat losses; compare the Sceptre in '{w2_slot}' instead."
            ));
        }
        return warnings;
    }

    if !eff_two_handed {
        if w2_type == "Quiver" && valid_info.item_type != "Bow" {
            warnings.push(format!(
                "PoB2 Tier A delta kept incompatible Quiver '{w2_label}' equipped in '{w2_slot}' alongside {} in '{slot_name}' (Quivers require a Bow; deltas include remnant Quiver stats).",
                valid_info.item_type
            ));
        } else if valid_info.item_type == "Wand"
            && !matches!(w2_type, "Focus" | "Shield" | "Sceptre")
        {
            warnings.push(format!(
                "PoB2 Tier A delta kept incompatible off-hand {w2_type} '{w2_label}' equipped in '{w2_slot}' alongside Wand in '{slot_name}' (Wands can only pair with a Focus, Shield, or Sceptre; deltas include remnant off-hand stats)."
            ));
        } else if w2_type == "Wand"
            && !(valid_info.item_type == "Bow" && valid_info.flag_state.arcane_archery)
        {
            warnings.push(format!(
                "PoB2 Tier A delta kept incompatible off-hand Wand '{w2_label}' equipped in '{w2_slot}' alongside {} in '{slot_name}' (off-hand Wands require a Bow with Arcane Archery; deltas include remnant off-hand stats).",
                valid_info.item_type
            ));
        }
    }

    warnings
}

fn extract_item_class_header(raw: &str) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    if !starts_with_ascii_ci(line, "item class:") {
        return None;
    }
    let trimmed = line["item class:".len()..].trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn extract_header_candidates(raw: &str) -> Vec<String> {
    extract_item_header_lines(raw).1
}

fn display_name_from_header(raw: &str) -> String {
    let names = extract_header_candidates(raw);
    match names.len() {
        0 => "Candidate Item".to_string(),
        1 => names[0].clone(),
        _ => format!("{}, {}", names[0], names[1]),
    }
}

fn equipped_item_label_for_slot(spec: &BuildSpec, slot_name: &str) -> Option<String> {
    let item = if let Some(node_id) = parse_jewel_socket_node_id(slot_name) {
        let key = spec.tree.jewels.get(&node_id)?;
        spec.items.iter().find(|it| &it.key == key)?
    } else {
        spec.items
            .iter()
            .find(|it| it.slot.as_deref() == Some(slot_name))?
    };
    Some(display_name_from_header(&item.raw))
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
