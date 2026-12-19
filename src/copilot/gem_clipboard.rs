use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, GemSpec};
use crate::config::WorkspacePaths;
use crate::db::IndexDb;
use crate::pob::PobSupervisor;

use super::gem_clipboard_parse::probe_alternative_support;
pub use super::gem_clipboard_parse::{
    GemKind, ParsedCutGem, ParsedUncutGem, SupportProbeResult, parse_cut_gem_text,
    parse_uncut_gem_text,
};
pub use super::gem_db::{DbGemRecord, lookup_gem_in_db};
use super::gem_db::{primary_active_in_group, resolve_gem_cached};
pub use super::uncut_gem_eval::{
    UncutGemClipboardReport, UncutGemRecommendation, evaluate_uncut_gem_clipboard,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GemAdviceStatus {
    Upgrade,
    EquipPlanned,
    Matched,
    Lower,
    Alternative,
    OffBuild,
}

impl GemAdviceStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Upgrade => "upgrade",
            Self::EquipPlanned => "equip_planned",
            Self::Matched => "matched",
            Self::Lower => "lower",
            Self::Alternative => "alternative",
            Self::OffBuild => "off_build",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GemGroupMatch {
    pub group_index: usize,
    pub group_label: String,
    pub active_name: String,
    pub role: String,
    pub planned_level: u32,
    pub planned_quality: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_level: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_quality: Option<u32>,
    pub in_live: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_family_upgrade_from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GemClipboardReport {
    pub parsed: ParsedCutGem,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_match: Option<DbGemRecord>,
    pub status: GemAdviceStatus,
    pub headline: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub planned_matches: Vec<GemGroupMatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support_probe: Option<SupportProbeResult>,
}

fn same_gem(
    gem: &GemSpec,
    gem_db: Option<&DbGemRecord>,
    target_name: &str,
    target_db: Option<&DbGemRecord>,
) -> bool {
    if let (Some(a), Some(b)) = (gem_db, target_db)
        && a.canonical_id.eq_ignore_ascii_case(&b.canonical_id)
    {
        return true;
    }
    if let Some(t) = target_db
        && (gem.id.eq_ignore_ascii_case(&t.canonical_id) || gem.id.eq_ignore_ascii_case(&t.pob_id))
    {
        return true;
    }
    let display = gem_db
        .map(|d| d.name.as_str())
        .or(gem.name_spec.as_deref())
        .unwrap_or(&gem.id);
    display.eq_ignore_ascii_case(target_name)
}

pub(super) fn find_live_gem_match<'a>(
    live_spec: &'a BuildSpec,
    target_name: &str,
    target_db: Option<&DbGemRecord>,
    db: &IndexDb,
    cache: &mut HashMap<String, Option<DbGemRecord>>,
) -> Option<&'a GemSpec> {
    let mut best: Option<&GemSpec> = None;
    for grp in &live_spec.skills {
        if !grp.enabled {
            continue;
        }
        for g in &grp.gems {
            if !g.enabled {
                continue;
            }
            let gdb = resolve_gem_cached(g, db, cache);
            if same_gem(g, gdb.as_ref(), target_name, target_db)
                && best.is_none_or(|b| (g.level, g.quality) > (b.level, b.quality))
            {
                best = Some(g);
            }
        }
    }
    best
}

pub(super) fn find_live_family_match(
    live_spec: &BuildSpec,
    family: &str,
    db: &IndexDb,
    cache: &mut HashMap<String, Option<DbGemRecord>>,
) -> Option<(String, u32)> {
    let mut best: Option<(String, u32)> = None;
    for grp in &live_spec.skills {
        if !grp.enabled {
            continue;
        }
        for g in &grp.gems {
            if !g.enabled {
                continue;
            }
            if let Some(gdb) = resolve_gem_cached(g, db, cache)
                && gdb
                    .gem_family
                    .as_deref()
                    .is_some_and(|f| f.eq_ignore_ascii_case(family))
                && best.as_ref().is_none_or(|(_, t)| gdb.tier > *t)
            {
                best = Some((gdb.name, gdb.tier));
            }
        }
    }
    best
}

