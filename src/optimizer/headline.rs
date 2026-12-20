use std::collections::BTreeMap;

use serde::Serialize;

use crate::db::{CoverageOverallStatus, SkillStatSetInfo};
use crate::pob::headline::{ReportDetail, round_to};

use super::sensitivity::RankedStatWeight;
use super::slot_priority::NextUpgrade;
use super::supports::SupportRankMetric;
use super::types::{SensitivityServiceReport, SupportsServiceReport};

/// Maximum support rows emitted in [`SupportsHeadlineReport`].
pub const HEADLINE_SUPPORT_ROWS: usize = 10;
/// Maximum offence and defence stat weights emitted in [`SensitivityHeadlineReport`].
pub const HEADLINE_STAT_WEIGHTS: usize = 5;

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

fn nonzero_delta(v: f64) -> Option<f64> {
    (v.abs() >= 0.05).then(|| round_to(v, 1))
}

/// Compact projection of [`SupportsServiceReport`] returned by MCP `supports` by default.
#[derive(Debug, Clone, Serialize)]
pub struct SupportsHeadlineReport {
    pub detail: ReportDetail,
    pub input: String,
    pub milestone: String,
    pub group_index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replace_gem_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stat_set: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub available_stat_sets: Vec<SkillStatSetInfo>,
    pub weapon_set: u8,
    pub metric: SupportRankMetric,
    pub baseline: SupportsBaseline,
    pub evaluated_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped_errors: Vec<String>,
    pub rankings: Vec<SupportHeadlineRow>,
    #[serde(skip_serializing_if = "is_zero_usize")]
    pub more_rankings: usize,
}

/// Rounded baseline DPS and resource costs for [`SupportsHeadlineReport`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SupportsBaseline {
    pub full_dps: f64,
    pub combined_dps: f64,
    pub spirit_unreserved: f64,
    pub mana_per_sec: f64,
}

/// Compact ranked support row retaining budget failures, conditional flags, and coverage gaps.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SupportHeadlineRow {
    pub rank: usize,
    pub name: String,
    pub gem_id: String,
    pub dps_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dps_delta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spirit: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mana_per_sec: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub life_per_sec: Option<f64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub req: BTreeMap<String, f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fails: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub conditional: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conditional_lines: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<CoverageOverallStatus>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unsupported_lines: Vec<String>,
}

impl SupportsServiceReport {
    pub fn headline(&self) -> SupportsHeadlineReport {
        let rep = &self.report;
        let rankings = rep
            .rankings
            .iter()
            .take(HEADLINE_SUPPORT_ROWS)
            .map(|row| {
                let metric_delta = match rep.metric {
                    SupportRankMetric::CombinedDps => &row.combined_dps,
                    SupportRankMetric::FullDps => &row.full_dps,
                    SupportRankMetric::TotalDps => &row.total_dps,
                    SupportRankMetric::TotalDotDps => &row.total_dot_dps,
                };
                let dps_pct = metric_delta.pct.map(|v| round_to(v, 2));
                let dps_delta = dps_pct.is_none().then(|| round_to(metric_delta.delta, 1));
                let mut req = BTreeMap::new();
                for (key, delta) in [
                    ("str", row.req_str.delta),
                    ("dex", row.req_dex.delta),
                    ("int", row.req_int.delta),
                ] {
                    let rounded = round_to(delta, 0);
                    if rounded != 0.0 {
                        req.insert(key.to_string(), rounded);
                    }
                }
                let mut fails = Vec::new();
                if !row.attributes_met_after {
                    fails.push("attributes".to_string());
                }
                if !row.spirit_non_negative_after {
                    fails.push("spirit".to_string());
                }
                if !row.mana_non_negative_after {
                    fails.push("mana".to_string());
                }
                let coverage = (row.coverage_status != CoverageOverallStatus::Full)
                    .then_some(row.coverage_status);
                SupportHeadlineRow {
                    rank: row.rank,
                    name: row.name.clone(),
                    gem_id: row.gem_id.clone(),
                    dps_pct,
                    dps_delta,
                    spirit: nonzero_delta(row.spirit_cost_delta),
                    mana_per_sec: nonzero_delta(row.mana_per_second_cost.delta),
                    life_per_sec: row
                        .life_per_second_cost
                        .as_ref()
                        .and_then(|d| nonzero_delta(d.delta)),
                    req,
                    fails,
                    conditional: row.conditional_padding,
                    conditional_lines: row.conditional_lines.clone(),
                    coverage,
                    unsupported_lines: row.unsupported_lines.clone(),
                }
            })
            .collect();
        SupportsHeadlineReport {
            detail: ReportDetail::Headline,
            input: self.input.clone(),
            milestone: rep.milestone.clone(),
            group_index: rep.group_index,
            group_label: rep.group_label.clone(),
            replace_gem_index: rep.replace_gem_index,
            stat_set: rep.active_stat_set_label.clone(),
            available_stat_sets: rep.available_stat_sets.clone(),
            weapon_set: rep.weapon_set,
            metric: rep.metric,
            baseline: SupportsBaseline {
                full_dps: round_to(rep.baseline_full_dps, 1),
                combined_dps: round_to(rep.baseline_combined_dps, 1),
                spirit_unreserved: round_to(rep.baseline_spirit_unreserved, 1),
                mana_per_sec: round_to(rep.baseline_mana_per_second_cost, 1),
            },
            evaluated_count: rep.evaluated_count,
            skipped_errors: rep.skipped_errors.clone(),
            rankings,
            more_rankings: rep.rankings.len().saturating_sub(HEADLINE_SUPPORT_ROWS),
        }
    }
}

