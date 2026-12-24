use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::guardrails::json_f64;

/// Numeric delta between baseline equipped gear and the candidate item.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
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
        let (delta, pct) = match (base.is_infinite(), candidate.is_infinite()) {
            (true, true) if base.is_sign_positive() == candidate.is_sign_positive() => {
                (0.0, Some(0.0))
            }
            (_, true) => (
                if candidate.is_sign_positive() {
                    f64::INFINITY
                } else {
                    f64::NEG_INFINITY
                },
                None,
            ),
            (true, false) => (
                if base.is_sign_positive() {
                    f64::NEG_INFINITY
                } else {
                    f64::INFINITY
                },
                None,
            ),
            (false, false) => {
                let diff = candidate - base;
                let pct = if base.abs() > 1e-9 {
                    Some((diff / base.abs()) * 100.0)
                } else if diff.abs() <= 1e-9 {
                    Some(0.0)
                } else {
                    None
                };
                (diff, pct)
            }
        };
        Self {
            base,
            candidate,
            delta,
            pct,
        }
    }
}

pub(crate) fn build_metric_delta_groups(
    mut md_dps: impl FnMut(&str) -> Result<MetricDelta>,
    mut md: impl FnMut(&str) -> Result<MetricDelta>,
) -> Result<(DpsDeltas, MaxHitDeltas, ResistDeltas, SpiritDeltas)> {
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
    let spirit_unreserved = md("SpiritUnreserved")?;
    let spirit_deficit_after = spirit_unreserved.candidate < -1e-6;
    let spirit = SpiritDeltas {
        spirit: md("Spirit")?,
        spirit_unreserved,
        mana: md("Mana")?,
        mana_unreserved: md("ManaUnreserved")?,
        spirit_deficit_after,
    };
    Ok((dps, max_hits, resists, spirit))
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
}
