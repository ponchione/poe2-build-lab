use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::ggg_build::{
    Build, BuildPassiveEntry, BuildSkillEntry, sanitize_note_preserving_markup,
};

/// Concise live gameplay guidance injected into `.build` notes on companion hot-reload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveBuildNotes {
    pub current_level: u8,
    pub current_milestone: String,
    /// Upcoming passive nodes as `(node_string_id, display_name)` in allocation order.
    #[serde(default)]
    pub next_passives: Vec<(String, String)>,
    /// Active/support gems unlocking around `current_level` as `(gem_game_id, display_name)`.
    #[serde(default)]
    pub unlocked_gems: Vec<(String, String)>,
    /// Concise failing Pass 4 survivability floor summaries (e.g. `"Cold Res 58% < 75%"`).
    #[serde(default)]
    pub survivability_gaps: Vec<String>,
}

fn append_note(existing: Option<String>, addition: &str) -> Option<String> {
    let clean = sanitize_note_preserving_markup(addition);
    if clean.is_empty() {
        return existing;
    }
    match existing {
        Some(prev) if !prev.trim().is_empty() => Some(format!("{}\n{}", prev.trim(), clean)),
        _ => Some(clean),
    }
}

fn first_names(entries: &[(String, String)], separator: &str) -> String {
    let names: Vec<&str> = entries.iter().take(5).map(|(_, n)| n.as_str()).collect();
    names.join(separator)
}

/// Inject concise live next-node, unlocked-gem, and survivability-gap notes into a GGG `.build`.
pub fn apply_live_notes_to_build(build: &mut Build, notes: &LiveBuildNotes) {
    let mut summary_lines = Vec::new();
    summary_lines.push(format!(
        "<b>{{Live Companion}} Lv {} ({})",
        notes.current_level,
        notes.current_milestone.trim()
    ));
    if !notes.next_passives.is_empty() {
        let names = first_names(&notes.next_passives, " -> ");
        summary_lines.push(format!("<b>{{Next Passives:}} {names}"));
    }
    if !notes.unlocked_gems.is_empty() {
        let gems = first_names(&notes.unlocked_gems, ", ");
        summary_lines.push(format!(
            "<b>{{Unlocked Gems (Lv {}):}} {gems}",
            notes.current_level
        ));
    }
    let gaps = &notes.survivability_gaps;
    if !gaps.is_empty() {
        let shown = gaps[..gaps.len().min(4)].join(" | ");
        summary_lines.push(format!("<b>{{Survivability Gaps:}} {shown}"));
    }
    let summary = summary_lines.join("\n");
    build.description = append_note(build.description.take(), &summary);

    if let Some(passives) = build.passives.as_mut()
        && !notes.next_passives.is_empty()
    {
        let rank_by_id: HashMap<&str, usize> = notes
            .next_passives
            .iter()
            .enumerate()
            .map(|(idx, (id, _))| (id.as_str(), idx + 1))
            .collect();
        for entry in passives.iter_mut() {
            if let BuildPassiveEntry::Object(obj) = entry
                && let Some(rank) = rank_by_id.get(obj.id.as_str())
            {
                let badge = format!("<b>{{NEXT PASSIVE #{rank}}} (Lv {})", notes.current_level);
                obj.additional_text = append_note(obj.additional_text.take(), &badge);
            }
        }
    }

    if let Some(skills) = build.skills.as_mut()
        && !notes.unlocked_gems.is_empty()
    {
        let unlocked_map: HashMap<&str, &str> = notes
            .unlocked_gems
            .iter()
            .map(|(id, name)| (id.as_str(), name.as_str()))
            .collect();
        for entry in skills.iter_mut() {
            if let BuildSkillEntry::Object(obj) = entry
                && let Some(name) = unlocked_map.get(obj.id.as_str())
            {
                let badge = format!("<b>{{UNLOCKED LV {}}} {name}", notes.current_level);
                obj.additional_text = append_note(obj.additional_text.take(), &badge);
            }
        }
    }

    if let Some(slots) = build.inventory_slots.as_mut()
        && !gaps.is_empty()
    {
        let shown = gaps[..gaps.len().min(3)].join(" | ");
        let gap_line = format!("<b>{{Survivability Gap:}} {shown}");
        for slot in slots.iter_mut() {
            if matches!(slot.inventory_id.as_str(), "BodyArmour" | "Helm" | "Boots") {
                slot.additional_text = append_note(slot.additional_text.take(), &gap_line);
            }
        }
    }
}
