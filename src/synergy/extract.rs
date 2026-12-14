use std::collections::BTreeSet;

use crate::ingest::{
    clean_skilltree_stat_text, extract_overlay_unique_lines_from_raw, strip_leading_pob_tags,
};

use super::conflicts::{UniqueEquipSlot, derive_unique_slot};
pub(super) use super::lean_json::DOMAIN_TERMS;
use super::lean_json::LeanEntityJson;
use super::ranking::{EntityDedupKey, build_entity_dedup_key};

#[derive(Clone)]
pub(super) struct ActiveSkillEffectTypes {
    pub(super) skill_types: BTreeSet<String>,
    pub(super) minion_skill_types: BTreeSet<String>,
    pub(super) cannot_be_supported: bool,
}

pub(super) struct CachedEntityExtract {
    pub(super) category: &'static str,
    pub(super) is_ascendancy_start: bool,
    pub(super) name_lower: String,
    pub(super) all_lines: Vec<String>,
    pub(super) all_lines_lower: Vec<String>,
    pub(super) tags: Vec<String>,
    pub(super) tags_lower: Vec<String>,
    pub(super) ascendancy_id: Option<String>,
    pub(super) ascendancy_name: Option<String>,
    pub(super) class_name: Option<String>,
    pub(super) unique_slot: Option<UniqueEquipSlot>,
    pub(super) active_effects: Vec<ActiveSkillEffectTypes>,
    pub(super) require_skill_types: Vec<String>,
    pub(super) exclude_skill_types: Vec<String>,
    pub(super) ignore_minion_types: bool,
    pub(super) significant_tags: BTreeSet<String>,
    pub(super) domain_terms_mask: u64,
    pub(super) dedup_key: EntityDedupKey,
}

pub(super) fn classify_entity_category(kind: &str, raw: &LeanEntityJson) -> &'static str {
    match kind {
        "gem" => "gem",
        "support" => "support",
        "unique" => "unique",
        "passive" => {
            let is_asc = raw.ascendancy_id.is_some();
            if raw.is_keystone {
                "keystone"
            } else if is_asc && raw.is_notable {
                "ascendancy_notable"
            } else if is_asc && raw.is_multiple_choice_option {
                "ascendancy_option"
            } else if is_asc {
                "ascendancy_passive"
            } else if raw.is_notable {
                "notable"
            } else {
                "passive"
            }
        }
        _ => "other",
    }
}

pub(super) fn category_rank(cat: &str) -> u8 {
    match cat {
        "gem" => 0,
        "unique" => 1,
        "keystone" => 2,
        "ascendancy_notable" => 3,
        "ascendancy_option" => 4,
        "support" => 5,
        "notable" => 6,
        "ascendancy_passive" => 7,
        _ => 8,
    }
}

fn push_unique_line(out: &mut Vec<String>, line: &str) {
    let trimmed = line.trim();
    if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
        out.push(trimmed.to_string());
    }
}

fn push_split_lines(out: &mut Vec<String>, text: &str, strip_pob: bool) {
    for sub in text.lines() {
        if strip_pob {
            let cleaned = strip_leading_pob_tags(sub.trim());
            push_unique_line(out, &cleaned);
        } else {
            push_unique_line(out, sub);
        }
    }
}

