use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, ItemSpec};
use crate::db::IndexDb;
use crate::guardrails::output_keys::{OutputKeyError, OutputKeyRegistry};
use crate::pob::EvalOutput;
use crate::tree::PassiveGraph;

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
    #[serde(with = "super::json_f64")]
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
        let mut full_dps = keys.require_f64(eval, "FullDPS")?;
        let mut combined_dps = keys.require_f64(eval, "CombinedDPS")?;
        let mut total_dps = keys.optional_f64(eval, "TotalDPS")?.unwrap_or(0.0);
        let mut total_dot_dps = keys.optional_f64(eval, "TotalDotDPS")?.unwrap_or(0.0);
        if full_dps <= 1e-9
            && combined_dps <= 1e-9
            && total_dps <= 1e-9
            && let Some(mo) = eval.minion_outputs.as_ref()
        {
            let m_comb = mo
                .get("CombinedDPS")
                .and_then(|s| s.as_f64())
                .unwrap_or(0.0);
            let m_tot = mo.get("TotalDPS").and_then(|s| s.as_f64()).unwrap_or(0.0);
            let m_dot = mo
                .get("TotalDotDPS")
                .and_then(|s| s.as_f64())
                .unwrap_or(0.0);
            if m_comb > 0.0 || m_tot > 0.0 {
                combined_dps = m_comb.max(m_tot);
                total_dps = m_tot.max(m_comb);
                full_dps = combined_dps;
                total_dot_dps = m_dot;
            }
        }
        Ok(Self {
            full_dps,
            combined_dps,
            total_dps,
            total_dot_dps,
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

pub(crate) fn collect_allocated_passives(
    spec: &BuildSpec,
    graph: Option<&PassiveGraph>,
) -> BTreeSet<u32> {
    let mut alloc: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .chain(spec.tree.weapon_set_1.iter())
        .chain(spec.tree.weapon_set_2.iter())
        .chain(spec.tree.weapon_set_3.iter())
        .copied()
        .collect();
    if let Some(graph) = graph
        && let Some(cls) = graph.class(&spec.character.class)
    {
        alloc.insert(cls.start_node_id);
        if !spec.character.ascendancy.is_empty()
            && let Some(asc) = graph.ascendancy(&spec.character.ascendancy)
        {
            alloc.insert(asc.start_node_id);
        }
    }
    alloc
}

pub(crate) fn resolve_ascendancy_id<'a>(graph: &'a PassiveGraph, asc: &'a str) -> Option<&'a str> {
    let trimmed = asc.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(
        graph
            .ascendancy(trimmed)
            .or_else(|| graph.ascendancy_by_name(trimmed))
            .map(|a| a.id.as_str())
            .unwrap_or(trimmed),
    )
}

pub(crate) fn is_item_equipped_or_socketed(spec: &BuildSpec, item: &ItemSpec) -> bool {
    item.slot.as_deref().is_some_and(|s| !s.is_empty())
        || spec.tree.jewels.values().any(|k| k == &item.key)
}

pub(crate) fn jewel_slots_for_item_key(spec: &BuildSpec, key: &str) -> Vec<String> {
    spec.tree
        .jewels
        .iter()
        .filter(|(_, jk)| jk.as_str() == key)
        .map(|(nid, _)| format!("Jewel {nid}"))
        .collect()
}

pub(crate) fn item_matches_header(
    item: &ItemSpec,
    title: Option<&str>,
    base: Option<&str>,
    target: &str,
) -> bool {
    item.key.eq_ignore_ascii_case(target)
        || item
            .slot
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case(target))
        || title.is_some_and(|t| t.eq_ignore_ascii_case(target))
        || base.is_some_and(|b| b.eq_ignore_ascii_case(target))
}

pub(crate) fn item_matches_target(item: &ItemSpec, target: &str) -> bool {
    let (_rarity, title, base) = parse_raw_item_header(&item.raw);
    item_matches_header(item, title.as_deref(), base.as_deref(), target)
}

pub(crate) fn resolve_gem_or_skill_candidate_ids(
    db: &IndexDb,
    target: &str,
    include_skills: bool,
) -> Result<BTreeSet<String>> {
    let mut ids: BTreeSet<String> = BTreeSet::new();
    ids.insert(target.to_string());
    let sql = if include_skills {
        "SELECT id FROM entities WHERE kind IN ('gem', 'support', 'skill') AND name = ?1 COLLATE NOCASE"
    } else {
        "SELECT id FROM entities WHERE kind IN ('gem', 'support') AND name = ?1 COLLATE NOCASE"
    };
    let mut stmt = db.connection().prepare_cached(sql)?;
    let rows = stmt.query_map([target], |r| r.get::<_, String>(0))?;
    for row in rows {
        ids.insert(row?);
    }
    Ok(ids)
}

pub(crate) fn has_mind_over_matter_spec(spec: &BuildSpec) -> bool {
    let nodes = [
        &spec.tree.nodes,
        &spec.tree.weapon_set_1,
        &spec.tree.weapon_set_2,
        &spec.tree.weapon_set_3,
    ];
    if nodes.into_iter().any(|v| v.contains(&45918)) {
        return true;
    }
    spec.items.iter().any(|it| {
        let mut found = false;
        if is_item_equipped_or_socketed(spec, it) {
            crate::tree::item_effects::for_each_active_item_mod(it, |lower| {
                if lower == "mind over matter"
                    || lower.ends_with("damage is taken from mana before life")
                    || lower.ends_with("damage taken from mana before life")
                {
                    found = true;
                }
                !found
            });
        }
        found
    })
}

pub(crate) fn resolve_primary_ws<T>(spec: &BuildSpec, ws_evals: &BTreeMap<u8, T>) -> u8 {
    let preferred = spec.character.weapon_set.clamp(1, 3);
    if ws_evals.contains_key(&preferred) {
        preferred
    } else {
        ws_evals.keys().next().copied().unwrap_or(preferred)
    }
}
