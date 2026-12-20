use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::buildspec::{GemSpec, SkillGroup};
use crate::db::IndexDb;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbGemRecord {
    pub canonical_id: String,
    pub pob_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant_id: Option<String>,
    pub name: String,
    pub is_support: bool,
    pub is_spirit: bool,
    pub is_lineage: bool,
    pub tier: u32,
    pub attr: String,
    pub spirit_cost: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gem_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub req_level: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skill_types: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub minion_skill_types: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub require_skill_types: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_skill_types: Vec<String>,
    #[serde(default)]
    pub ignore_minion_types: bool,
    pub coverage_verified: bool,
    pub cov_partial: i64,
    pub cov_none: i64,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum GemFamilyField {
    Single(String),
    List(Vec<String>),
}

#[derive(Deserialize)]
struct DbGemLevel1 {
    #[serde(rename = "spiritReservationFlat", default)]
    spirit_reservation_flat: Option<f64>,
    #[serde(rename = "levelRequirement", default)]
    level_requirement: Option<f64>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct DbGemJson {
    variant_id: Option<String>,
    is_support: bool,
    is_lineage: bool,
    hidden: bool,
    legacy: bool,
    from_tree: bool,
    unique_triggered: bool,
    color: u64,
    tier: Option<f64>,
    gem_type: Option<String>,
    tag_string: Option<String>,
    gem_family: Option<GemFamilyField>,
    level_1: Option<DbGemLevel1>,
    tags: Vec<String>,
    skill_types: Vec<String>,
    minion_skill_types: Vec<String>,
    require_skill_types: Vec<String>,
    exclude_skill_types: Vec<String>,
    ignore_minion_types: bool,
}

/// Resolve a gem by ID, PoB ID, or display name in `data/poe2.db`, preferring primary
/// non-hidden, non-legacy, non-unique-triggered entries with a positive uncut tier.
pub fn lookup_gem_in_db(db: &IndexDb, key: &str) -> Option<DbGemRecord> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return None;
    }
    let alt_stripped = trimmed
        .strip_suffix(" Support")
        .or_else(|| trimmed.strip_suffix(" support"))
        .unwrap_or(trimmed);

    let mut stmt = db
        .connection()
        .prepare_cached(
            "SELECT id, pob_id, kind, name, json, cov_partial, cov_none FROM entities \
             WHERE scope = '' AND kind IN ('gem', 'support', 'skill') \
               AND (id = ?1 COLLATE NOCASE OR pob_id = ?1 COLLATE NOCASE \
                    OR name = ?1 COLLATE NOCASE OR name = ?2 COLLATE NOCASE)",
        )
        .ok()?;

    let rows = stmt
        .query_map([trimmed, alt_stripped], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
            ))
        })
        .ok()?;

    let mut best: Option<(i32, DbGemRecord)> = None;
    for (id, pob_id, kind, name, raw_json, cov_partial, cov_none) in rows.flatten() {
        let p: DbGemJson = serde_json::from_str(&raw_json).unwrap_or_default();
        let tier = p.tier.map_or(0, |t| t.round().max(0.0) as u32);
        let score = if id.eq_ignore_ascii_case(trimmed) || pob_id.eq_ignore_ascii_case(trimmed) {
            40
        } else {
            0
        } + if kind != "skill" { 20 } else { 0 }
            + if tier > 0 { 15 } else { 0 }
            + if !p.hidden { 10 } else { 0 }
            + if !p.legacy { 10 } else { 0 }
            + if !p.from_tree && !p.unique_triggered && !id.to_ascii_lowercase().contains("unique")
            {
                15
            } else {
                0
            };

        let rec = build_db_gem_record(id, pob_id, &kind, name, p, cov_partial, cov_none);
        if best.as_ref().is_none_or(|(best_s, _)| score > *best_s) {
            best = Some((score, rec));
        }
    }
    best.map(|(_, rec)| rec)
}

