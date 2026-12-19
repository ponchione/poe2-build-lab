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

#[derive(Deserialize)]
struct DbGemJson {
    #[serde(default)]
    variant_id: Option<String>,
    #[serde(default)]
    is_support: bool,
    #[serde(default)]
    is_lineage: bool,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    legacy: bool,
    #[serde(default)]
    from_tree: bool,
    #[serde(default)]
    unique_triggered: bool,
    #[serde(default)]
    color: u64,
    #[serde(default)]
    tier: Option<f64>,
    #[serde(default)]
    gem_type: Option<String>,
    #[serde(default)]
    tag_string: Option<String>,
    #[serde(default)]
    gem_family: Option<GemFamilyField>,
    #[serde(default)]
    level_1: Option<DbGemLevel1>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    skill_types: Vec<String>,
    #[serde(default)]
    minion_skill_types: Vec<String>,
    #[serde(default)]
    require_skill_types: Vec<String>,
    #[serde(default)]
    exclude_skill_types: Vec<String>,
    #[serde(default)]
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
    for row in rows.flatten() {
        let (id, pob_id, kind, name, raw_json, cov_partial, cov_none) = row;
        let parsed = serde_json::from_str::<DbGemJson>(&raw_json).ok();
        let tier = parsed
            .as_ref()
            .and_then(|p| p.tier)
            .map(|t| t.round().max(0.0) as u32)
            .unwrap_or(0);
        let hidden = parsed.as_ref().is_some_and(|p| p.hidden);
        let legacy = parsed.as_ref().is_some_and(|p| p.legacy);
        let from_tree = parsed.as_ref().is_some_and(|p| p.from_tree);
        let unique_trig = parsed.as_ref().is_some_and(|p| p.unique_triggered);
        let id_is_unique_trig = id.to_ascii_lowercase().contains("unique");

        let mut score = 0i32;
        if id.eq_ignore_ascii_case(trimmed) || pob_id.eq_ignore_ascii_case(trimmed) {
            score += 40;
        }
        if kind != "skill" {
            score += 20;
        }
        if tier > 0 {
            score += 15;
        }
        if !hidden {
            score += 10;
        }
        if !legacy {
            score += 10;
        }
        if !from_tree && !unique_trig && !id_is_unique_trig {
            score += 15;
        }

        let rec = build_db_gem_record(id, pob_id, &kind, name, parsed, cov_partial, cov_none);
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
    parsed: Option<DbGemJson>,
    cov_partial: i64,
    cov_none: i64,
) -> DbGemRecord {
    let is_support = kind == "support" || parsed.as_ref().is_some_and(|p| p.is_support);
    let is_lineage = parsed.as_ref().is_some_and(|p| p.is_lineage);
    let tier = parsed
        .as_ref()
        .and_then(|p| p.tier)
        .map(|t| t.round().max(0.0) as u32)
        .unwrap_or(0);
    let attr = match parsed.as_ref().map_or(0, |p| p.color) {
        1 => "str",
        2 => "dex",
        3 => "int",
        _ => "neutral",
    }
    .to_string();
    let spirit_cost = parsed
        .as_ref()
        .and_then(|p| p.level_1.as_ref())
        .and_then(|l| l.spirit_reservation_flat)
        .map(|v| v.round().max(0.0) as u32)
        .unwrap_or(0);
    let req_level = parsed
        .as_ref()
        .and_then(|p| p.level_1.as_ref())
        .and_then(|l| l.level_requirement)
        .map(|v| v.round().max(0.0) as u32)
        .filter(|&v| v > 0);
    let tag_str = parsed
        .as_ref()
        .and_then(|p| p.tag_string.as_deref())
        .unwrap_or("")
        .to_ascii_lowercase();
    let gem_type = parsed
        .as_ref()
        .and_then(|p| p.gem_type.as_deref())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_spirit = spirit_cost > 0
        || (!is_support
            && (tag_str.contains("persistent")
                || tag_str.contains("herald")
                || (gem_type == "buff" && tag_str.contains("aura"))));
    let gem_family = parsed
        .as_ref()
        .and_then(|p| p.gem_family.as_ref())
        .and_then(|f| match f {
            GemFamilyField::Single(s) => Some(s.trim().to_string()),
            GemFamilyField::List(v) => v.first().map(|s| s.trim().to_string()),
        })
        .filter(|s| !s.is_empty());

    let p = parsed;
    DbGemRecord {
        canonical_id,
        pob_id,
        variant_id: p.as_ref().and_then(|x| x.variant_id.clone()),
        name,
        is_support,
        is_spirit,
        is_lineage,
        tier,
        attr,
        spirit_cost,
        gem_family,
        req_level,
        tags: p.as_ref().map(|x| x.tags.clone()).unwrap_or_default(),
        skill_types: p
            .as_ref()
            .map(|x| x.skill_types.clone())
            .unwrap_or_default(),
        minion_skill_types: p
            .as_ref()
            .map(|x| x.minion_skill_types.clone())
            .unwrap_or_default(),
        require_skill_types: p
            .as_ref()
            .map(|x| x.require_skill_types.clone())
            .unwrap_or_default(),
        exclude_skill_types: p
            .as_ref()
            .map(|x| x.exclude_skill_types.clone())
            .unwrap_or_default(),
        ignore_minion_types: p.as_ref().is_some_and(|x| x.ignore_minion_types),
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
