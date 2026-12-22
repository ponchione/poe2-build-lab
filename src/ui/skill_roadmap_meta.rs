use std::collections::{BTreeSet, HashMap};

use serde::Serialize;

use crate::buildspec::{BuildSpec, GemSpec, SkillGroup};
use crate::db::{IndexDb, SkillStatSetInfo};

use super::skill_roadmap_index::load_or_cache_gem_meta_index;
use super::skill_roadmap_stage::SkillRoadmapActiveGroup;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gem_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supports: Vec<String>,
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

#[derive(Debug, Clone, Serialize)]
pub struct SkillRoadmapOption {
    pub id: String,
    pub gem_id: String,
    pub name: String,
    pub attr: String,
    pub category: String,
    pub tier: u32,
    pub is_spirit: bool,
    pub spirit_cost: u32,
    pub req_label: String,
    pub why: String,
    pub description: String,
    pub pob_verified: bool,
    pub unparsed_count: u32,
    pub live_equipped: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillRoadmapOptionalAct {
    pub milestone: String,
    pub label: String,
    pub sub: String,
    pub max_gem_level: u32,
    pub is_current: bool,
    pub from_earlier: bool,
    pub options: Vec<SkillRoadmapOption>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_groups: Vec<SkillRoadmapActiveGroup>,
    pub acts: Vec<SkillRoadmapAct>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub optional_acts: Vec<SkillRoadmapOptionalAct>,
}

#[derive(Debug, Clone)]
pub(crate) struct GemMeta {
    pub(crate) canonical_id: String,
    pub(crate) name: String,
    pub(crate) is_support: bool,
    pub(crate) attr: String,
    pub(crate) tier: u32,
    pub(crate) spirit_cost: u32,
    pub(crate) is_spirit: bool,
    pub(crate) gem_family: Option<String>,
    pub(crate) primary_ge_id: Option<String>,
    pub(crate) stat_sets: Vec<SkillStatSetInfo>,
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

impl ResolvedGroup {
    /// Whether this is a weapon's basic attack, whose level and support sockets follow character
    /// level instead of uncut gems and Jeweller's Orbs.
    pub(crate) fn is_default_attack(&self) -> bool {
        self.active_key.contains("/SkillGemPlayerDefault")
    }

    /// What opens the `link`-th support socket; every skill starts with two.
    pub(crate) fn socket_source(&self, link: usize) -> Option<&'static str> {
        match (link, self.is_default_attack()) {
            (3, false) => Some("Lesser Jeweller"),
            (4, false) => Some("Greater Jeweller"),
            (5, false) => Some("Perfect Jeweller"),
            (3, true) => Some("Opens at Lv 40"),
            (4, true) => Some("Opens at Lv 65"),
            (5, true) => Some("Opens at Lv 90"),
            _ => None,
        }
    }
}

pub(crate) struct LiveSkillIndex {
    pub(crate) active_levels: HashMap<String, u32>,
    pub(crate) active_supports: HashMap<String, BTreeSet<String>>,
    pub(crate) active_family_max_tier: HashMap<String, HashMap<String, u32>>,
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
        gem.name_spec.clone().unwrap_or_default().trim().to_string()
    }
}

pub(crate) fn canonical_gem_key(
    gem: &GemSpec,
    db: &IndexDb,
    cache: &mut HashMap<String, GemMeta>,
) -> String {
    lookup_gem_meta(gem, db, cache).canonical_id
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
    let explicit_name = gem
        .name_spec
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let meta = if !key.is_empty()
        && let Some(found) = load_or_cache_gem_meta_index(db).lookup(&key)
    {
        let mut cloned = found.clone();
        cloned.name = explicit_name.unwrap_or_else(|| {
            if cloned.name.trim().is_empty() {
                prettify_gem_id(&key)
            } else {
                cloned.name
            }
        });
        cloned
    } else {
        let lower = key.to_ascii_lowercase();
        GemMeta {
            canonical_id: key.clone(),
            name: explicit_name.unwrap_or_else(|| prettify_gem_id(&key)),
            is_support: lower.contains("supportgem") || lower.ends_with("support"),
            attr: "neutral".to_string(),
            tier: 0,
            spirit_cost: 0,
            is_spirit: false,
            gem_family: None,
            primary_ge_id: None,
            stat_sets: Vec::new(),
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

pub(crate) fn resolve_group(
    group: &SkillGroup,
    current_group_lookup: &HashMap<String, usize>,
    db: &IndexDb,
    cache: &mut HashMap<String, GemMeta>,
) -> Option<ResolvedGroup> {
    let active = pick_primary_active_gem(group, db, cache)?;
    let active_meta = lookup_gem_meta(active, db, cache);
    let active_key = active_meta.canonical_id.clone();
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
                key: gm.canonical_id,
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
    let mut active_family_max_tier: HashMap<String, HashMap<String, u32>> = HashMap::new();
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
            let fam_map = active_family_max_tier.entry(rg.active_key).or_default();
            for s in rg.supports {
                sup_set.insert(s.key);
                if let Some(fam) = s.gem_family {
                    fam_map
                        .entry(fam.to_ascii_lowercase())
                        .and_modify(|t| *t = (*t).max(s.tier))
                        .or_insert(s.tier);
                }
            }
        }
    }

    LiveSkillIndex {
        active_levels,
        active_supports,
        active_family_max_tier,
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
    if sup.tier == 0 {
        return false;
    }
    sup.gem_family.as_ref().is_some_and(|fam| {
        live.active_family_max_tier
            .get(active_key)
            .and_then(|fams| fams.get(&fam.to_ascii_lowercase()))
            .is_some_and(|&live_tier| live_tier >= sup.tier)
    })
}
