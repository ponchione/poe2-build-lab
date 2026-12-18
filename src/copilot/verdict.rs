use serde::{Deserialize, Serialize};

use super::{AttributeDeltas, ItemEvalReport, MetricDelta, SpiritDeltas, WeaponSetItemDelta};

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

/// Deterministically classify an [`ItemEvalReport`] into `upgrade`, `sidegrade`, `downgrade`, or
/// `warning` (§6.12).
///
/// Any unparsed/partial mod lines, attribute deficits, negative unreserved Spirit, or PoB2 slot
/// quirk warnings immediately yield [`LootEvalVerdict::Warning`].
pub fn classify_item_eval_verdict(report: &ItemEvalReport) -> LootEvalVerdict {
    if report.has_unparsed_lines
        || !report.unparsed_lines.is_empty()
        || !report.partial_lines.is_empty()
        || !report.warnings.is_empty()
    {
        return LootEvalVerdict::Warning;
    }

    for ws in &report.weapon_sets {
        if attribute_warning_triggered(&ws.attributes)
            || spirit_warning_triggered(&ws.spirit)
            || !ws.warnings.is_empty()
        {
            return LootEvalVerdict::Warning;
        }
    }

    if report.weapon_sets.is_empty() {
        return LootEvalVerdict::Sidegrade;
    }

    const THRESHOLD_PCT: f64 = 0.5;
    let mut any_up = false;
    let mut any_down = false;

    for ws in &report.weapon_sets {
        let dps_pct = effective_ws_dps_pct(ws);
        let phys_pct = metric_pct_value(&ws.max_hits.physical);
        let ehp_pct = metric_pct_value(&ws.max_hits.total_ehp);

        if dps_pct >= THRESHOLD_PCT || phys_pct >= THRESHOLD_PCT || ehp_pct >= THRESHOLD_PCT {
            any_up = true;
        }
        if dps_pct <= -THRESHOLD_PCT || phys_pct <= -THRESHOLD_PCT || ehp_pct <= -THRESHOLD_PCT {
            any_down = true;
        }
    }

    match (any_up, any_down) {
        (true, false) => LootEvalVerdict::Upgrade,
        (false, true) => LootEvalVerdict::Downgrade,
        _ => LootEvalVerdict::Sidegrade,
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

pub(super) fn summarize_headline_pcts(report: &ItemEvalReport) -> (f64, f64, f64) {
    let Some(ws) = report.weapon_sets.first() else {
        return (0.0, 0.0, 0.0);
    };
    (
        effective_ws_dps_pct(ws),
        metric_pct_value(&ws.max_hits.physical),
        metric_pct_value(&ws.max_hits.total_ehp),
    )
}
