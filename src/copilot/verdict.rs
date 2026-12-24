use serde::{Deserialize, Serialize};

use super::{
    AttributeDeltas, ItemEvalReport, MetricDelta, SlotItemComparison, SpiritDeltas,
    WeaponSetItemDelta,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LootEvalVerdict {
    Upgrade,
    Sidegrade,
    Downgrade,
    Warning,
}

impl LootEvalVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Upgrade => "upgrade",
            Self::Sidegrade => "sidegrade",
            Self::Downgrade => "downgrade",
            Self::Warning => "warning",
        }
    }
}

const MIN_CHANGE_PCT: f64 = 0.5;
const CLEAR_WIN_RATIO: f64 = 2.0;

/// Percent gained and lost by a swap, each summed over damage, survival, and movement speed and
/// taken from the weapon set where it is largest.
#[derive(Debug, Clone, Copy, Default)]
struct SwapBalance {
    gain: f64,
    loss: f64,
}

impl SwapBalance {
    fn of(sets: &[WeaponSetItemDelta]) -> Self {
        sets.iter().fold(Self::default(), |acc, ws| {
            let pct = HeadlinePcts::of_set(ws);
            let (weaker, stronger) = (pct.phys_max_hit.min(pct.ehp), pct.phys_max_hit.max(pct.ehp));
            let gain = pct.dps.max(0.0) + stronger.max(0.0) + pct.speed.max(0.0);
            let loss = -(pct.dps.min(0.0) + weaker.min(0.0) + pct.speed.min(0.0));
            Self {
                gain: acc.gain.max(gain),
                loss: acc.loss.max(loss),
            }
        })
    }

    fn clearly_better(self) -> bool {
        self.gain >= MIN_CHANGE_PCT && self.gain >= self.loss * CLEAR_WIN_RATIO
    }

    fn clearly_worse(self) -> bool {
        self.loss >= MIN_CHANGE_PCT && self.loss >= self.gain * CLEAR_WIN_RATIO
    }
}

fn weapon_set_blocked(ws: &WeaponSetItemDelta) -> bool {
    attribute_warning_triggered(&ws.attributes)
        || spirit_warning_triggered(&ws.spirit)
        || !ws.warnings.is_empty()
}

/// Deterministically classify an [`ItemEvalReport`] into `upgrade`, `sidegrade`, `downgrade`, or
/// `warning` (§6.12).
///
/// Any unparsed/partial mod lines, attribute deficits, negative unreserved Spirit, or PoB2 slot
/// quirk warnings immediately yield [`LootEvalVerdict::Warning`]. Otherwise a mixed result counts
/// as an upgrade or downgrade when one side is at least twice the other.
pub fn classify_item_eval_verdict(report: &ItemEvalReport) -> LootEvalVerdict {
    if report.has_unparsed_lines
        || !report.unparsed_lines.is_empty()
        || !report.partial_lines.is_empty()
        || !report.warnings.is_empty()
        || report.weapon_sets.iter().any(weapon_set_blocked)
    {
        return LootEvalVerdict::Warning;
    }

    let balance = SwapBalance::of(&report.weapon_sets);
    if balance.clearly_better() {
        LootEvalVerdict::Upgrade
    } else if balance.clearly_worse() {
        LootEvalVerdict::Downgrade
    } else {
        LootEvalVerdict::Sidegrade
    }
}

