use crate::buildspec::milestone_display_label;
use crate::copilot::{
    DEFAULT_HUD_DURATION_MS, DeathLogEntry, FloorRelevance, HudChime, HudToastKind,
    HudToastMessage, HudTone, ImplicatedFloor, ItemEvalReport, LootEvalRecord, LootEvalVerdict,
};

use super::companion::CompanionZone;
use super::companion_death::format_companion_death_source;

const ZONE_HUD_DURATION_MS: u32 = 4200;

fn fmt_signed_pct(val: f64) -> String {
    if !val.is_finite() {
        return "—".to_string();
    }
    if val >= 0.0 {
        format!("+{val:.1}%")
    } else {
        format!("{val:.1}%")
    }
}

fn baseline_label_for_report(report: &ItemEvalReport) -> String {
    let source = report
        .baseline_source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if report.build_input.trim_end().ends_with("live.toml") {
                "live"
            } else {
                "planned"
            }
        });
    match report
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(ms) => format!("{source} · {ms}"),
        None => source.to_string(),
    }
}

/// Format a rich HUD card for a live `Ctrl+C` loot evaluation verdict.
pub fn build_loot_eval_hud_toast(
    record: &LootEvalRecord,
    report: &ItemEvalReport,
) -> HudToastMessage {
    let (verdict_label, tone, chime) = match record.verdict {
        LootEvalVerdict::Upgrade => ("UPGRADE", HudTone::Good, Some(HudChime::Upgrade)),
        LootEvalVerdict::Sidegrade => ("SIDEGRADE", HudTone::Info, None),
        LootEvalVerdict::Downgrade => ("DOWNGRADE", HudTone::Bad, Some(HudChime::Downgrade)),
        LootEvalVerdict::Warning => ("WARNING", HudTone::Warn, Some(HudChime::Warning)),
    };
    let item_label = if !record.item_name.trim().is_empty() {
        record.item_name.trim()
    } else if !record.base_type.trim().is_empty() {
        record.base_type.trim()
    } else {
        "Evaluated Item"
    };
    let replaced = report
        .replaced_item
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Empty Slot");
    let baseline = baseline_label_for_report(report);
    let slot = if !report.resolved_slot.trim().is_empty() {
        report.resolved_slot.trim()
    } else {
        record.slot.trim()
    };

    let mut metrics = vec![format!(
        "DPS {} · Phys Max Hit {} · EHP {}",
        fmt_signed_pct(record.dps_delta_pct),
        fmt_signed_pct(record.phys_max_hit_delta_pct),
        fmt_signed_pct(record.ehp_delta_pct)
    )];

    let mut warnings: Vec<String> = Vec::new();
    let mut push_warn = |w: String| {
        let trimmed = w.trim();
        if !trimmed.is_empty()
            && warnings.len() < 4
            && !warnings.iter().any(|existing| existing == trimmed)
        {
            warnings.push(trimmed.to_string());
        }
    };

    for w in &report.warnings {
        push_warn(w.clone());
    }
    if !report.unparsed_lines.is_empty() {
        push_warn(format!(
            "{} unparsed mod line(s) — verify manually",
            report.unparsed_lines.len()
        ));
    }
    if !report.partial_lines.is_empty() {
        push_warn(format!(
            "{} partial mod line(s)",
            report.partial_lines.len()
        ));
    }

    if let Some(ws) = report.weapon_sets.first() {
        let mut res_parts = Vec::new();
        for (name, delta) in [
            ("Fire", ws.resists.fire.delta),
            ("Cold", ws.resists.cold.delta),
            ("Light", ws.resists.lightning.delta),
            ("Chaos", ws.resists.chaos.delta),
        ] {
            if delta.is_finite() && delta.abs() >= 1.0 {
                res_parts.push(format!("{name} {delta:+.0}%"));
            }
        }
        if !res_parts.is_empty() {
            metrics.push(format!("Res: {}", res_parts.join(" · ")));
        }
        if !ws.attributes.requirements_met_after {
            if !ws.attributes.deficits_after.is_empty() {
                push_warn(format!(
                    "Attribute deficit: {}",
                    ws.attributes.deficits_after.join(", ")
                ));
            } else {
                push_warn("Attribute requirement not met after equip".to_string());
            }
        }
        if ws.spirit.spirit_deficit_after {
            push_warn("Spirit deficit after equip".to_string());
        }
        for (name, oc) in [
            ("Fire", &ws.resists.fire_overcap),
            ("Cold", &ws.resists.cold_overcap),
            ("Lightning", &ws.resists.lightning_overcap),
        ] {
            if oc.candidate < -0.5 && oc.delta < -0.5 {
                push_warn(format!("{name} Res drops below cap"));
            }
        }
        for w in &ws.warnings {
            push_warn(w.clone());
        }
    }

    HudToastMessage {
        kind: HudToastKind::LootEval,
        tone,
        title: format!("{verdict_label}: {item_label}"),
        subtitle: Some(format!("{slot} · vs. {replaced} ({baseline})")),
        metrics,
        warnings,
        duration_ms: DEFAULT_HUD_DURATION_MS,
        chime,
    }
}

