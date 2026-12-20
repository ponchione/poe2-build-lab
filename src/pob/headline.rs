use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{CoverageReport, OutputScalar, SkillDpsEntry};

pub const HEADLINE_SOURCE_KEYS: &[&str] = &[
    "FullDPS",
    "TotalDPS",
    "CombinedDPS",
    "Life",
    "EnergyShield",
    "Mana",
    "TotalEHP",
    "PhysicalMaximumHitTaken",
    "FireMaximumHitTaken",
    "ColdMaximumHitTaken",
    "LightningMaximumHitTaken",
    "ChaosMaximumHitTaken",
    "FireResist",
    "ColdResist",
    "LightningResist",
    "ChaosResist",
    "SpiritUnreserved",
    "ManaUnreserved",
    "ManaRegenRecovery",
    "ManaRegen",
    "LifeRegenRecovery",
    "LifeRegen",
    "Str",
    "Dex",
    "Int",
    "CritChance",
    "CritMultiplier",
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum ReportDetail {
    #[default]
    Headline,
    Full,
}

/// Serializes either the full report `F` or its projected headline `H` without a wrapper tag.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum Detailed<F, H> {
    Full(F),
    Headline(H),
}

impl ReportDetail {
    /// Projects `full` to `Detailed::Headline` or keeps it as `Detailed::Full`.
    pub fn apply<F, H>(self, full: F, headline: impl FnOnce(&F) -> H) -> Detailed<F, H> {
        match self {
            Self::Full => Detailed::Full(full),
            Self::Headline => Detailed::Headline(headline(&full)),
        }
    }
}

/// Rounds `v` half away from zero to `places` decimal places and normalizes `-0.0` to `0.0`.
pub fn round_to(v: f64, places: i32) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    let scale = 10_f64.powi(places);
    let r = (v * scale).round() / scale;
    if r == 0.0 { 0.0 } else { r }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct HeadlineStats {
    pub full_dps: f64,
    pub total_dps: f64,
    pub combined_dps: f64,
    pub life: f64,
    pub energy_shield: f64,
    pub mana: f64,
    pub total_ehp: f64,
    pub phys_max_hit: f64,
    pub fire_max_hit: f64,
    pub cold_max_hit: f64,
    pub lightning_max_hit: f64,
    pub chaos_max_hit: Option<f64>,
    pub fire_res: f64,
    pub cold_res: f64,
    pub lightning_res: f64,
    pub chaos_res: f64,
    pub spirit_unreserved: f64,
    pub mana_unreserved: f64,
    pub mana_regen: f64,
    pub life_regen: f64,
    pub str: f64,
    pub dex: f64,
    pub int: f64,
    pub crit_chance: f64,
    pub crit_multi: f64,
}

impl HeadlineStats {
    pub fn from_outputs(outputs: &BTreeMap<String, OutputScalar>) -> Self {
        let get_f64 =
            |key: &str| -> Option<f64> { outputs.get(key).and_then(OutputScalar::as_f64) };
        let finite = |key: &str| -> f64 { get_f64(key).filter(|v| v.is_finite()).unwrap_or(0.0) };
        let chaos_max_hit = get_f64("ChaosMaximumHitTaken").filter(|v| v.is_finite());

        Self {
            full_dps: finite("FullDPS"),
            total_dps: finite("TotalDPS"),
            combined_dps: finite("CombinedDPS"),
            life: finite("Life"),
            energy_shield: finite("EnergyShield"),
            mana: finite("Mana"),
            total_ehp: finite("TotalEHP"),
            phys_max_hit: finite("PhysicalMaximumHitTaken"),
            fire_max_hit: finite("FireMaximumHitTaken"),
            cold_max_hit: finite("ColdMaximumHitTaken"),
            lightning_max_hit: finite("LightningMaximumHitTaken"),
            chaos_max_hit,
            fire_res: finite("FireResist"),
            cold_res: finite("ColdResist"),
            lightning_res: finite("LightningResist"),
            chaos_res: finite("ChaosResist"),
            spirit_unreserved: finite("SpiritUnreserved"),
            mana_unreserved: finite("ManaUnreserved"),
            mana_regen: get_f64("ManaRegenRecovery")
                .or_else(|| get_f64("ManaRegen"))
                .filter(|v| v.is_finite())
                .unwrap_or(0.0),
            life_regen: get_f64("LifeRegenRecovery")
                .or_else(|| get_f64("LifeRegen"))
                .filter(|v| v.is_finite())
                .unwrap_or(0.0),
            str: finite("Str"),
            dex: finite("Dex"),
            int: finite("Int"),
            crit_chance: finite("CritChance"),
            crit_multi: finite("CritMultiplier") * 100.0,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AttributeRequirements {
    pub str: Option<f64>,
    pub dex: Option<f64>,
    pub int: Option<f64>,
}

impl AttributeRequirements {
    pub fn from_outputs(outputs: &BTreeMap<String, OutputScalar>) -> Self {
        let opt = |k| {
            outputs
                .get(k)
                .and_then(OutputScalar::as_f64)
                .filter(|v| v.is_finite())
        };
        Self {
            str: opt("ReqStr"),
            dex: opt("ReqDex"),
            int: opt("ReqInt"),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillDpsHeadline {
    pub name: String,
    pub dps: f64,
}

impl SkillDpsHeadline {
    pub fn from_entries(entries: &[SkillDpsEntry]) -> Vec<Self> {
        entries
            .iter()
            .map(|s| Self {
                name: s.name.clone(),
                dps: s.dps,
            })
            .collect()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CoverageHeadline {
    pub passives: CoverageCount,
    pub items: CoverageCount,
    pub gems: CoverageCount,
}

impl CoverageHeadline {
    pub fn from_coverage(c: &CoverageReport) -> Self {
        Self {
            passives: CoverageCount::from_names(
                c.total_passives,
                c.passives.iter().map(|p| &p.name),
            ),
            items: CoverageCount::from_names(c.total_items, c.items.iter().map(|i| &i.name)),
            gems: CoverageCount::from_names(c.total_gems, c.gems.iter().map(|g| &g.name)),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CoverageCount {
    pub total: usize,
    pub issues: Vec<String>,
}

impl CoverageCount {
    fn from_names<'a>(total: usize, names: impl Iterator<Item = &'a String>) -> Self {
        Self {
            total,
            issues: names.cloned().collect(),
        }
    }
}
