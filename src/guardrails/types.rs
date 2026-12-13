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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_channel_dps: Option<f64>,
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
        let effective_channel_dps =
            detect_staged_channel_dps_from_eval(eval).map(|diag| diag.effective_channel_dps);
        Ok(Self {
            full_dps: keys.require_f64(eval, "FullDPS")?,
            combined_dps: keys.require_f64(eval, "CombinedDPS")?,
            total_dps: keys.optional_f64(eval, "TotalDPS")?.unwrap_or(0.0),
            total_dot_dps: keys.optional_f64(eval, "TotalDotDPS")?.unwrap_or(0.0),
            effective_channel_dps,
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

/// Diagnostic detailing upstream PoB2 staged channel-release DPS inflation (e.g., 10-stage
/// `Flameblast`, where `channelTimeMultiplier` computes `ChannelTime` without `hitTimeMultiplier`,
/// causing `TotalDPS`/`FullDPS` to multiply `AverageDamage` by per-stage `Speed`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StagedChannelDpsDiagnostic {
    pub channel_time: f64,
    pub stage_speed: f64,
    pub average_damage: f64,
    pub raw_reported_dps: f64,
    pub effective_channel_dps: f64,
    pub inflation_factor: f64,
}

impl StagedChannelDpsDiagnostic {
    pub fn warning_message(&self) -> String {
        format!(
            "raw PoB2 FullDPS/TotalDPS ({:.1}) exceeds staged channel release-cycle sustained DPS \
             (AverageDamage {:.1} / ChannelTime {:.2}s = {:.1}) by {:.1}x due to per-stage Speed ({:.2}/s) multiplication",
            self.raw_reported_dps,
            self.average_damage,
            self.channel_time,
            self.effective_channel_dps,
            self.inflation_factor,
            self.stage_speed,
        )
    }
}

/// Detects staged channel-release DPS inflation from raw PoB2 skill outputs without altering raw
/// PoB2 `FullDPS`/`TotalDPS` parity values.
pub fn detect_staged_channel_dps_inflation(
    channel_time: Option<f64>,
    speed: Option<f64>,
    average_damage: Option<f64>,
    total_dps: Option<f64>,
    full_dps: Option<f64>,
) -> Option<StagedChannelDpsDiagnostic> {
    let channel_time = channel_time?;
    let speed = speed?;
    let average_damage = average_damage?;
    if !channel_time.is_finite()
        || !speed.is_finite()
        || !average_damage.is_finite()
        || channel_time <= 0.0
        || speed <= 0.0
        || average_damage <= 0.0
    {
        return None;
    }

    let stage_time = 1.0 / speed;
    if channel_time <= stage_time * 1.5 {
        return None;
    }

    let effective_channel_dps = average_damage / channel_time;
    if !effective_channel_dps.is_finite() || effective_channel_dps <= 0.0 {
        return None;
    }

    let raw_total = total_dps.filter(|v| v.is_finite() && *v > 0.0);
    let raw_full = full_dps.filter(|v| v.is_finite() && *v > 0.0);
    let raw_reported_dps = raw_total.or(raw_full)?;

    if raw_reported_dps <= effective_channel_dps * 1.5 {
        return None;
    }

    Some(StagedChannelDpsDiagnostic {
        channel_time,
        stage_speed: speed,
        average_damage,
        raw_reported_dps,
        effective_channel_dps,
        inflation_factor: raw_reported_dps / effective_channel_dps,
    })
}

/// Convenience wrapper over [`EvalOutput`] for [`detect_staged_channel_dps_inflation`].
pub fn detect_staged_channel_dps_from_eval(
    eval: &EvalOutput,
) -> Option<StagedChannelDpsDiagnostic> {
    detect_staged_channel_dps_inflation(
        eval.get_f64("ChannelTime"),
        eval.get_f64("Speed"),
        eval.get_f64("AverageDamage"),
        eval.get_f64("TotalDPS"),
        eval.get_f64("FullDPS"),
    )
}

/// Strips a single optional canonical `<prefix>:` matching `kind`'s entity family (e.g.,
/// `passive:39640` -> `39640`, `gem:Metadata/...` -> `Metadata/...`, `unique:Headhunter` ->
/// `Headhunter`). Cross-kind prefixes (such as `gem:39640` for a passive kind) and double prefixes
/// (such as `passive:passive:39640`) are left intact so invalid references are still rejected.
pub(crate) fn strip_canonical_entity_prefix<'a>(kind: &str, raw_id: &'a str) -> &'a str {
    let trimmed = raw_id.trim();
    let Some((prefix, rest)) = trimmed.split_once(':') else {
        return trimmed;
    };
    let kind_norm = kind.trim().to_ascii_lowercase();
    let prefix_norm = prefix.trim().to_ascii_lowercase();

    let allowed_prefixes: &[&str] = match kind_norm.as_str() {
        "passive" | "node" | "keystone" | "notable" | "ascendancy" => {
            &["passive", "node", "keystone", "notable", "ascendancy"]
        }
        "gem" | "support" | "skill" => &["gem", "support", "skill"],
        "item" | "unique" | "flask" | "charm" | "jewel" => {
            &["item", "unique", "flask", "charm", "jewel"]
        }
        _ => &[],
    };

    if allowed_prefixes.iter().any(|p| *p == prefix_norm) {
        rest.trim()
    } else {
        trimmed
    }
}

/// Detects Chaos Inoculation purely from verified PoB2 engine outputs: in PoE 2 1.0 PoB2
/// (`ModParser.lua:2449-2453` + `CalcDefence.lua:124-127`), CI sets `Life = 1` and
/// `ChaosDamageTaken` MORE `-100%` (`ChaosMaximumHitTaken = +inf`) rather than `ChaosResist = 100`.
pub(crate) fn is_chaos_inoculation(
    life: f64,
    chaos_max_hit: f64,
    chaos_res: f64,
    missing_chaos: f64,
) -> bool {
    life <= 1.0 + 1e-6
        && (chaos_max_hit.is_infinite() || (chaos_res >= 100.0 && missing_chaos.abs() < 1e-6))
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
        _ => (
            rarity,
            Some(name_lines[0].clone()),
            Some(name_lines[1].clone()),
        ),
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