fn lowest_failing_floor(floors: &[ImplicatedFloor]) -> Option<&ImplicatedFloor> {
    floors
        .iter()
        .filter(|f| f.floor_passed == Some(false))
        .min_by(|a, b| {
            let ratio = |f: &ImplicatedFloor| -> f64 {
                match (f.current_value, f.floor_value) {
                    (Some(cur), Some(req)) if req.abs() > 1e-6 => cur / req,
                    (Some(cur), _) => cur,
                    _ => f64::INFINITY,
                }
            };
            let rel_rank = |r: FloorRelevance| match r {
                FloorRelevance::Primary => 0u8,
                FloorRelevance::Secondary => 1u8,
            };
            ratio(a)
                .total_cmp(&ratio(b))
                .then_with(|| rel_rank(a.relevance).cmp(&rel_rank(b.relevance)))
        })
}

/// Format a death HUD card highlighting the area and lowest failing Pass 4 defensive floor.
pub fn build_death_hud_toast(
    character_name: &str,
    zone: Option<&CompanionZone>,
    entry: Option<&DeathLogEntry>,
) -> HudToastMessage {
    let area = format_companion_death_source(zone, character_name);
    let mut metrics = Vec::new();
    let mut warnings = Vec::new();

    if let Some(e) = entry {
        let failing_count = e
            .implicated_floors
            .iter()
            .filter(|f| f.floor_passed == Some(false))
            .count();
        if let Some(lowest) = lowest_failing_floor(&e.implicated_floors) {
            let detail = match lowest.current_summary.as_deref() {
                Some(cur) if !cur.trim().is_empty() => {
                    format!("{cur} (floor {})", lowest.floor_requirement)
                }
                _ => lowest.floor_requirement.clone(),
            };
            metrics.push(format!("Lowest Floor: {} — {detail}", lowest.layer));
            if failing_count > 1 {
                metrics.push(format!(
                    "+{} other Pass 4 defensive floor(s) failing",
                    failing_count - 1
                ));
            }
        } else {
            metrics.push("All Pass 4 defensive floors currently met".to_string());
        }
        let rec = e.recommendation.trim();
        if !rec.is_empty() {
            warnings.push(rec.to_string());
        }
    } else {
        warnings.push("Open Co-Pilot to log & tag this death".to_string());
    }

    HudToastMessage {
        kind: HudToastKind::Death,
        tone: HudTone::Bad,
        title: if entry.is_some() {
            "Death Logged".to_string()
        } else {
            "Player Slain".to_string()
        },
        subtitle: Some(area),
        metrics,
        warnings,
        duration_ms: DEFAULT_HUD_DURATION_MS,
        chime: Some(HudChime::Warning),
    }
}

fn is_town_or_hideout(area_id: &str, area_name: Option<&str>) -> bool {
    let id_l = area_id.trim().to_ascii_lowercase();
    let name_l = area_name.unwrap_or("").trim().to_ascii_lowercase();
    [
        "hideout",
        "town",
        "encampment",
        "caravan",
        "refuge",
        "login",
        "characterselect",
        "worldmap",
    ]
    .iter()
    .any(|tok| id_l.contains(tok) || name_l.contains(tok))
}

fn is_notable_area(area_id: &str, area_name: Option<&str>) -> bool {
    let id_l = area_id.trim().to_ascii_lowercase();
    let name_l = area_name.unwrap_or("").trim().to_ascii_lowercase();
    [
        "map",
        "boss",
        "trial",
        "sanctum",
        "pinnacle",
        "citadel",
        "sekhema",
        "chaos",
        "manor",
        "endgame",
        "atlas",
        "dreadnought",
        "vaalfactory",
        "ziggurat",
    ]
    .iter()
    .any(|tok| id_l.contains(tok) || name_l.contains(tok))
}

