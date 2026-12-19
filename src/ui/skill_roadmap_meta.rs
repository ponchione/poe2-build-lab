use std::collections::{BTreeSet, HashMap};

use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::Value as JsonValue;

use crate::buildspec::{BuildSpec, GemSpec, SkillGroup};
use crate::db::IndexDb;

#[derive(Debug, Clone, Default, Serialize)]
pub struct SkillRoadmapRankEntry {
    pub name: String,
    pub gem_id: String,
    pub attr: String,
    pub is_spirit: bool,
    pub park: bool,
    pub note: String,
    pub target_level: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_level: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_index: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillRoadmapStep {
    pub id: String,
    pub kind: String,
    pub attr: String,
    pub main: String,
    pub meta: String,
    pub detail: String,
    pub live_done: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_index: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillRoadmapAct {
    pub milestone: String,
    pub label: String,
    pub sub: String,
    pub level: u8,
    pub max_gem_level: u32,
    pub max_support_gems: u32,
    pub is_current: bool,
    pub steps: Vec<SkillRoadmapStep>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillRoadmapGroupOption {
    pub group_index: usize,
    pub label: String,
    pub active_name: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SkillRoadmapView {
    pub current_milestone: String,
    pub current_level: u8,
    pub has_live_spec: bool,
    pub rank_order: Vec<SkillRoadmapRankEntry>,
    pub jeweller_order: Vec<String>,
    pub quality_order: Vec<String>,
    pub group_options: Vec<SkillRoadmapGroupOption>,
    pub acts: Vec<SkillRoadmapAct>,
}

#[derive(Debug, Clone)]
pub(crate) struct GemMeta {
    pub(crate) name: String,
    pub(crate) is_support: bool,
    pub(crate) attr: String,
    pub(crate) tier: u32,
    pub(crate) spirit_cost: u32,
    pub(crate) is_spirit: bool,
    pub(crate) gem_family: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedSupport {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) attr: String,
    pub(crate) tier: u32,
    pub(crate) gem_family: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedGroup {
    pub(crate) group_index: Option<usize>,
    pub(crate) active_key: String,
    pub(crate) active_name: String,
    pub(crate) active_attr: String,
    pub(crate) active_tier: u32,
    pub(crate) active_level: u32,
    pub(crate) active_quality: u32,
    pub(crate) spirit_cost: u32,
    pub(crate) is_spirit: bool,
    pub(crate) role: String,
    pub(crate) full_dps: bool,
    pub(crate) sets: Vec<u8>,
    pub(crate) supports: Vec<ResolvedSupport>,
}

pub(crate) struct LiveSkillIndex {
    pub(crate) active_levels: HashMap<String, u32>,
    pub(crate) active_supports: HashMap<String, BTreeSet<String>>,
    pub(crate) active_families: HashMap<String, BTreeSet<String>>,
}

pub(crate) fn gem_identity_key(gem: &GemSpec) -> String {
    if !gem.id.trim().is_empty() {
        gem.id.trim().to_string()
    } else if let Some(sid) = gem
        .skill_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sid.to_string()
    } else {
        gem.name_spec.clone().unwrap_or_default()
    }
}

pub(crate) fn prettify_gem_id(raw: &str) -> String {
    let tail = raw.rsplit('/').next().unwrap_or(raw);
    let stripped = tail
        .strip_prefix("SkillGem")
        .or_else(|| tail.strip_prefix("SupportGem"))
        .unwrap_or(tail);
    let mut out = String::with_capacity(stripped.len() + 6);
    let mut prev_lower = false;
    for ch in stripped.chars() {
        if ch.is_ascii_uppercase() && prev_lower {
            out.push(' ');
        }
        out.push(ch);
        prev_lower = ch.is_ascii_lowercase();
    }
    let clean = out.trim();
    if clean.is_empty() {
        "Unknown Gem".to_string()
    } else {
        clean.to_string()
    }
}

pub(crate) fn lookup_gem_meta(
    gem: &GemSpec,
    db: &IndexDb,
    cache: &mut HashMap<String, GemMeta>,
) -> GemMeta {
    let key = gem_identity_key(gem);
    if let Some(hit) = cache.get(&key) {
        return hit.clone();
    }
    let row: Option<(String, String, String)> = if key.is_empty() {
        None
    } else {
        db.connection()
            .query_row(
                "SELECT kind, name, json FROM entities \
                 WHERE kind IN ('gem', 'support', 'skill') AND scope = '' \
                   AND (id = ?1 OR pob_id = ?1) \
                 ORDER BY CASE kind WHEN 'gem' THEN 0 WHEN 'support' THEN 1 ELSE 2 END LIMIT 1",
                params![&key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .ok()
            .flatten()
    };

    let meta = if let Some((kind, name, raw_json)) = row {
        let val: JsonValue = serde_json::from_str(&raw_json).unwrap_or(JsonValue::Null);
        let is_support = kind == "support"
            || val
                .get("is_support")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
        let attr = match val.get("color").and_then(JsonValue::as_u64).unwrap_or(0) {
            1 => "str",
            2 => "dex",
            3 => "int",
            _ => "neutral",
        }
        .to_string();
        let tier = val
            .get("tier")
            .and_then(JsonValue::as_f64)
            .map(|t| t.round().max(0.0) as u32)
            .unwrap_or(0);
        let spirit_cost = val
            .pointer("/level_1/spiritReservationFlat")
            .and_then(JsonValue::as_f64)
            .map(|v| v.round().max(0.0) as u32)
            .unwrap_or(0);
        let tag_str = val
            .get("tag_string")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let gem_type = val
            .get("gem_type")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_spirit = spirit_cost > 0
            || (!is_support
                && (tag_str.contains("persistent")
                    || tag_str.contains("herald")
                    || (gem_type == "buff" && tag_str.contains("aura"))));
        let gem_family = val
            .get("gem_family")
            .and_then(|v| {
                v.as_str().map(ToOwned::to_owned).or_else(|| {
                    v.as_array()
                        .and_then(|a| a.first()?.as_str().map(ToOwned::to_owned))
                })
            })
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let display_name = gem
            .name_spec
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                if name.trim().is_empty() {
                    prettify_gem_id(&key)
                } else {
                    name
                }
            });
        GemMeta {
            name: display_name,
            is_support,
            attr,
            tier,
            spirit_cost,
            is_spirit,
            gem_family,
        }
    } else {
        let lower = key.to_ascii_lowercase();
        let display_name = gem
            .name_spec
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| prettify_gem_id(&key));
        GemMeta {
            name: display_name,
            is_support: lower.contains("supportgem") || lower.ends_with("support"),
            attr: "neutral".to_string(),
            tier: 0,
            spirit_cost: 0,
            is_spirit: false,
            gem_family: None,
        }
    };

    cache.insert(key, meta.clone());
    meta
}

pub(crate) fn pick_primary_active_gem<'a>(
    group: &'a SkillGroup,
    db: &IndexDb,
    cache: &mut HashMap<String, GemMeta>,
) -> Option<&'a GemSpec> {
    let preferred = group.main_active_skill.saturating_sub(1) as usize;
    if let Some(g) = group.gems.get(preferred)
        && g.enabled
        && !lookup_gem_meta(g, db, cache).is_support
    {
        return Some(g);
    }
    group
        .gems
        .iter()
        .find(|g| g.enabled && !lookup_gem_meta(g, db, cache).is_support)
        .or_else(|| group.gems.iter().find(|g| g.enabled))
}

pub(crate) fn build_current_group_lookup(
    spec: &BuildSpec,
    db: &IndexDb,
    cache: &mut HashMap<String, GemMeta>,
) -> HashMap<String, usize> {
    let mut map = HashMap::new();
    for (idx, grp) in spec.skills.iter().enumerate() {
        if let Some(active) = pick_primary_active_gem(grp, db, cache) {
            let key = gem_identity_key(active);
            if !key.is_empty() {
                map.entry(key).or_insert(idx + 1);
            }
        }
    }
    map
}

pub(crate) fn build_group_options(
    spec: &BuildSpec,
    db: &IndexDb,
    cache: &mut HashMap<String, GemMeta>,
) -> Vec<SkillRoadmapGroupOption> {
    spec.skills
        .iter()
        .enumerate()
        .map(|(idx, grp)| {
            let active_name = pick_primary_active_gem(grp, db, cache)
                .map(|g| lookup_gem_meta(g, db, cache).name)
                .unwrap_or_else(|| format!("Group {}", idx + 1));
            let label = grp
                .label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| active_name.clone());
            SkillRoadmapGroupOption {
                group_index: idx + 1,
                label,
                active_name,
            }
        })
        .collect()
}