/// Compact projection of [`SensitivityServiceReport`] returned by MCP `sensitivity` by default.
#[derive(Debug, Clone, Serialize)]
pub struct SensitivityHeadlineReport {
    pub detail: ReportDetail,
    pub input: String,
    pub milestone: String,
    pub weapon_set: u8,
    pub main_socket_group: usize,
    pub use_full_dps: bool,
    pub baseline: SensitivityBaseline,
    pub next_upgrades: Vec<NextUpgrade>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub slot_notes: Vec<SlotNote>,
    pub top_offence: Vec<RankedStatWeight>,
    pub top_defence: Vec<RankedStatWeight>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unparsed_probes: Vec<String>,
}

/// Rounded baseline DPS and defensive stats for [`SensitivityHeadlineReport`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SensitivityBaseline {
    pub dps: f64,
    pub total_ehp: f64,
    pub phys_max_hit: f64,
}

/// Slot note carried into [`SensitivityHeadlineReport`] for empty or locked equipment slots.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SlotNote {
    pub slot: String,
    pub note: String,
}

impl SensitivityServiceReport {
    pub fn headline(&self) -> SensitivityHeadlineReport {
        let rep = &self.report;
        let base_dps = if rep.use_full_dps {
            rep.baseline_full_dps
        } else {
            rep.baseline_combined_dps
        };
        let slot_notes = self
            .slots
            .iter()
            .filter_map(|s| {
                s.note
                    .as_deref()
                    .or((!s.equipped).then_some("empty"))
                    .map(|note| SlotNote {
                        slot: s.slot.clone(),
                        note: note.to_string(),
                    })
            })
            .collect();
        let unparsed_probes = rep
            .probes
            .iter()
            .filter(|p| !p.probe_parsed_cleanly)
            .map(|p| p.probe_id.clone())
            .collect();
        SensitivityHeadlineReport {
            detail: ReportDetail::Headline,
            input: self.input.clone(),
            milestone: rep.milestone.clone(),
            weapon_set: rep.weapon_set,
            main_socket_group: rep.main_socket_group,
            use_full_dps: rep.use_full_dps,
            baseline: SensitivityBaseline {
                dps: round_to(base_dps, 1),
                total_ehp: round_to(rep.baseline_total_ehp, 1),
                phys_max_hit: round_to(rep.baseline_phys_max_hit, 1),
            },
            next_upgrades: self.next_upgrades.clone(),
            slot_notes,
            top_offence: rep
                .top_offence_weights
                .iter()
                .take(HEADLINE_STAT_WEIGHTS)
                .cloned()
                .collect(),
            top_defence: rep
                .top_defence_weights
                .iter()
                .take(HEADLINE_STAT_WEIGHTS)
                .cloned()
                .collect(),
            unparsed_probes,
        }
    }
}