/// Build an optional subtle zone banner when crossing milestones or entering notable zones.
pub fn build_zone_hud_toast(
    prev: Option<&CompanionZone>,
    zone: &CompanionZone,
    allow_same_area_refresh: bool,
) -> Option<HudToastMessage> {
    let milestone = zone.inferred_milestone.as_deref()?;
    if zone.is_town || is_town_or_hideout(&zone.area_id, zone.area_name.as_deref()) {
        return None;
    }
    let prev_milestone = prev.and_then(|z| z.inferred_milestone.as_deref());
    let milestone_changed = prev_milestone != Some(milestone);
    let level_advanced = prev.is_some_and(|z| zone.area_level > z.area_level);
    let notable = is_notable_area(&zone.area_id, zone.area_name.as_deref());
    if !milestone_changed && !level_advanced && !notable && !allow_same_area_refresh {
        return None;
    }
    let title = zone
        .area_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(zone.area_id.as_str())
        .to_string();
    let ms_label = milestone_display_label(milestone);
    let subtitle = if milestone_changed {
        format!("Area Lv {} · Entered {ms_label}", zone.area_level)
    } else {
        format!("Area Lv {} · {ms_label}", zone.area_level)
    };
    Some(HudToastMessage {
        kind: HudToastKind::ZoneQuest,
        tone: HudTone::Info,
        title,
        subtitle: Some(subtitle),
        metrics: Vec::new(),
        warnings: Vec::new(),
        duration_ms: ZONE_HUD_DURATION_MS,
        chime: milestone_changed.then_some(HudChime::Quest),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::copilot::{DeathDamageKind, DeathDamageType};

    #[test]
    fn death_and_zone_hud_toast_formatters_select_lowest_floor_and_filter_towns() {
        let zone = CompanionZone {
            timestamp: "2026/12/19 16:00:00".to_string(),
            area_id: "G2_3".to_string(),
            area_name: Some("Vastiri Outskirts".to_string()),
            area_level: 28,
            inferred_milestone: Some("act2".to_string()),
            act: Some(2),
            zone_tag: None,
            is_town: false,
            loading_duration_ms: None,
        };
        let entry = DeathLogEntry {
            schema_version: 1,
            id: Some("death-1".to_string()),
            timestamp_utc: "2026-12-19T16:00:00Z".to_string(),
            build_slug: "sorc".to_string(),
            build_input: "builds/sorc/live.toml".to_string(),
            profile: "balanced".to_string(),
            milestone: "act2".to_string(),
            baseline_source: Some("live".to_string()),
            baseline_level: Some(28),
            damage_type: DeathDamageType::Unknown,
            kind: DeathDamageKind::Hit,
            source: "Vastiri Outskirts (Lv 28)".to_string(),
            area_mods: Vec::new(),
            notes: None,
            auto_logged: true,
            screenshot_file: None,
            implicated_floors: vec![
                ImplicatedFloor {
                    floor_key: "phys_max_hit".to_string(),
                    layer: "Physical Max Hit".to_string(),
                    relevance: FloorRelevance::Primary,
                    floor_requirement: ">= 5000".to_string(),
                    floor_value: Some(5000.0),
                    current_value: Some(4200.0),
                    current_summary: Some("4.2k".to_string()),
                    floor_passed: Some(false),
                    finding_codes: Vec::new(),
                    rationale: "low".to_string(),
                },
                ImplicatedFloor {
                    floor_key: "elem_max_hit".to_string(),
                    layer: "Elemental Max Hit".to_string(),
                    relevance: FloorRelevance::Primary,
                    floor_requirement: ">= 10000".to_string(),
                    floor_value: Some(10000.0),
                    current_value: Some(3000.0),
                    current_summary: Some("3.0k".to_string()),
                    floor_passed: Some(false),
                    finding_codes: Vec::new(),
                    rationale: "very low".to_string(),
                },
            ],
            area_mod_factors: Vec::new(),
            audit_source: "live".to_string(),
            recommendation: "Cap lightning resist".to_string(),
        };

        let death_toast = build_death_hud_toast("SorcRunner", Some(&zone), Some(&entry));
        assert_eq!(death_toast.kind, HudToastKind::Death);
        assert_eq!(death_toast.tone, HudTone::Bad);
        assert_eq!(death_toast.chime, Some(HudChime::Warning));
        assert!(death_toast.metrics[0].contains("Elemental Max Hit"));
        assert!(death_toast.metrics[1].contains("+1 other"));
        assert_eq!(death_toast.warnings, vec!["Cap lightning resist"]);

        let hideout = CompanionZone {
            area_id: "HideoutSmall".to_string(),
            area_name: Some("Dreadnought Hideout".to_string()),
            inferred_milestone: None,
            ..zone.clone()
        };
        assert!(build_zone_hud_toast(None, &hideout, false).is_none());

        let act1 = CompanionZone {
            area_id: "G1_3".to_string(),
            area_name: Some("Clearfell".to_string()),
            area_level: 3,
            inferred_milestone: Some("act1".to_string()),
            ..zone.clone()
        };
        let cross_toast = build_zone_hud_toast(Some(&act1), &zone, false).expect("milestone cross");
        assert_eq!(cross_toast.kind, HudToastKind::ZoneQuest);
        assert_eq!(cross_toast.chime, Some(HudChime::Quest));
        assert_eq!(cross_toast.title, "Vastiri Outskirts");
        assert!(cross_toast.subtitle.as_deref().unwrap().contains("Act 2"));
    }
}
