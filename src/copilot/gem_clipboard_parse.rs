use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::config::WorkspacePaths;
use crate::db::{IndexDb, matches_support_type_rules};
use crate::guardrails::{active_weapon_sets_for_spec, primary_skill_group_for_ws};
use crate::pob::{
    DeltaOverride, DeltaRequestOptions, DeltaSwapGem, EvalRequestOptions, PobSupervisor,
};

use super::clipboard_filter::starts_with_ascii_ci;
use super::gem_db::{DbGemRecord, primary_active_in_group, resolve_gem_cached};

const SUPPORT_PROBE_KEYS: &[&str] = &["CombinedDPS", "FullDPS", "TotalDPS", "TotalDotDPS"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SupportProbeResult {
    pub group_index: usize,
    pub active_name: String,
    pub compatible: bool,
    pub coverage_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dps_delta_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub combined_dps_delta: Option<f64>,
    pub note: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GemKind {
    Skill,
    Support,
    Spirit,
}

impl GemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Skill => "skill",
            Self::Support => "support",
            Self::Spirit => "spirit",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedCutGem {
    pub name: String,
    pub gem_kind: GemKind,
    pub level: u32,
    pub quality: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sockets: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spirit_reservation: Option<u32>,
    #[serde(default)]
    pub corrupted: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedUncutGem {
    pub name: String,
    pub gem_kind: GemKind,
    pub level_or_tier: u32,
}

fn parse_first_u32(s: &str) -> Option<u32> {
    let start = s.find(|c: char| c.is_ascii_digit())?;
    s[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse::<u32>()
        .ok()
}

/// Parse a cut PoE 2 Skill, Support, or Spirit Gem clipboard block (including `G`-panel copies
/// where `Item Class:` is omitted).
pub fn parse_cut_gem_text(raw: &str) -> ParsedCutGem {
    let cleaned = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut item_class = String::new();
    let mut name = String::new();
    let mut level: Option<u32> = None;
    let mut quality: u32 = 0;
    let mut sockets: Option<u8> = None;
    let mut tier: Option<u32> = None;
    let mut spirit_reservation: Option<u32> = None;
    let mut corrupted = false;
    let mut tags: Vec<String> = Vec::new();
    let mut section_idx = 0usize;
    let mut in_requirements = false;

    for raw_line in cleaned.split(['\n', '\r']) {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.len() >= 8 && line.bytes().all(|b| b == b'-') {
            section_idx += 1;
            in_requirements = false;
            continue;
        }
        if section_idx == 0 {
            if starts_with_ascii_ci(line, "item class:") {
                item_class = line["item class:".len()..].trim().to_ascii_lowercase();
            } else if !starts_with_ascii_ci(line, "rarity:") && name.is_empty() {
                name = line.to_string();
            }
            continue;
        }
        if line.eq_ignore_ascii_case("corrupted") {
            corrupted = true;
        } else if starts_with_ascii_ci(line, "requirements:") {
            in_requirements = true;
        } else if !in_requirements
            && (starts_with_ascii_ci(line, "level:") || starts_with_ascii_ci(line, "gem level:"))
        {
            level = parse_first_u32(line).or(level);
        } else if starts_with_ascii_ci(line, "quality:") {
            quality = parse_first_u32(line).unwrap_or(quality);
        } else if starts_with_ascii_ci(line, "tier:") {
            tier = parse_first_u32(line).or(tier);
        } else if starts_with_ascii_ci(line, "sockets:") {
            let rest = line["sockets:".len()..].trim();
            sockets = parse_first_u32(rest)
                .and_then(|v| u8::try_from(v).ok())
                .or_else(|| {
                    let count = rest.split_whitespace().count();
                    (count > 0).then(|| u8::try_from(count).ok()).flatten()
                });
        } else if starts_with_ascii_ci(line, "reservation:")
            && line.to_ascii_lowercase().contains("spirit")
        {
            spirit_reservation = parse_first_u32(line).or(spirit_reservation);
        } else if section_idx == 1 && tags.is_empty() && !line.contains(':') {
            tags = line
                .split(',')
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .collect();
        }
    }

    let gem_kind = if item_class.contains("support")
        || tags.iter().any(|t| t.eq_ignore_ascii_case("support"))
    {
        GemKind::Support
    } else if item_class.contains("spirit")
        || spirit_reservation.is_some_and(|v| v > 0)
        || tags
            .iter()
            .any(|t| t.eq_ignore_ascii_case("persistent") || t.eq_ignore_ascii_case("herald"))
    {
        GemKind::Spirit
    } else {
        GemKind::Skill
    };

    ParsedCutGem {
        name: if name.is_empty() {
            "Unknown Gem".to_string()
        } else {
            name
        },
        gem_kind,
        level: level.unwrap_or(1),
        quality,
        sockets,
        tier,
        spirit_reservation,
        corrupted,
        tags,
    }
}

/// Parse an Uncut Skill, Support, or Spirit Gem clipboard block into kind and level/tier.
pub fn parse_uncut_gem_text(raw: &str) -> ParsedUncutGem {
    let cleaned = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut item_class = String::new();
    let mut name = String::new();
    let mut level_or_tier: Option<u32> = None;
    let mut section_idx = 0usize;

    for raw_line in cleaned.split(['\n', '\r']) {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.len() >= 8 && line.bytes().all(|b| b == b'-') {
            section_idx += 1;
            continue;
        }
        if section_idx == 0 {
            if starts_with_ascii_ci(line, "item class:") {
                item_class = line["item class:".len()..].trim().to_ascii_lowercase();
            } else if !starts_with_ascii_ci(line, "rarity:") && name.is_empty() {
                name = line.to_string();
            }
            continue;
        }
        if starts_with_ascii_ci(line, "level:")
            || starts_with_ascii_ci(line, "gem level:")
            || starts_with_ascii_ci(line, "tier:")
        {
            level_or_tier = parse_first_u32(line).or(level_or_tier);
        }
    }

    let name_lower = name.to_ascii_lowercase();
    let gem_kind = if item_class.contains("support") || name_lower.contains("support") {
        GemKind::Support
    } else if item_class.contains("spirit") || name_lower.contains("spirit") {
        GemKind::Spirit
    } else {
        GemKind::Skill
    };

    let resolved_level = level_or_tier
        .or_else(|| parse_first_u32(&name))
        .unwrap_or(1);

    ParsedUncutGem {
        name: if name.is_empty() {
            format!("Uncut {} Gem", gem_kind.as_str())
        } else {
            name
        },
        gem_kind,
        level_or_tier: resolved_level,
    }
}

pub(super) fn probe_alternative_support(
    paths: &WorkspacePaths,
    db: &IndexDb,
    spec: &BuildSpec,
    sup_db: &DbGemRecord,
    sup_probe: Option<(&mut PobSupervisor, &str, Option<&str>)>,
    cache: &mut HashMap<String, Option<DbGemRecord>>,
) -> Option<SupportProbeResult> {
    let ws = active_weapon_sets_for_spec(spec)
        .into_iter()
        .next()
        .unwrap_or(1);
    let group_idx = primary_skill_group_for_ws(spec, ws);
    let group = spec.skills.get(group_idx.saturating_sub(1))?;
    let active = primary_active_in_group(group, db, cache)?;
    let active_db = resolve_gem_cached(active, db, cache)?;

    let skill_types: BTreeSet<String> = active_db.skill_types.iter().cloned().collect();
    let minion_types: BTreeSet<String> = active_db.minion_skill_types.iter().cloned().collect();
    let compatible = matches_support_type_rules(
        &sup_db.require_skill_types,
        &sup_db.exclude_skill_types,
        sup_db.ignore_minion_types,
        &skill_types,
        (!minion_types.is_empty()).then_some(&minion_types),
    );
    if !compatible {
        return Some(SupportProbeResult {
            group_index: group_idx,
            active_name: active_db.name.clone(),
            compatible: false,
            coverage_verified: sup_db.coverage_verified,
            dps_delta_pct: None,
            combined_dps_delta: None,
            note: format!(
                "{} cannot support {} (incompatible skill tags).",
                sup_db.name, active_db.name
            ),
        });
    }
    if !sup_db.coverage_verified {
        return Some(SupportProbeResult {
            group_index: group_idx,
            active_name: active_db.name.clone(),
            compatible: true,
            coverage_verified: false,
            dps_delta_pct: None,
            combined_dps_delta: None,
            note: format!(
                "Compatible with {}, but has {} partial / {} unparsed PoB2 lines — not ranked by partial numbers.",
                active_db.name, sup_db.cov_partial, sup_db.cov_none
            ),
        });
    }

    let Some((sup, build_input, milestone)) = sup_probe else {
        return Some(SupportProbeResult {
            group_index: group_idx,
            active_name: active_db.name.clone(),
            compatible: true,
            coverage_verified: true,
            dps_delta_pct: None,
            combined_dps_delta: None,
            note: format!(
                "Compatible with {} (verified PoB2 coverage).",
                active_db.name
            ),
        });
    };

    let loaded =
        crate::buildspec::load_buildspec_input(build_input, milestone, Some(paths)).ok()?;
    let xml = match loaded.raw_xml {
        Some(ref raw) if milestone.is_none() => raw.clone(),
        _ => crate::buildspec::buildspec_to_xml(&loaded.spec, &loaded.milestone_context).ok()?,
    };
    sup.ensure_loaded_xml(&xml).ok()?;
    let base = sup
        .eval_with_options(
            Some(ws),
            Some(group_idx),
            &EvalRequestOptions {
                include_coverage: Some(false),
                include_warnings: Some(false),
                output_keys: Some(SUPPORT_PROBE_KEYS),
                include_skill_dps: Some(false),
                include_minion_outputs: Some(false),
            },
        )
        .ok()?;
    let base_dps = base.get_f64("CombinedDPS").unwrap_or(0.0);
    let delta_results = sup
        .delta_with_options(
            &[DeltaOverride {
                weapon_set: Some(ws),
                main_socket_group: Some(group_idx),
                swap_gem: Some(DeltaSwapGem {
                    group_index: group_idx,
                    gem_index: group.gems.len() + 1,
                    gem_id: Some(sup_db.pob_id.clone()),
                    variant_id: sup_db.variant_id.clone(),
                    level: Some(1),
                    quality: Some(0),
                    enabled: Some(true),
                }),
                ..Default::default()
            }],
            &DeltaRequestOptions {
                output_keys: Some(SUPPORT_PROBE_KEYS),
                include_skill_dps: Some(false),
                include_minion_outputs: Some(false),
                include_requirement_warnings: Some(false),
            },
        )
        .ok()?;
    let cand_dps = delta_results
        .first()
        .and_then(|r| r.get_f64("CombinedDPS"))
        .unwrap_or(base_dps);
    let diff = cand_dps - base_dps;
    let pct = (base_dps > 1e-6).then_some((diff / base_dps) * 100.0);
    let note = match pct {
        Some(p) => format!(
            "Compatible with {}: adding to Group #{} yields {p:+.1}% CombinedDPS ({diff:+.0}).",
            active_db.name, group_idx
        ),
        None => format!(
            "Compatible with {} in Group #{}.",
            active_db.name, group_idx
        ),
    };
    Some(SupportProbeResult {
        group_index: group_idx,
        active_name: active_db.name,
        compatible: true,
        coverage_verified: true,
        dps_delta_pct: pct,
        combined_dps_delta: Some(diff),
        note,
    })
}
