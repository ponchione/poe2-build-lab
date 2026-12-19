use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::config::WorkspacePaths;
use crate::db::IndexDb;
use crate::guardrails::{active_weapon_sets_for_spec, primary_skill_group_for_ws};
use crate::pob::{DeltaOverride, PobSupervisor};

use super::clipboard_filter::{extract_item_header_lines, starts_with_ascii_ci};
use super::item_eval::MetricDelta;
use super::item_session::{ITEM_EVAL_DELTA_OPTS, ItemEvalSession};
use super::item_text::display_name_from_header;
pub use super::rune_db::{
    DbRuneRecord, ParsedSocketable, RuneSlotMod, apply_rune_to_item_raw, lookup_rune_in_db,
};
use super::rune_db::{match_rune_slot_mod, resolve_item_augment_info};

/// Parse a PoE 2 `Item Class: Socketable` clipboard block (Rune, Soul Core, Idol, etc.).
pub fn parse_socketable_text(raw: &str) -> ParsedSocketable {
    let cleaned = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut name = String::new();
    let mut level_req: Option<u32> = None;
    let mut raw_effect_lines = Vec::new();
    let mut section_idx = 0usize;

    for raw_line in cleaned.split(['\n', '\r']) {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.len() >= 8 && line.bytes().all(|b| b == b'-') {
            section_idx += 1;
            continue;
        }
        if section_idx == 0 {
            if !starts_with_ascii_ci(line, "item class:")
                && !starts_with_ascii_ci(line, "rarity:")
                && name.is_empty()
            {
                name = line.to_string();
            }
            continue;
        }
        if starts_with_ascii_ci(line, "requires:") && line.to_ascii_lowercase().contains("level") {
            if let Some(pos) = line.to_ascii_lowercase().find("level") {
                let digits: String = line[pos + 5..]
                    .chars()
                    .skip_while(|c| !c.is_ascii_digit())
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                level_req = digits.parse::<u32>().ok().or(level_req);
            }
            continue;
        }
        if starts_with_ascii_ci(line, "stack size:")
            || starts_with_ascii_ci(line, "item level:")
            || starts_with_ascii_ci(line, "limited to:")
            || line.to_ascii_lowercase().starts_with("place into ")
            || line.to_ascii_lowercase().starts_with("can be socketed")
            || line.to_ascii_lowercase().starts_with("right click")
        {
            continue;
        }
        raw_effect_lines.push(line.to_string());
    }

    ParsedSocketable {
        name: if name.is_empty() {
            "Unknown Socketable".to_string()
        } else {
            name
        },
        level_req,
        raw_effect_lines,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuneSlotSimulation {
    pub slot: String,
    pub item_name: String,
    pub base_name: String,
    pub augment_category: String,
    pub socket_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_rune: Option<String>,
    pub applied_lines: Vec<String>,
    pub dps_delta: MetricDelta,
    pub ehp_delta: MetricDelta,
    pub phys_max_hit_delta: MetricDelta,
    pub fire_res_delta: f64,
    pub cold_res_delta: f64,
    pub lightning_res_delta: f64,
    pub chaos_res_delta: f64,
    pub spirit_delta: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unparsed_lines: Vec<String>,
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuneEvalReport {
    pub parsed: ParsedSocketable,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_rune: Option<DbRuneRecord>,
    pub weapon_set: u8,
    pub headline: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_slot: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slot_simulations: Vec<RuneSlotSimulation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Look up a copied Rune / Soul Core / Idol in `data/poe2.db` and simulate socketing it into
/// every eligible currently equipped slot via headless `PobSupervisor` Tier A delta.
pub fn evaluate_socketable_with_session(
    paths: &WorkspacePaths,
    db: &IndexDb,
    sup: &mut PobSupervisor,
    session: &mut ItemEvalSession,
    build_input: &str,
    milestone: Option<&str>,
    raw_text: &str,
) -> Result<RuneEvalReport> {
    let parsed = parse_socketable_text(raw_text);
    let db_rune = lookup_rune_in_db(db, &parsed.name);

    session.prepare_build(paths, sup, build_input, milestone)?;
    let ws = active_weapon_sets_for_spec(&session.cached_build().spec)
        .into_iter()
        .next()
        .unwrap_or(1);
    let group = primary_skill_group_for_ws(&session.cached_build().spec, ws);
    session.ensure_baseline(sup, ws, group)?;

    let Some(rune) = db_rune.clone() else {
        return Ok(RuneEvalReport {
            headline: format!("UNKNOWN SOCKETABLE — {}", parsed.name),
            summary: format!(
                "{} was not found in data/poe2.db ModRunes table.",
                parsed.name
            ),
            parsed,
            db_rune: None,
            weapon_set: ws,
            best_slot: None,
            slot_simulations: Vec::new(),
            warnings: vec!["Socketable not found in PoB2 ModRunes index".to_string()],
        });
    };

    let mut warnings = Vec::new();
    if !rune.coverage_verified {
        warnings.push(format!(
            "{} has {} partial / {} unparsed PoB2 coverage lines — verify deltas carefully",
            rune.name, rune.cov_partial, rune.cov_none
        ));
    }

    let items = session.cached_build().spec.items.clone();
    let mut candidates = Vec::new();
    let mut overrides = Vec::new();

    for item in &items {
        let Some(slot) = item
            .slot
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !slot_belongs_to_weapon_set(slot, ws) {
            continue;
        }
        let Some(info) = resolve_item_augment_info(db, &item.raw) else {
            continue;
        };
        let Some(slot_mod) = match_rune_slot_mod(&rune, &info) else {
            continue;
        };
        let (rarity, _) = extract_item_header_lines(&item.raw);
        let is_unique = rarity.as_deref() == Some("unique");
        let is_corrupted = item.raw.lines().any(|l| {
            let t = l.trim();
            t.eq_ignore_ascii_case("corrupted") || t.eq_ignore_ascii_case("sanctified")
        });
        if is_unique && !slot_mod.can_socket_in_unique_items {
            continue;
        }
        if is_corrupted && !slot_mod.can_socket_in_corrupted_sanctified {
            continue;
        }

        let (mutated_raw, socket_mode, replaced_rune) =
            apply_rune_to_item_raw(&item.raw, &rune.name, &slot_mod.lines);
        overrides.push(DeltaOverride {
            rep_slot_name: Some(slot.to_string()),
            rep_item_raw: Some(mutated_raw),
            weapon_set: Some(ws),
            main_socket_group: Some(group),
            ..Default::default()
        });
        candidates.push((
            slot.to_string(),
            display_name_from_header(&item.raw),
            info.base_name,
            slot_mod.slot_category.clone(),
            socket_mode,
            replaced_rune,
            slot_mod.lines.clone(),
        ));
    }

    if candidates.is_empty() {
        let supported: Vec<&str> = rune.slots.keys().map(String::as_str).collect();
        return Ok(RuneEvalReport {
            headline: format!("NO ELIGIBLE SLOTS — {}", rune.name),
            summary: format!(
                "{} applies to [{}]; no matching equipped gear found on WS {ws}.",
                rune.name,
                supported.join(", ")
            ),
            parsed,
            db_rune: Some(rune),
            weapon_set: ws,
            best_slot: None,
            slot_simulations: Vec::new(),
            warnings,
        });
    }

    let base_eval = session
        .cached_build()
        .baselines
        .get(&(ws, group))
        .cloned()
        .context("missing baseline eval for rune simulation")?;
    let batch = sup
        .delta_with_options(&overrides, &ITEM_EVAL_DELTA_OPTS)
        .context("failed to run headless PoB2 Tier A delta batch for socketable simulation")?;

    let base_full = base_eval.get_f64("FullDPS").unwrap_or(0.0);
    let use_full = base_full.abs() > 1e-6;
    let base_dps = if use_full {
        base_full
    } else {
        base_eval.get_f64("CombinedDPS").unwrap_or(0.0)
    };
    let base_ehp = base_eval.get_f64("TotalEHP").unwrap_or(0.0);
    let base_phys = base_eval.get_f64("PhysicalMaximumHitTaken").unwrap_or(0.0);
    let base_f = base_eval.get_f64("FireResist").unwrap_or(0.0);
    let base_c = base_eval.get_f64("ColdResist").unwrap_or(0.0);
    let base_l = base_eval.get_f64("LightningResist").unwrap_or(0.0);
    let base_ch = base_eval.get_f64("ChaosResist").unwrap_or(0.0);
    let base_sp = base_eval.get_f64("SpiritUnreserved").unwrap_or(0.0);

    let mut sims = Vec::with_capacity(candidates.len());
    for ((slot, item_name, base_name, category, socket_mode, replaced_rune, applied_lines), res) in
        candidates.into_iter().zip(batch)
    {
        let cand_dps = if use_full {
            res.get_f64("FullDPS").unwrap_or(base_dps)
        } else {
            res.get_f64("CombinedDPS").unwrap_or(base_dps)
        };
        let dps_delta = MetricDelta::compute(base_dps, cand_dps);
        let ehp_delta = MetricDelta::compute(base_ehp, res.get_f64("TotalEHP").unwrap_or(base_ehp));
        let phys_max_hit_delta = MetricDelta::compute(
            base_phys,
            res.get_f64("PhysicalMaximumHitTaken").unwrap_or(base_phys),
        );
        let fire_res_delta = res.get_f64("FireResist").unwrap_or(base_f) - base_f;
        let cold_res_delta = res.get_f64("ColdResist").unwrap_or(base_c) - base_c;
        let lightning_res_delta = res.get_f64("LightningResist").unwrap_or(base_l) - base_l;
        let chaos_res_delta = res.get_f64("ChaosResist").unwrap_or(base_ch) - base_ch;
        let spirit_delta = res.get_f64("SpiritUnreserved").unwrap_or(base_sp) - base_sp;

        let mut unparsed_lines = Vec::new();
        if let Some(cov) = res.rep_item_coverage {
            unparsed_lines.extend(cov.unparsed_lines);
            for p in cov.partial_lines {
                unparsed_lines.push(format!("{} [partial: {}]", p.line, p.extra));
            }
        }

        let dps_pct = dps_delta.pct.filter(|v| v.is_finite()).unwrap_or(0.0);
        let ehp_pct = ehp_delta.pct.filter(|v| v.is_finite()).unwrap_or(0.0);
        let res_gain = fire_res_delta + cold_res_delta + lightning_res_delta + chaos_res_delta;
        let unparsed_penalty = if unparsed_lines.is_empty() {
            0.0
        } else {
            1000.0
        };
        let score = dps_pct + ehp_pct + (res_gain * 0.25) + (spirit_delta * 0.5) - unparsed_penalty;

        sims.push(RuneSlotSimulation {
            slot,
            item_name,
            base_name,
            augment_category: category,
            socket_mode,
            replaced_rune,
            applied_lines,
            dps_delta,
            ehp_delta,
            phys_max_hit_delta,
            fire_res_delta,
            cold_res_delta,
            lightning_res_delta,
            chaos_res_delta,
            spirit_delta,
            unparsed_lines,
            score,
        });
    }

    sims.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.slot.cmp(&b.slot))
    });

    let best = sims.first();
    let best_slot = best.map(|b| b.slot.clone());
    let (headline, summary) = match best {
        Some(b) => {
            let dps_pct = b.dps_delta.pct.unwrap_or(0.0);
            let ehp_pct = b.ehp_delta.pct.unwrap_or(0.0);
            let res_parts = format_res_deltas(b);
            let mut metrics = Vec::new();
            if dps_pct.abs() >= 0.05 {
                metrics.push(format!("DPS {dps_pct:+.1}%"));
            }
            if ehp_pct.abs() >= 0.05 {
                metrics.push(format!("EHP {ehp_pct:+.1}%"));
            }
            if !res_parts.is_empty() {
                metrics.push(res_parts);
            }
            if b.spirit_delta.abs() >= 0.5 {
                metrics.push(format!("Spirit {:+.0}", b.spirit_delta));
            }
            let detail = if metrics.is_empty() {
                b.applied_lines.join("; ")
            } else {
                metrics.join(" · ")
            };
            (
                format!("{} → Best: {} ({detail})", rune.name, b.slot),
                format!(
                    "Simulated across {} eligible slot(s) via PoB2 ({}).",
                    sims.len(),
                    b.applied_lines.join("; ")
                ),
            )
        }
        None => (
            format!("{} — No slot deltas", rune.name),
            "No eligible equipped slots produced deltas.".to_string(),
        ),
    };

    Ok(RuneEvalReport {
        parsed,
        db_rune: Some(rune),
        weapon_set: ws,
        headline,
        summary,
        best_slot,
        slot_simulations: sims,
        warnings,
    })
}

fn slot_belongs_to_weapon_set(slot: &str, ws: u8) -> bool {
    let lower = slot.to_ascii_lowercase();
    if lower.contains("swap") {
        ws == 2
    } else if lower.contains("set 3") {
        ws == 3
    } else if lower.starts_with("weapon ") {
        ws == 1
    } else {
        true
    }
}

fn format_res_deltas(s: &RuneSlotSimulation) -> String {
    let mut parts = Vec::new();
    for (label, val) in [
        ("Fire", s.fire_res_delta),
        ("Cold", s.cold_res_delta),
        ("Light", s.lightning_res_delta),
        ("Chaos", s.chaos_res_delta),
    ] {
        if val.abs() >= 0.5 {
            parts.push(format!("{label} {val:+.0}%"));
        }
    }
    parts.join(" ")
}