pub(crate) fn resolve_group(
    group: &SkillGroup,
    current_group_lookup: &HashMap<String, usize>,
    db: &IndexDb,
    cache: &mut HashMap<String, GemMeta>,
) -> Option<ResolvedGroup> {
    let active = pick_primary_active_gem(group, db, cache)?;
    let active_key = gem_identity_key(active);
    let active_meta = lookup_gem_meta(active, db, cache);
    let role_lower = group.role.trim().to_ascii_lowercase();
    let role_is_spirit = matches!(
        role_lower.as_str(),
        "aura" | "herald" | "persistent" | "spirit_buff" | "aura_reservation"
    );

    let mut supports = Vec::new();
    for gem in &group.gems {
        if !gem.enabled || std::ptr::eq(gem, active) {
            continue;
        }
        let gm = lookup_gem_meta(gem, db, cache);
        if gm.is_support {
            supports.push(ResolvedSupport {
                key: gem_identity_key(gem),
                name: gm.name,
                attr: gm.attr,
                tier: gm.tier,
                gem_family: gm.gem_family,
            });
        }
    }

    let mut sets = if group.sets.is_empty() {
        vec![1]
    } else {
        group.sets.clone()
    };
    sets.sort_unstable();
    sets.dedup();

    Some(ResolvedGroup {
        group_index: current_group_lookup.get(&active_key).copied(),
        active_key,
        active_name: active_meta.name,
        active_attr: active_meta.attr,
        active_tier: active_meta.tier,
        active_level: active.level.max(1),
        active_quality: active.quality,
        spirit_cost: active_meta.spirit_cost,
        is_spirit: active_meta.is_spirit || role_is_spirit,
        role: group.role.trim().to_string(),
        full_dps: group.full_dps,
        sets,
        supports,
    })
}