impl ItemEvalReport {
    /// Reorders the compared slots so the report leads with the one this item helps most, and
    /// drops charm slots the belt lacks and warnings that only concern the other slots.
    pub fn put_best_slot_first(&mut self) {
        let compared = std::mem::take(&mut self.weapon_sets).into_iter().chain(
            std::mem::take(&mut self.alternate_slot_comparisons)
                .into_iter()
                .flat_map(|alt| alt.weapon_sets),
        );
        let mut slots: Vec<SlotItemComparison> = Vec::new();
        for ws in compared {
            match slots.iter_mut().find(|s| s.slot == ws.slot) {
                Some(known) => known.weapon_sets.push(ws),
                None => slots.push(SlotItemComparison {
                    slot: ws.slot.clone(),
                    weapon_sets: vec![ws],
                }),
            }
        }
        let on_belt = |slot: &SlotItemComparison| !slot.weapon_sets.iter().any(|ws| ws.beyond_belt);
        if slots.iter().any(on_belt) {
            slots.retain(on_belt);
        }
        let rank = |slot: &SlotItemComparison| {
            let balance = SwapBalance::of(&slot.weapon_sets);
            (
                slot.weapon_sets.iter().any(weapon_set_blocked),
                balance.loss - balance.gain,
            )
        };
        slots.sort_by(|a, b| {
            let ((blocked_a, cost_a), (blocked_b, cost_b)) = (rank(a), rank(b));
            blocked_a
                .cmp(&blocked_b)
                .then_with(|| cost_a.total_cmp(&cost_b))
        });
        if slots.is_empty() {
            return;
        }
        let best = slots.remove(0);
        let warned_in = |sets: &[WeaponSetItemDelta], warning: &String| {
            sets.iter().any(|ws| ws.warnings.contains(warning))
        };
        self.warnings.retain(|w| {
            warned_in(&best.weapon_sets, w)
                || !slots.iter().any(|other| warned_in(&other.weapon_sets, w))
        });
        self.replaced_item = best
            .weapon_sets
            .first()
            .and_then(|ws| ws.replaced_item.clone());
        self.resolved_slot = best.slot;
        self.weapon_sets = best.weapon_sets;
        self.alternate_slot_comparisons = slots;
    }
}

fn attribute_warning_triggered(attr: &AttributeDeltas) -> bool {
    if attr.requirements_met_after {
        return false;
    }
    if attr.requirements_met_before {
        return true;
    }
    let worsened = |val: &MetricDelta, req: &MetricDelta| -> bool {
        let margin_before = val.base - req.base;
        let margin_after = val.candidate - req.candidate;
        val.candidate + 1e-6 < req.candidate && margin_after + 1e-6 < margin_before
    };
    worsened(&attr.str_val, &attr.req_str)
        || worsened(&attr.dex_val, &attr.req_dex)
        || worsened(&attr.int_val, &attr.req_int)
}

fn spirit_warning_triggered(spirit: &SpiritDeltas) -> bool {
    if !spirit.spirit_deficit_after {
        return false;
    }
    spirit.spirit_unreserved.base >= -1e-6 || spirit.spirit_unreserved.delta < -1e-6
}

fn effective_ws_dps_pct(ws: &WeaponSetItemDelta) -> f64 {
    let metric = if ws.dps.full_dps.base.abs() > 1e-6 || ws.dps.full_dps.candidate.abs() > 1e-6 {
        &ws.dps.full_dps
    } else {
        &ws.dps.combined_dps
    };
    metric_pct_value(metric)
}

fn metric_pct_value(m: &MetricDelta) -> f64 {
    if let Some(p) = m.pct
        && p.is_finite()
    {
        return p;
    }
    if m.delta.is_infinite() {
        return if m.delta.is_sign_positive() {
            100.0
        } else {
            -100.0
        };
    }
    if m.delta > 1e-6 {
        100.0
    } else if m.delta < -1e-6 {
        -100.0
    } else {
        0.0
    }
}

/// Percent changes shown with a verdict, from the first weapon set compared.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct HeadlinePcts {
    pub(super) dps: f64,
    pub(super) phys_max_hit: f64,
    pub(super) ehp: f64,
    pub(super) speed: f64,
}

impl HeadlinePcts {
    fn of_set(ws: &WeaponSetItemDelta) -> Self {
        Self {
            dps: effective_ws_dps_pct(ws),
            phys_max_hit: metric_pct_value(&ws.max_hits.physical),
            ehp: metric_pct_value(&ws.max_hits.total_ehp),
            speed: metric_pct_value(&ws.movement_speed),
        }
    }

    pub(super) fn of(report: &ItemEvalReport) -> Self {
        report
            .weapon_sets
            .first()
            .map(Self::of_set)
            .unwrap_or_default()
    }
}