fn build_db_gem_record(
    canonical_id: String,
    pob_id: String,
    kind: &str,
    name: String,
    p: DbGemJson,
    cov_partial: i64,
    cov_none: i64,
) -> DbGemRecord {
    let is_support = kind == "support" || p.is_support;
    let tier = p.tier.map_or(0, |t| t.round().max(0.0) as u32);
    let attr = match p.color {
        1 => "str",
        2 => "dex",
        3 => "int",
        _ => "neutral",
    }
    .to_string();
    let spirit_cost = p
        .level_1
        .as_ref()
        .and_then(|l| l.spirit_reservation_flat)
        .map_or(0, |v| v.round().max(0.0) as u32);
    let req_level = p
        .level_1
        .as_ref()
        .and_then(|l| l.level_requirement)
        .map(|v| v.round().max(0.0) as u32)
        .filter(|&v| v > 0);
    let tag_str = p.tag_string.as_deref().unwrap_or("").to_ascii_lowercase();
    let gem_type = p.gem_type.as_deref().unwrap_or("").to_ascii_lowercase();
    let is_spirit = spirit_cost > 0
        || (!is_support
            && (tag_str.contains("persistent")
                || tag_str.contains("herald")
                || (gem_type == "buff" && tag_str.contains("aura"))));
    let gem_family = p
        .gem_family
        .and_then(|f| match f {
            GemFamilyField::Single(s) => Some(s.trim().to_string()),
            GemFamilyField::List(v) => v.first().map(|s| s.trim().to_string()),
        })
        .filter(|s| !s.is_empty());

    DbGemRecord {
        canonical_id,
        pob_id,
        variant_id: p.variant_id,
        name,
        is_support,
        is_spirit,
        is_lineage: p.is_lineage,
        tier,
        attr,
        spirit_cost,
        gem_family,
        req_level,
        tags: p.tags,
        skill_types: p.skill_types,
        minion_skill_types: p.minion_skill_types,
        require_skill_types: p.require_skill_types,
        exclude_skill_types: p.exclude_skill_types,
        ignore_minion_types: p.ignore_minion_types,
        coverage_verified: cov_partial == 0 && cov_none == 0,
        cov_partial,
        cov_none,
    }
}

pub(super) fn resolve_gem_cached(
    gem: &GemSpec,
    db: &IndexDb,
    cache: &mut HashMap<String, Option<DbGemRecord>>,
) -> Option<DbGemRecord> {
    let key = if !gem.id.trim().is_empty() {
        gem.id.trim().to_string()
    } else if let Some(sid) = gem.skill_id.as_deref().filter(|s| !s.trim().is_empty()) {
        sid.trim().to_string()
    } else {
        gem.name_spec.clone().unwrap_or_default().trim().to_string()
    };
    if let Some(hit) = cache.get(&key) {
        return hit.clone();
    }
    let found = lookup_gem_in_db(db, &key).or_else(|| {
        gem.name_spec
            .as_deref()
            .and_then(|n| lookup_gem_in_db(db, n))
    });
    cache.insert(key, found.clone());
    found
}

pub(super) fn primary_active_in_group<'a>(
    group: &'a SkillGroup,
    db: &IndexDb,
    cache: &mut HashMap<String, Option<DbGemRecord>>,
) -> Option<&'a GemSpec> {
    let pref = group.main_active_skill.saturating_sub(1) as usize;
    if let Some(g) = group.gems.get(pref)
        && g.enabled
        && !resolve_gem_cached(g, db, cache).is_some_and(|m| m.is_support)
    {
        return Some(g);
    }
    group
        .gems
        .iter()
        .find(|g| g.enabled && !resolve_gem_cached(g, db, cache).is_some_and(|m| m.is_support))
        .or_else(|| group.gems.iter().find(|g| g.enabled))
}

pub(super) fn resolve_group_active_and_label(
    grp: &SkillGroup,
    group_idx: usize,
    db: &IndexDb,
    cache: &mut HashMap<String, Option<DbGemRecord>>,
) -> (String, String) {
    let active_name = primary_active_in_group(grp, db, cache)
        .and_then(|a| {
            resolve_gem_cached(a, db, cache)
                .map(|d| d.name)
                .or_else(|| a.name_spec.clone())
        })
        .unwrap_or_else(|| format!("Group #{group_idx}"));
    let label = grp
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| active_name.clone(), ToOwned::to_owned);
    (active_name, label)
}
