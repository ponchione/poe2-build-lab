use crate::copilot::{
    ClipboardInsight, ClipboardInsightPayload, DEFAULT_HUD_DURATION_MS, HudChime, HudToastKind,
    HudToastMessage, HudTone, InsightSeverity, QuestZoneAlert,
};

const QUEST_HUD_DURATION_MS: u32 = 6500;
const EQUIP_HUD_DURATION_MS: u32 = 4200;

/// Format a HUD toast card for a smart clipboard insight (Waystone, Gem, Uncut Gem, Socketable, Tablet).
pub fn build_clipboard_insight_hud_toast(insight: &ClipboardInsight) -> HudToastMessage {
    let (tone, chime) = match insight.severity {
        InsightSeverity::Danger => (HudTone::Bad, Some(HudChime::Warning)),
        InsightSeverity::Caution => (HudTone::Warn, Some(HudChime::Warning)),
        InsightSeverity::Good => (HudTone::Good, Some(HudChime::Upgrade)),
        InsightSeverity::Info => (HudTone::Info, None),
    };
    let kind = match &insight.detail {
        ClipboardInsightPayload::Waystone(_) => HudToastKind::Waystone,
        _ => HudToastKind::Info,
    };

    let mut metrics = Vec::new();
    let mut warnings = Vec::new();
    let summary = insight.summary.trim();
    if !summary.is_empty() {
        metrics.push(summary.to_string());
    }

    match &insight.detail {
        ClipboardInsightPayload::Waystone(ws) => {
            for flag in ws.flagged_mods.iter().take(3) {
                let text = format!("{}: {}", flag.category, flag.explanation);
                if matches!(
                    insight.severity,
                    InsightSeverity::Danger | InsightSeverity::Caution
                ) {
                    warnings.push(text);
                } else {
                    metrics.push(text);
                }
            }
        }
        ClipboardInsightPayload::UncutGem(uncut) => {
            if let Some(top) = uncut.recommendations.first() {
                metrics.push(format!("Cut/Upgrade: {} — {}", top.gem_name, top.reason));
            }
        }
        ClipboardInsightPayload::Socketable(rune) => {
            if let Some(best) = rune.best_slot.as_deref() {
                metrics.push(format!("Best Slot: {best}"));
            }
        }
        ClipboardInsightPayload::Gem(_) | ClipboardInsightPayload::PrecursorTablet(_) => {}
    }

    HudToastMessage {
        kind,
        tone,
        title: insight.headline.clone(),
        subtitle: Some(insight.kind.replace('_', " ")),
        metrics,
        warnings,
        duration_ms: DEFAULT_HUD_DURATION_MS,
        chime,
    }
}

/// Format a HUD quest reminder card when entering a campaign zone with unclaimed permanent rewards.
pub fn build_quest_zone_hud_toast(alert: &QuestZoneAlert) -> HudToastMessage {
    let mut metrics: Vec<String> = alert
        .rewards
        .iter()
        .take(3)
        .map(|r| format!("{} — {}", r.entry.info, r.entry.summary_label()))
        .collect();
    if let Some(hint) = alert
        .dialogue_hint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        metrics.push(hint.to_string());
    }
    HudToastMessage {
        kind: HudToastKind::ZoneQuest,
        tone: HudTone::Warn,
        title: format!("Quest Reward: {}", alert.area_name),
        subtitle: Some(format!("Act {} · Unclaimed Permanent Reward", alert.act)),
        metrics,
        warnings: Vec::new(),
        duration_ms: QUEST_HUD_DURATION_MS,
        chime: Some(HudChime::Quest),
    }
}

/// Format a HUD card when Save Worn Gear mode stores a copied item in `live.toml` without judging it.
pub fn build_live_equip_hud_toast(
    item_name: Option<&str>,
    slot: &str,
    replaced: Option<&str>,
) -> HudToastMessage {
    let label = item_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Copied Item");
    let subtitle = match replaced.map(str::trim).filter(|s| !s.is_empty()) {
        Some(prev) => format!("{slot} · replaced {prev}"),
        None => format!("{slot} · was empty"),
    };
    HudToastMessage {
        kind: HudToastKind::Info,
        tone: HudTone::Info,
        title: format!("Saved as worn: {label}"),
        subtitle: Some(subtitle),
        metrics: vec!["Not judged. To judge drops, switch Ctrl+C to Check Loot".to_string()],
        warnings: Vec::new(),
        duration_ms: EQUIP_HUD_DURATION_MS,
        chime: None,
    }
}