/// Evaluate a copied cut Skill/Support/Spirit Gem against `planned_spec`, optional `live_spec`,
/// and `data/poe2.db`, optionally probing support DPS via headless `PobSupervisor`.
pub fn evaluate_cut_gem_clipboard(
    paths: &WorkspacePaths,
    db: &IndexDb,
    planned_spec: &BuildSpec,
    live_spec: Option<&BuildSpec>,
    raw_text: &str,
    sup_probe: Option<(&mut PobSupervisor, &str, Option<&str>)>,
) -> GemClipboardReport {
    let parsed = parse_cut_gem_text(raw_text);
    let db_match = lookup_gem_in_db(db, &parsed.name);
    let mut cache: HashMap<String, Option<DbGemRecord>> = HashMap::new();

    let live_ref = live_spec.unwrap_or(planned_spec);
    let has_live = live_spec.is_some();
    let live_hit = find_live_gem_match(live_ref, &parsed.name, db_match.as_ref(), db, &mut cache);
    let live_family_hit = db_match
        .as_ref()
        .and_then(|d| d.gem_family.as_deref())
        .and_then(|fam| find_live_family_match(live_ref, fam, db, &mut cache));

    let mut planned_matches = Vec::new();
    for (idx, grp) in planned_spec.skills.iter().enumerate() {
        if !grp.enabled {
            continue;
        }
        let active_name = primary_active_in_group(grp, db, &mut cache)
            .and_then(|a| {
                resolve_gem_cached(a, db, &mut cache)
                    .map(|d| d.name)
                    .or_else(|| a.name_spec.clone())
            })
            .unwrap_or_else(|| format!("Group #{}", idx + 1));
        let group_label = grp
            .label
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&active_name)
            .to_string();

        for gem in &grp.gems {
            if !gem.enabled {
                continue;
            }
            let gdb = resolve_gem_cached(gem, db, &mut cache);
            if same_gem(gem, gdb.as_ref(), &parsed.name, db_match.as_ref()) {
                let fam_upgrade = live_family_hit.as_ref().and_then(|(fname, ftier)| {
                    let cand_tier = db_match.as_ref().map_or(0, |d| d.tier);
                    (cand_tier > *ftier).then(|| fname.clone())
                });
                planned_matches.push(GemGroupMatch {
                    group_index: idx + 1,
                    group_label: group_label.clone(),
                    active_name: active_name.clone(),
                    role: grp.role.clone(),
                    planned_level: gem.level.max(1),
                    planned_quality: gem.quality,
                    live_level: live_hit.map(|g| g.level.max(1)),
                    live_quality: live_hit.map(|g| g.quality),
                    in_live: live_hit.is_some(),
                    same_family_upgrade_from: fam_upgrade,
                });
            }
        }
    }

    let is_support = db_match
        .as_ref()
        .map_or(parsed.gem_kind == GemKind::Support, |d| d.is_support);
    let support_probe = if is_support && planned_matches.is_empty() {
        db_match.as_ref().and_then(|sup_db| {
            probe_alternative_support(paths, db, live_ref, sup_db, sup_probe, &mut cache)
        })
    } else {
        None
    };

    let (status, headline, summary) = summarize_cut_gem(
        &parsed,
        db_match.as_ref(),
        &planned_matches,
        live_hit,
        has_live,
        support_probe.as_ref(),
    );

    GemClipboardReport {
        parsed,
        db_match,
        status,
        headline,
        summary,
        planned_matches,
        support_probe,
    }
}

