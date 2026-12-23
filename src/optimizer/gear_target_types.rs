use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::guardrails::starter_catalog::DbBaseEntry;

use super::objective::ObjectiveMetrics;
use super::slot_priority::round3;

/// The planned build that gear targets aim at.
#[derive(Debug, Clone)]
pub struct GearPlan {
    /// The plan staged at the character's current act. Its weapon and off-hand classes are the
    /// ones to look for, whatever the character holds now.
    pub current: BuildSpec,
    /// The plan at its final milestone, whose items are the long-term goal for each slot.
    pub goal: BuildSpec,
}

/// PoB2-measured change from equipping an item or adding an affix.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GearGain {
    pub dps_gain_pct: f64,
    pub ehp_gain_pct: f64,
    /// Failed audit floors this moves closer to passing: `resist`, `max_hit`, `attributes`,
    /// `spirit`, or `sustain`. Recovery is left out because it passes or fails as a whole, so any
    /// trace of regeneration would look like a complete fix.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fixes: Vec<String>,
    /// `dps_gain_pct + ehp_gain_pct` plus 100 per unit of shortfall closed on those floors.
    pub score: f64,
}

/// A base type to pick up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GearTargetBase {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_type: Option<String>,
    pub req_level: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub implicits: Vec<String>,
}

/// One affix to want on the target base, with the roll range of its best tier at the
/// character's level. Its gain is measured with the slots before it already filled.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GearTargetAffix {
    pub group: String,
    pub mod_id: String,
    pub is_prefix: bool,
    pub lines: Vec<String>,
    #[serde(flatten)]
    pub gain: GearGain,
}

/// A base worth picking up for a slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GearPickup {
    pub name: String,
    pub req_level: u32,
    /// `true` when a magic drop with one good prefix and suffix is worth it too, not only a rare.
    pub magic: bool,
}

/// The planned item for a slot at the plan's final milestone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GearGoal {
    pub milestone: String,
    pub level: u8,
    pub raw: String,
}

/// What to look for in one equipment slot, chosen as part of a set without regard to the base worn
/// there now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GearTarget {
    pub slot: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worn: Option<GearTargetBase>,
    pub item_type: String,
    pub base: GearTargetBase,
    /// `true` when no base of this type measures better than another, so only affixes matter.
    pub any_base: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_bases: Vec<GearTargetBase>,
    /// Up to three prefixes and three suffixes, most valuable first.
    pub affixes: Vec<GearTargetAffix>,
    /// How many of the leading affixes `drop` carries: the affix count of the milestone's
    /// starter-gear template.
    pub drop_affix_count: usize,
    /// A realistic drop (the target base with `drop_affix_count` affixes at average rolls)
    /// measured against the item worn now, with the upgrades before it in the list already equipped,
    /// or against an empty off-hand when the worn one can't stay beside the new main hand.
    pub drop: GearGain,
    /// `false` when the item worn beats `drop`. A main hand of a class the character must switch to
    /// is an upgrade even when it measures worse at first.
    pub upgrade: bool,
    /// Bases on which a drop with these affixes beats the item worn now by at least half as much as
    /// the best one does, best first, including those usable within a few levels. Empty when the
    /// worn item beats anything that drops yet.
    pub pickups: Vec<GearPickup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<GearGoal>,
}

impl GearGain {
    /// The change from `before` to `after`. DPS counts only when the build has a skill to measure.
    pub(super) fn between(
        before: &ObjectiveMetrics,
        after: &ObjectiveMetrics,
        has_skill: bool,
    ) -> Self {
        let pct = |b: f64, a: f64| {
            if b.abs() > 1e-9 {
                round3((a - b) / b * 100.0)
            } else {
                0.0
            }
        };
        let dps_gain_pct = if has_skill {
            pct(before.boss_full_dps, after.boss_full_dps)
        } else {
            0.0
        };
        let ehp_gain_pct = pct(before.total_ehp, after.total_ehp);
        let shortfall =
            |m: &ObjectiveMetrics| m.resist_deficit + m.max_hit_deficit + m.resource_deficit;
        let closed = shortfall(before) - shortfall(after);
        let fixes = before
            .barrier_term_changes(after)
            .into_iter()
            .filter(|(term, change)| *change < 0.0 && term != "clear" && term != "recovery")
            .map(|(term, _)| {
                if term != "resource" {
                    term
                } else if after.attribute_shortfall() < before.attribute_shortfall() {
                    "attributes".to_string()
                } else if before.spirit_unreserved < 0.0 {
                    "spirit".to_string()
                } else {
                    "sustain".to_string()
                }
            })
            .collect();
        Self {
            dps_gain_pct,
            ehp_gain_pct,
            fixes,
            score: round3(dps_gain_pct + ehp_gain_pct + closed * 100.0),
        }
    }
}

impl From<&DbBaseEntry> for GearTargetBase {
    fn from(base: &DbBaseEntry) -> Self {
        Self {
            name: base.name.clone(),
            sub_type: base.sub_type.clone(),
            req_level: base.req_level,
            implicits: base.implicit_lines.clone(),
        }
    }
}

impl GearGoal {
    pub(super) fn for_slot(goal: &BuildSpec, slot: &str) -> Option<Self> {
        let item = goal
            .items
            .iter()
            .find(|it| it.slot.as_deref() == Some(slot) && !it.raw.trim().is_empty())?;
        Some(Self {
            milestone: goal.meta.milestone.clone(),
            level: goal.character.level,
            raw: item.raw.clone(),
        })
    }
}
