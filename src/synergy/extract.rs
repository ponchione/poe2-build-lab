use std::collections::BTreeSet;
use std::iter;

use crate::ingest::{
    clean_skilltree_stat_text, extract_overlay_unique_lines_from_raw, push_unique,
    strip_leading_pob_tags,
};

use super::conflicts::{UniqueEquipSlot, derive_unique_slot};
pub(super) use super::lean_json::DOMAIN_TERMS;
use super::lean_json::{LeanEntityJson, LeanGrantedEffect};
use super::ranking::{EntityDedupKey, build_entity_dedup_key};
use super::text_match::contains_any;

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
    pub(super) active_effects: Vec<LeanGrantedEffect>,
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

fn extract_entity_text_lines(kind: &str, name: &str, raw: &LeanEntityJson) -> Vec<String> {
    let mut out = Vec::new();
    match kind {
        "gem" | "support" => {
            let stat_set_lines = raw.stat_sets.iter().flat_map(|ss| &ss.described_lines);
            let texts = raw.description.iter().chain(&raw.additional_descriptions);
            push_lines(&mut out, texts.chain(stat_set_lines));
        }
        "unique" => {
            for lines in [
                &raw.buff_lines,
                &raw.enchant_lines,
                &raw.rune_lines,
                &raw.implicit_lines,
                &raw.explicit_lines,
            ] {
                push_lines(&mut out, lines);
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
                push_lines(&mut out, imp.iter().chain(&exp));
            }
        }
        "passive" => {
            push_lines(&mut out, &raw.clean_stats);
            if raw.clean_stats.is_empty() {
                push_lines(
                    &mut out,
                    raw.stats.iter().map(|s| clean_skilltree_stat_text(s)),
                );
            }
            if out.is_empty() {
                let variant_stats = raw.variant_effects.iter().flat_map(|eff| &eff.stats);
                push_lines(
                    &mut out,
                    variant_stats.map(|s| clean_skilltree_stat_text(s)),
                );
            }
        }
        _ => return out,
    }
    if out.is_empty() || raw.has_overlay {
        let unique_texts = raw.implicit.iter().chain(&raw.stat);
        let overlay_texts = raw
            .body
            .iter()
            .chain(&raw.lines)
            .chain(unique_texts.filter(|_| kind == "unique"));
        for line in overlay_texts.flat_map(|text| text.lines()) {
            push_unique(&mut out, &strip_leading_pob_tags(line));
        }
    }
    out
}

fn push_lines<S: AsRef<str>>(out: &mut Vec<String>, texts: impl IntoIterator<Item = S>) {
    for text in texts {
        for line in text.as_ref().lines() {
            push_unique(out, line.trim());
        }
    }
}

fn extract_entity_tags(
    kind: &str,
    scope: &str,
    category: &str,
    raw: &LeanEntityJson,
) -> Vec<String> {
    let own_tags = raw.tags.iter().map(String::as_str);
    let mut tags: Vec<&str> = Vec::new();
    match kind {
        "gem" | "support" => tags.extend(own_tags.clone()),
        "unique" => {
            let fields = [&raw.category, &raw.item_type, &raw.base_name, &raw.league];
            tags.extend(fields.into_iter().filter_map(|field| field.as_deref()));
            tags.extend(own_tags.clone());
        }
        "passive" => {
            tags.push(category);
            if let Some(asc_id) = &raw.ascendancy_id {
                tags.extend(["ascendancy", asc_id]);
            }
            tags.extend(raw.ascendancy_name.as_deref());
            tags.push(scope);
        }
        _ => {}
    }
    if raw.has_overlay {
        tags.extend(own_tags);
        tags.push("overlay");
    }
    let mut unique_tags = Vec::new();
    for tag in tags {
        push_unique(&mut unique_tags, tag);
    }
    unique_tags
}

fn collect_significant_tags_lower(
    tags_lower: &[String],
    active_effects: &[LeanGrantedEffect],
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
    let tags = tags_lower
        .iter()
        .filter(|tag| !BOILERPLATE.contains(&tag.as_str()))
        .cloned();
    let skill_types = active_effects
        .iter()
        .flat_map(|effect| &effect.skill_types)
        .map(|skill_type| skill_type.to_ascii_lowercase())
        .filter(|skill_type| SIGNIFICANT_TYPES.contains(&skill_type.as_str()));
    tags.chain(skill_types).collect()
}

pub(super) fn collect_domain_terms_mask(
    name_lower: &str,
    lines_lower: &[String],
    tags_lower: &[String],
) -> u64 {
    let words: Vec<&str> = iter::once(name_lower)
        .chain(tags_lower.iter().map(String::as_str))
        .chain(lines_lower.iter().map(String::as_str))
        .collect();
    let blob = words.join(" ");
    DOMAIN_TERMS
        .iter()
        .enumerate()
        .filter(|(_, (_, needles))| contains_any(&blob, needles))
        .fold(0, |mask, (idx, _)| mask | 1 << idx)
}

pub(super) fn materialize_domain_terms(mask: u64) -> Vec<String> {
    DOMAIN_TERMS
        .iter()
        .enumerate()
        .filter(|(idx, _)| mask & (1 << idx) != 0)
        .map(|(_, (term, _))| term.to_string())
        .collect()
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
    let dedup_key = build_entity_dedup_key(kind, name, raw.gem_family.as_deref());
    let class_name = raw.ascendancy_class.or(raw.scope_class).or_else(|| {
        (kind == "passive" && !scope.is_empty() && raw.ascendancy_id.is_none())
            .then(|| scope.to_string())
    });
    let mut active_effects = raw.granted_effects;
    active_effects.retain(|effect| !effect.is_support);
    if active_effects.is_empty()
        && (!raw.skill_types.is_empty() || !raw.minion_skill_types.is_empty())
    {
        active_effects.push(LeanGrantedEffect {
            is_support: false,
            skill_types: raw.skill_types,
            minion_skill_types: raw.minion_skill_types,
            cannot_be_supported: raw.cannot_be_supported,
        });
    }
    let significant_tags = collect_significant_tags_lower(&tags_lower, &active_effects);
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
