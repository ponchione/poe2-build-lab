use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::config::utc_now_iso8601;

use super::clipboard_filter::starts_with_ascii_ci;
use super::gem_clipboard::{GemAdviceStatus, GemClipboardReport, UncutGemClipboardReport};
use super::rune_eval::RuneEvalReport;
use super::waystone_eval::{WaystoneEvalReport, WaystoneSeverity};
use super::waystone_parse::normalize_waystone_mod_line;

static INSIGHT_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_insight_id() -> String {
    let seq = INSIGHT_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("insight-{seq:05}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsightSeverity {
    Good,
    Info,
    Caution,
    Danger,
}

impl InsightSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Info => "info",
            Self::Caution => "caution",
            Self::Danger => "danger",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrecursorTabletReport {
    pub name: String,
    pub rarity: String,
    pub tablet_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uses_remaining: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maps_in_range: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_level: Option<u8>,
    #[serde(default)]
    pub corrupted: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub implicit_mods: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub explicit_mods: Vec<String>,
    pub headline: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClipboardInsightPayload {
    Waystone(Box<WaystoneEvalReport>),
    PrecursorTablet(PrecursorTabletReport),
    Gem(Box<GemClipboardReport>),
    UncutGem(UncutGemClipboardReport),
    Socketable(Box<RuneEvalReport>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipboardInsight {
    pub id: String,
    pub timestamp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    pub kind: String,
    pub severity: InsightSeverity,
    pub headline: String,
    pub summary: String,
    pub detail: ClipboardInsightPayload,
}

fn parse_first_num(s: &str) -> Option<u32> {
    let start = s.find(|c: char| c.is_ascii_digit())?;
    s[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse::<u32>()
        .ok()
}

fn detect_tablet_type(name: &str, mods: &[String]) -> String {
    let combined = format!("{} {}", name, mods.join(" ")).to_ascii_lowercase();
    for (needle, label) in [
        ("breach", "Breach"),
        ("ritual", "Ritual"),
        ("delirium", "Delirium"),
        ("expedition", "Expedition"),
        ("overseer", "Overseer"),
        ("irradiated", "Irradiated"),
        ("abyss", "Abyssal"),
    ] {
        if combined.contains(needle) {
            return label.to_string();
        }
    }
    "Precursor".to_string()
}

/// Parse a PoE 2 Precursor Tablet clipboard block into a clean informational summary.
pub fn parse_precursor_tablet(raw: &str) -> PrecursorTabletReport {
    let cleaned = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut rarity = "Normal".to_string();
    let mut header_names: Vec<String> = Vec::new();
    let mut uses_remaining: Option<u32> = None;
    let mut maps_in_range: Option<u32> = None;
    let mut item_level: Option<u8> = None;
    let mut corrupted = false;
    let mut implicit_mods = Vec::new();
    let mut explicit_mods = Vec::new();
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
            if starts_with_ascii_ci(line, "item class:") {
                continue;
            }
            if starts_with_ascii_ci(line, "rarity:") {
                let v = line["rarity:".len()..].trim();
                if !v.is_empty() {
                    rarity = v.to_string();
                }
                continue;
            }
            header_names.push(line.to_string());
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower == "corrupted" {
            corrupted = true;
            continue;
        }
        if lower == "unidentified" || lower == "mirrored" || lower == "split" {
            continue;
        }
        if lower.starts_with("can be used in ")
            || lower.starts_with("tablets are consumed")
            || lower.starts_with("place into ")
            || (line.starts_with('{') && line.ends_with('}'))
        {
            continue;
        }
        if starts_with_ascii_ci(line, "item level:") {
            item_level = parse_first_num(line).and_then(|v| u8::try_from(v).ok());
            continue;
        }
        if lower.contains("uses remaining") {
            uses_remaining = parse_first_num(line).or(uses_remaining);
            continue;
        }
        if lower.contains("maps in range") || lower.contains("maps in radius") {
            maps_in_range = parse_first_num(line).or(maps_in_range);
            if starts_with_ascii_ci(line, "maps in range:")
                || starts_with_ascii_ci(line, "maps in radius:")
            {
                continue;
            }
        }
        let (norm, is_implicit, _) = normalize_waystone_mod_line(line);
        if norm.is_empty() {
            continue;
        }
        if is_implicit {
            implicit_mods.push(norm);
        } else {
            explicit_mods.push(norm);
        }
    }

    let name = match header_names.len() {
        0 => "Precursor Tablet".to_string(),
        1 => header_names[0].clone(),
        _ => format!("{}, {}", header_names[0], header_names[1]),
    };
    let all_mods: Vec<String> = implicit_mods
        .iter()
        .chain(explicit_mods.iter())
        .cloned()
        .collect();
    let tablet_type = detect_tablet_type(&name, &all_mods);
    let uses_str = uses_remaining
        .map(|u| format!(" · {u} uses"))
        .or_else(|| maps_in_range.map(|m| format!(" · {m} maps")))
        .unwrap_or_default();
    let headline = format!("TABLET — {tablet_type}: {name}{uses_str}");
    let summary = if all_mods.is_empty() {
        format!("{rarity} {tablet_type} Precursor Tablet (no explicit modifiers).")
    } else {
        all_mods.join(" · ")
    };

    PrecursorTabletReport {
        name,
        rarity,
        tablet_type,
        uses_remaining,
        maps_in_range,
        item_level,
        corrupted,
        implicit_mods,
        explicit_mods,
        headline,
        summary,
    }
}

pub fn build_waystone_insight(
    slug: Option<String>,
    milestone: Option<String>,
    report: WaystoneEvalReport,
) -> ClipboardInsight {
    let severity = match report.verdict {
        WaystoneSeverity::Safe => InsightSeverity::Good,
        WaystoneSeverity::Caution => InsightSeverity::Caution,
        WaystoneSeverity::Danger => InsightSeverity::Danger,
    };
    let summary = if let Some(first_warn) = report.compound_warnings.first() {
        first_warn.clone()
    } else if let Some(top) = report.flagged_mods.first() {
        format!("{}: {}", top.mod_line, top.explanation)
    } else {
        format!(
            "All {} modifier(s) safe for current defenses.",
            report.waystone.mods.len()
        )
    };
    ClipboardInsight {
        id: next_insight_id(),
        timestamp: utc_now_iso8601(),
        slug,
        milestone,
        kind: "waystone".to_string(),
        severity,
        headline: report.headline.clone(),
        summary,
        detail: ClipboardInsightPayload::Waystone(Box::new(report)),
    }
}

pub fn build_tablet_insight(
    slug: Option<String>,
    milestone: Option<String>,
    report: PrecursorTabletReport,
) -> ClipboardInsight {
    ClipboardInsight {
        id: next_insight_id(),
        timestamp: utc_now_iso8601(),
        slug,
        milestone,
        kind: "precursor_tablet".to_string(),
        severity: InsightSeverity::Info,
        headline: report.headline.clone(),
        summary: report.summary.clone(),
        detail: ClipboardInsightPayload::PrecursorTablet(report),
    }
}

pub fn build_gem_insight(
    slug: Option<String>,
    milestone: Option<String>,
    report: GemClipboardReport,
) -> ClipboardInsight {
    let severity = match report.status {
        GemAdviceStatus::Upgrade | GemAdviceStatus::EquipPlanned | GemAdviceStatus::Alternative => {
            InsightSeverity::Good
        }
        GemAdviceStatus::Matched | GemAdviceStatus::Lower | GemAdviceStatus::OffBuild => {
            InsightSeverity::Info
        }
    };
    ClipboardInsight {
        id: next_insight_id(),
        timestamp: utc_now_iso8601(),
        slug,
        milestone,
        kind: "gem".to_string(),
        severity,
        headline: report.headline.clone(),
        summary: report.summary.clone(),
        detail: ClipboardInsightPayload::Gem(Box::new(report)),
    }
}

pub fn build_uncut_gem_insight(
    slug: Option<String>,
    milestone: Option<String>,
    report: UncutGemClipboardReport,
) -> ClipboardInsight {
    let severity = if !report.recommendations.is_empty() {
        InsightSeverity::Good
    } else {
        InsightSeverity::Info
    };
    ClipboardInsight {
        id: next_insight_id(),
        timestamp: utc_now_iso8601(),
        slug,
        milestone,
        kind: "uncut_gem".to_string(),
        severity,
        headline: report.headline.clone(),
        summary: report.summary.clone(),
        detail: ClipboardInsightPayload::UncutGem(report),
    }
}

pub fn build_socketable_insight(
    slug: Option<String>,
    milestone: Option<String>,
    report: RuneEvalReport,
) -> ClipboardInsight {
    let severity = if !report.warnings.is_empty() {
        InsightSeverity::Caution
    } else if report
        .slot_simulations
        .first()
        .is_some_and(|s| s.score > 0.25)
    {
        InsightSeverity::Good
    } else {
        InsightSeverity::Info
    };
    ClipboardInsight {
        id: next_insight_id(),
        timestamp: utc_now_iso8601(),
        slug,
        milestone,
        kind: "socketable".to_string(),
        severity,
        headline: report.headline.clone(),
        summary: report.summary.clone(),
        detail: ClipboardInsightPayload::Socketable(Box::new(report)),
    }
}