/// Format a HUD card when a copied item could not be judged or saved.
pub fn build_item_failed_hud_toast(title: &str, error: &str) -> HudToastMessage {
    HudToastMessage {
        kind: HudToastKind::Info,
        tone: HudTone::Bad,
        title: title.to_string(),
        subtitle: Some(error.to_string()),
        metrics: Vec::new(),
        warnings: Vec::new(),
        duration_ms: EQUIP_HUD_DURATION_MS,
        chime: Some(HudChime::Warning),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::copilot::{
        PrecursorTabletReport, QuestRewardEntry, QuestRewardStatus, build_tablet_insight,
    };

    #[test]
    fn cross_session_hud_formatters_cover_clipboard_insight_quest_zone_and_live_equip() {
        let tablet = build_tablet_insight(
            Some("deadeye".to_string()),
            Some("endgame".to_string()),
            PrecursorTabletReport {
                name: "Breach Precursor Tablet".to_string(),
                rarity: "Magic".to_string(),
                tablet_type: "Breach".to_string(),
                uses_remaining: Some(8),
                maps_in_range: Some(6),
                item_level: Some(80),
                corrupted: false,
                implicit_mods: Vec::new(),
                explicit_mods: Vec::new(),
                headline: "Breach Tablet (8 uses)".to_string(),
                summary: "6 maps in range".to_string(),
            },
        );
        let insight_toast = build_clipboard_insight_hud_toast(&tablet);
        assert_eq!(insight_toast.kind, HudToastKind::Info);
        assert_eq!(insight_toast.title, "Breach Tablet (8 uses)");
        assert!(insight_toast.metrics[0].contains("6 maps"));

        let alert = QuestZoneAlert {
            slug: Some("deadeye".to_string()),
            area_id: "G1_12".to_string(),
            area_name: "Freythorn".to_string(),
            act: 1,
            rewards: vec![QuestRewardStatus {
                entry: QuestRewardEntry {
                    id: "QuestFlagRewardPassiveSpiritDraught1Used".to_string(),
                    index: 3,
                    act: 1,
                    description: "Act 1".to_string(),
                    area: "Freythorn".to_string(),
                    area_ids: vec!["G1_12".to_string()],
                    info: "King in the Mists (Gembloom Skull)".to_string(),
                    stat: Some("+30 to Spirit".to_string()),
                    options: Vec::new(),
                    variant_options: Vec::new(),
                    quest_points: 0,
                    area_level: Some(11),
                    passive_node_id: Some(46213),
                    passive_string_id: Some("QuestFlagRewardPassiveSpiritDraught1Used".to_string()),
                    is_overlay_hint: false,
                    upstream_drift: false,
                },
                claimed: false,
                selected_option: None,
            }],
            dialogue_hint: None,
        };
        let quest_toast = build_quest_zone_hud_toast(&alert);
        assert_eq!(quest_toast.kind, HudToastKind::ZoneQuest);
        assert_eq!(quest_toast.chime, Some(HudChime::Quest));
        assert!(quest_toast.metrics[0].contains("+30 to Spirit"));

        let equip_toast = build_live_equip_hud_toast(
            Some("Heavy Shortbow of Ire"),
            "Weapon 1",
            Some("Crude Bow"),
        );
        assert_eq!(equip_toast.tone, HudTone::Info);
        assert_eq!(
            equip_toast.chime, None,
            "saving worn gear must not sound like a loot verdict"
        );
        assert!(equip_toast.metrics[0].contains("Not judged"));
        assert!(
            equip_toast
                .subtitle
                .as_deref()
                .unwrap()
                .contains("Crude Bow")
        );
    }
}