fn extract_entity_text_lines(kind: &str, name: &str, raw: &LeanEntityJson) -> Vec<String> {
    let mut out = Vec::new();
    match kind {
        "gem" | "support" => {
            if let Some(desc) = raw.description.as_deref() {
                push_split_lines(&mut out, desc, false);
            }
            for desc in &raw.additional_descriptions {
                push_split_lines(&mut out, desc, false);
            }
            for ss in &raw.stat_sets {
                for l in &ss.described_lines {
                    push_split_lines(&mut out, l, false);
                }
            }
        }
        "unique" => {
            for list in [
                &raw.buff_lines,
                &raw.enchant_lines,
                &raw.rune_lines,
                &raw.implicit_lines,
                &raw.explicit_lines,
            ] {
                for l in list {
                    push_split_lines(&mut out, l, false);
                }
            }
            if out.is_empty()
                && let Some(raw_text) = raw.raw.as_deref()
            {
                let eff_name = if name.is_empty() {
                    raw.name.as_deref().unwrap_or("")
                } else {
                    name
                };
                let (imp, exp) = extract_overlay_unique_lines_from_raw(
                    raw_text,
                    eff_name,
                    raw.base_name.as_deref(),
                );
                for l in imp.into_iter().chain(exp) {
                    push_split_lines(&mut out, &l, false);
                }
            }
        }
        "passive" => {
            if !raw.clean_stats.is_empty() {
                for l in &raw.clean_stats {
                    push_split_lines(&mut out, l, false);
                }
            } else {
                for s in &raw.stats {
                    let cleaned = clean_skilltree_stat_text(s);
                    push_split_lines(&mut out, &cleaned, false);
                }
            }
            if out.is_empty() {
                for eff in &raw.variant_effects {
                    for st in &eff.stats {
                        let cleaned = clean_skilltree_stat_text(st);
                        push_split_lines(&mut out, &cleaned, false);
                    }
                }
            }
        }
        _ => return out,
    }
    if out.is_empty() || raw.has_overlay {
        if let Some(body) = raw.body.as_deref() {
            push_split_lines(&mut out, body, true);
        }
        for l in &raw.lines {
            push_split_lines(&mut out, l, true);
        }
        if kind == "unique" {
            for s in [raw.implicit.as_deref(), raw.stat.as_deref()]
                .into_iter()
                .flatten()
            {
                push_split_lines(&mut out, s, true);
            }
        }
    }
    out
}

fn extract_entity_tags(
    kind: &str,
    scope: &str,
    category: &'static str,
    raw: &LeanEntityJson,
) -> Vec<String> {
    let mut tags = Vec::new();
    let mut push_unique = |val: &str| {
        if !val.is_empty() && !tags.iter().any(|t| t == val) {
            tags.push(val.to_string());
        }
    };
    match kind {
        "gem" | "support" => {
            for t in &raw.tags {
                push_unique(t);
            }
        }
        "unique" => {
            for v in [
                raw.category.as_deref(),
                raw.item_type.as_deref(),
                raw.base_name.as_deref(),
                raw.league.as_deref(),
            ]
            .into_iter()
            .flatten()
            {
                push_unique(v);
            }
            for t in &raw.tags {
                push_unique(t);
            }
        }
        "passive" => {
            push_unique(category);
            if let Some(aid) = raw.ascendancy_id.as_deref() {
                push_unique("ascendancy");
                push_unique(aid);
            }
            if let Some(aname) = raw.ascendancy_name.as_deref() {
                push_unique(aname);
            }
            if !scope.is_empty() {
                push_unique(scope);
            }
        }
        _ => {}
    }
    if raw.has_overlay {
        for t in &raw.tags {
            push_unique(t);
        }
        push_unique("overlay");
    }
    tags
}

fn collect_significant_tags_lower(
    tags_lower: &[String],
    skill_types: &BTreeSet<String>,
) -> BTreeSet<String> {
    const BOILERPLATE: &[&str] = &[
        "grants_active_skill",
        "support",
        "notable",
        "keystone",
        "passive",
        "anointable",
        "repeatable",
        "strength",
        "dexterity",
        "intelligence",
        "sustained",
        "conditional",
        "persistent",
        "buff",
        "ascendancy",
        "ascendancy_notable",
        "ascendancy_option",
        "ascendancy_passive",
    ];
    let mut out = BTreeSet::new();
    for low in tags_lower {
        if !BOILERPLATE.contains(&low.as_str()) {
            out.insert(low.clone());
        }
    }
    const SIGNIFICANT_TYPES: &[&str] = &[
        "attack",
        "spell",
        "melee",
        "projectile",
        "area",
        "fire",
        "cold",
        "lightning",
        "chaos",
        "physical",
        "minion",
        "totem",
        "curse",
        "trap",
        "grenade",
        "warcry",
        "shapeshift",
        "strike",
        "slam",
        "bow",
        "crossbow",
        "spear",
        "sword",
        "quarterstaff",
        "shield",
    ];
    for st in skill_types {
        let low = st.to_ascii_lowercase();
        if SIGNIFICANT_TYPES.contains(&low.as_str()) {
            out.insert(low);
        }
    }
    out
}

