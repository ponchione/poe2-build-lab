use serde::{Deserialize, Serialize};

use crate::guardrails::output_keys::{OutputKeyError, OutputKeyRegistry};
use crate::pob::EvalOutput;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingSeverity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditFinding {
    /// Pass number (`0` for tree legality precondition, `1..=6` for audit passes).
    pub pass: u8,
    pub severity: FindingSeverity,
    pub code: String,
    pub message: String,
}

impl AuditFinding {
    pub fn error(pass: u8, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            pass,
            severity: FindingSeverity::Error,
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn warning(pass: u8, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            pass,
            severity: FindingSeverity::Warning,
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn info(pass: u8, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            pass,
            severity: FindingSeverity::Info,
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Verified core scalar metrics extracted strictly through [`OutputKeyRegistry`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalMetricsSummary {
    pub full_dps: f64,
    pub combined_dps: f64,
    pub total_dps: f64,
    pub total_dot_dps: f64,
    pub total_ehp: f64,
    pub life: f64,
    pub energy_shield: f64,
    pub phys_max_hit: f64,
    pub fire_max_hit: f64,
    pub cold_max_hit: f64,
    pub lightning_max_hit: f64,
    pub chaos_max_hit: f64,
    pub spirit_unreserved: f64,
    pub mana_unreserved: f64,
}

impl EvalMetricsSummary {
    pub fn extract(
        keys: &OutputKeyRegistry,
        eval: &EvalOutput,
    ) -> std::result::Result<Self, OutputKeyError> {
        Ok(Self {
            full_dps: keys.require_f64(eval, "FullDPS")?,
            combined_dps: keys.require_f64(eval, "CombinedDPS")?,
            total_dps: keys.optional_f64(eval, "TotalDPS")?.unwrap_or(0.0),
            total_dot_dps: keys.optional_f64(eval, "TotalDotDPS")?.unwrap_or(0.0),
            total_ehp: keys.require_f64(eval, "TotalEHP")?,
            life: keys.require_f64(eval, "Life")?,
            energy_shield: keys.require_f64(eval, "EnergyShield")?,
            phys_max_hit: keys.require_f64(eval, "PhysicalMaximumHitTaken")?,
            fire_max_hit: keys.require_f64(eval, "FireMaximumHitTaken")?,
            cold_max_hit: keys.require_f64(eval, "ColdMaximumHitTaken")?,
            lightning_max_hit: keys.require_f64(eval, "LightningMaximumHitTaken")?,
            chaos_max_hit: keys.require_f64(eval, "ChaosMaximumHitTaken")?,
            spirit_unreserved: keys.require_f64(eval, "SpiritUnreserved")?,
            mana_unreserved: keys.require_f64(eval, "ManaUnreserved")?,
        })
    }

    pub fn from_eval(
        keys: &OutputKeyRegistry,
        eval: &EvalOutput,
    ) -> std::result::Result<Self, OutputKeyError> {
        Self::extract(keys, eval)
    }
}

/// Extract `(rarity, title, base_name)` from PoB2 raw item text.
pub fn parse_raw_item_header(raw: &str) -> (String, Option<String>, Option<String>) {
    let mut lines = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("Item Class:"));
    let mut rarity = String::new();
    let mut name_lines: Vec<String> = Vec::new();
    for line in &mut lines {
        if let Some(rest) = line.strip_prefix("Rarity:") {
            rarity = rest.trim().to_ascii_uppercase();
            continue;
        }
        if line == "--------"
            || line.starts_with("Quality:")
            || line.starts_with("LevelReq:")
            || line.starts_with("Implicits:")
            || line.starts_with("Sockets:")
            || line.starts_with("Item Level:")
            || line.starts_with("Unique ID:")
        {
            break;
        }
        name_lines.push(line.to_string());
        if name_lines.len() >= 2 {
            break;
        }
    }

    match name_lines.len() {
        0 => (rarity, None, None),
        1 => (rarity, None, Some(name_lines[0].clone())),
        _ => (rarity, Some(name_lines[0].clone()), Some(name_lines[1].clone())),
    }
}

/// Returns true if a slot name represents a Flask or Charm slot.
pub fn is_flask_or_charm_slot(slot: &str) -> bool {
    let lower = slot.trim().to_ascii_lowercase();
    lower.starts_with("flask ") || lower.starts_with("charm ")
}

/// Returns true if a slot name represents a Charm slot, along with its 1-based slot index if parsed.
pub fn parse_charm_slot_index(slot: &str) -> Option<usize> {
    let lower = slot.trim().to_ascii_lowercase();
    let rest = lower.strip_prefix("charm ")?;
    rest.trim().parse::<usize>().ok()
}