pub(crate) fn build_live_index(
    live_spec: &BuildSpec,
    db: &IndexDb,
    cache: &mut HashMap<String, GemMeta>,
) -> LiveSkillIndex {
    let mut active_levels = HashMap::new();
    let mut active_supports: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut active_families: HashMap<String, BTreeSet<String>> = HashMap::new();
    let empty_lookup = HashMap::new();

    for grp in &live_spec.skills {
        if !grp.enabled {
            continue;
        }
        if let Some(rg) = resolve_group(grp, &empty_lookup, db, cache) {
            active_levels
                .entry(rg.active_key.clone())
                .and_modify(|lv: &mut u32| *lv = (*lv).max(rg.active_level))
                .or_insert(rg.active_level);
            let sup_set = active_supports.entry(rg.active_key.clone()).or_default();
            let fam_set = active_families.entry(rg.active_key).or_default();
            for s in rg.supports {
                sup_set.insert(s.key);
                if let Some(fam) = s.gem_family {
                    fam_set.insert(fam.to_ascii_lowercase());
                }
            }
        }
    }

    LiveSkillIndex {
        active_levels,
        active_supports,
        active_families,
    }
}

pub(crate) fn live_has_support(
    live: &LiveSkillIndex,
    active_key: &str,
    sup: &ResolvedSupport,
) -> bool {
    if live
        .active_supports
        .get(active_key)
        .is_some_and(|set| set.contains(&sup.key))
    {
        return true;
    }
    sup.gem_family.as_ref().is_some_and(|fam| {
        live.active_families
            .get(active_key)
            .is_some_and(|fams| fams.contains(&fam.to_ascii_lowercase()))
    })
}