pub(super) fn collect_domain_terms_mask(
    name_lower: &str,
    lines_lower: &[String],
    tags_lower: &[String],
) -> u64 {
    let cap = name_lower.len()
        + 1
        + tags_lower.iter().map(|t| t.len() + 1).sum::<usize>()
        + lines_lower.iter().map(|l| l.len() + 1).sum::<usize>();
    let mut blob = String::with_capacity(cap);
    blob.push_str(name_lower);
    blob.push(' ');
    for t in tags_lower {
        blob.push_str(t);
        blob.push(' ');
    }
    for l in lines_lower {
        blob.push_str(l);
        blob.push(' ');
    }

    let mut mask = 0u64;
    for (idx, &(_, needles)) in DOMAIN_TERMS.iter().enumerate() {
        if needles.iter().any(|n| blob.contains(n)) {
            mask |= 1u64 << idx;
        }
    }
    mask
}

pub(super) fn materialize_domain_terms(mut mask: u64) -> Vec<String> {
    let mut out = Vec::with_capacity(mask.count_ones() as usize);
    while mask != 0 {
        let bit = mask.trailing_zeros() as usize;
        out.push(DOMAIN_TERMS[bit].0.to_string());
        mask &= mask - 1;
    }
    out
}

pub(super) fn extract_cached_entity(
    kind: &str,
    name: &str,
    scope: &str,
    raw: LeanEntityJson,
) -> CachedEntityExtract {
    let category = classify_entity_category(kind, &raw);
    let all_lines = extract_entity_text_lines(kind, name, &raw);
    let all_lines_lower: Vec<String> = all_lines.iter().map(|l| l.to_ascii_lowercase()).collect();
    let tags = extract_entity_tags(kind, scope, category, &raw);
    let tags_lower: Vec<String> = tags.iter().map(|t| t.to_ascii_lowercase()).collect();
    let name_lower = name.to_ascii_lowercase();
    let unique_slot = if kind == "unique" {
        derive_unique_slot(
            raw.item_type.as_deref(),
            raw.category.as_deref(),
            raw.base_name.as_deref(),
        )
    } else {
        None
    };
    let dedup_key = build_entity_dedup_key(
        kind,
        name,
        if kind == "support" {
            raw.gem_family.as_deref()
        } else {
            None
        },
    );
    let class_name = raw.ascendancy_class.or(raw.scope_class).or_else(|| {
        if kind == "passive" && !scope.is_empty() && raw.ascendancy_id.is_none() {
            Some(scope.to_string())
        } else {
            None
        }
    });
    let mut active_effects: Vec<ActiveSkillEffectTypes> = Vec::new();
    let mut union_skill_types: BTreeSet<String> = BTreeSet::new();
    if !raw.granted_effects.is_empty() {
        for ge in raw.granted_effects {
            if ge.is_support {
                continue;
            }
            let st: BTreeSet<String> = ge.skill_types.into_iter().collect();
            union_skill_types.extend(st.iter().cloned());
            let mst: BTreeSet<String> = ge.minion_skill_types.into_iter().collect();
            active_effects.push(ActiveSkillEffectTypes {
                skill_types: st,
                minion_skill_types: mst,
                cannot_be_supported: ge.cannot_be_supported,
            });
        }
    }
    if active_effects.is_empty()
        && (!raw.skill_types.is_empty() || !raw.minion_skill_types.is_empty())
    {
        let st: BTreeSet<String> = raw.skill_types.into_iter().collect();
        union_skill_types.extend(st.iter().cloned());
        let mst: BTreeSet<String> = raw.minion_skill_types.into_iter().collect();
        active_effects.push(ActiveSkillEffectTypes {
            skill_types: st,
            minion_skill_types: mst,
            cannot_be_supported: raw.cannot_be_supported,
        });
    }
    let significant_tags = collect_significant_tags_lower(&tags_lower, &union_skill_types);
    let domain_terms_mask = collect_domain_terms_mask(&name_lower, &all_lines_lower, &tags_lower);

    CachedEntityExtract {
        category,
        is_ascendancy_start: raw.is_ascendancy_start,
        name_lower,
        all_lines,
        all_lines_lower,
        tags,
        tags_lower,
        ascendancy_id: raw.ascendancy_id,
        ascendancy_name: raw.ascendancy_name,
        class_name,
        unique_slot,
        active_effects,
        require_skill_types: raw.require_skill_types,
        exclude_skill_types: raw.exclude_skill_types,
        ignore_minion_types: raw.ignore_minion_types,
        significant_tags,
        domain_terms_mask,
        dedup_key,
    }
}