fn summarize_cut_gem(
    parsed: &ParsedCutGem,
    db_match: Option<&DbGemRecord>,
    matches: &[GemGroupMatch],
    live_hit: Option<&GemSpec>,
    has_live: bool,
    probe: Option<&SupportProbeResult>,
) -> (GemAdviceStatus, String, String) {
    let is_support = db_match.map_or(parsed.gem_kind == GemKind::Support, |d| d.is_support);
    if let Some(first) = matches.first() {
        if has_live && !first.in_live {
            let fam = first
                .same_family_upgrade_from
                .as_deref()
                .map(|old| format!(" (upgrades {old})"))
                .unwrap_or_default();
            return (
                GemAdviceStatus::EquipPlanned,
                format!(
                    "EQUIP PLANNED — {} (Group #{}: {})",
                    parsed.name, first.group_index, first.group_label
                ),
                format!(
                    "Planned in Group #{} ({}) and missing from live.toml{fam}.",
                    first.group_index, first.group_label
                ),
            );
        }
        if let Some(eq) = live_hit {
            let eq_lv = eq.level.max(1);
            if (!is_support && parsed.level > eq_lv) || parsed.quality > eq.quality {
                return (
                    GemAdviceStatus::Upgrade,
                    format!(
                        "UPGRADE — {} Lv{} Q{}% vs equipped Lv{} Q{}%",
                        parsed.name, parsed.level, parsed.quality, eq_lv, eq.quality
                    ),
                    format!(
                        "Upgrades equipped {} in Group #{} ({}) by {:+} level(s) and {:+}% quality.",
                        parsed.name,
                        first.group_index,
                        first.group_label,
                        parsed.level as i64 - eq_lv as i64,
                        parsed.quality as i64 - eq.quality as i64,
                    ),
                );
            }
            if !is_support && parsed.level < eq_lv {
                return (
                    GemAdviceStatus::Lower,
                    format!(
                        "LOWER — {} Lv{} (equipped Lv{} Q{}%)",
                        parsed.name, parsed.level, eq_lv, eq.quality
                    ),
                    format!(
                        "Build already uses {} at Lv{} Q{}% in Group #{}.",
                        parsed.name, eq_lv, eq.quality, first.group_index
                    ),
                );
            }
            return (
                GemAdviceStatus::Matched,
                format!(
                    "IN BUILD — {} (Group #{}: {})",
                    parsed.name, first.group_index, first.group_label
                ),
                format!(
                    "Matches equipped {} (Lv{} Q{}%) in Group #{}.",
                    parsed.name, eq_lv, eq.quality, first.group_index
                ),
            );
        }
        return (
            GemAdviceStatus::Matched,
            format!(
                "IN BUILD — {} (Group #{}: {})",
                parsed.name, first.group_index, first.group_label
            ),
            format!(
                "Planned in Group #{} ({}) at target Lv{} Q{}%.",
                first.group_index, first.group_label, first.planned_level, first.planned_quality
            ),
        );
    }

    if let Some(p) = probe {
        if p.compatible && p.coverage_verified && p.dps_delta_pct.is_some_and(|d| d >= 3.0) {
            let pct = p.dps_delta_pct.unwrap_or(0.0);
            return (
                GemAdviceStatus::Alternative,
                format!(
                    "ALTERNATIVE SUPPORT — {} ({pct:+.1}% DPS on {})",
                    parsed.name, p.active_name
                ),
                p.note.clone(),
            );
        }
        return (
            GemAdviceStatus::OffBuild,
            format!("OFF-BUILD SUPPORT — {}", parsed.name),
            p.note.clone(),
        );
    }

    let tier_note = db_match
        .filter(|d| d.tier > 0)
        .map(|d| format!(" (Tier {}, {})", d.tier, d.attr.to_uppercase()))
        .unwrap_or_default();
    (
        GemAdviceStatus::OffBuild,
        format!("OFF-BUILD — {}{tier_note}", parsed.name),
        format!(
            "{} is not in your planned or live skill groups.",
            parsed.name
        ),
    )
}
