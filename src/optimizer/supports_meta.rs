use anyhow::{Context, Result, bail};
use rusqlite::{OptionalExtension, params};
use serde_json::Value as JsonValue;

use crate::buildspec::SkillGroup;
use crate::db::{IndexDb, SkillStatSetInfo, extract_primary_stat_sets};

pub(crate) struct ResolvedGroupStatSet {
    pub(crate) active_stat_set_index: u32,
    pub(crate) active_stat_set_label: Option<String>,
    pub(crate) available_stat_sets: Vec<SkillStatSetInfo>,
}

pub(crate) fn resolve_skill_entity_json(db: &IndexDb, skill_id: &str) -> Result<Option<JsonValue>> {
    if let Some(skill_row) = db.get_entity("skill", skill_id, "")? {
        return Ok(Some(skill_row.json));
    }
    let raw: Option<String> = db
        .connection()
        .query_row(
            "SELECT json FROM entities WHERE kind = 'gem' AND scope = '' \
             AND (json_extract(json, '$.granted_effect_id') = ?1 \
                  OR EXISTS (SELECT 1 FROM json_each(json, '$.granted_effects') WHERE json_extract(value, '$.id') = ?1)) \
             ORDER BY CASE WHEN json_extract(json, '$.granted_effect_id') = ?1 THEN 0 ELSE 1 END, id ASC LIMIT 1",
            params![skill_id],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(|s| {
        serde_json::from_str(&s)
            .with_context(|| format!("invalid JSON payload for gem matching '{skill_id}'"))
    })
    .transpose()
}

fn lookup_active_gem_entity(
    db: &IndexDb,
    gem_id: &str,
    skill_id: Option<&str>,
) -> Result<Option<(String, JsonValue)>> {
    if !gem_id.is_empty() {
        let row: Option<(String, String, String)> = db
            .connection()
            .query_row(
                "SELECT id, kind, json FROM entities \
                 WHERE kind IN ('gem', 'support', 'skill') AND scope = '' \
                   AND (id = ?1 OR pob_id = ?1) \
                 ORDER BY CASE WHEN id = ?1 THEN 0 ELSE 1 END, \
                          CASE kind WHEN 'gem' THEN 0 WHEN 'skill' THEN 1 ELSE 2 END LIMIT 1",
                params![gem_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((id, kind, raw)) = row {
            if kind == "support" {
                return Ok(None);
            }
            let val: JsonValue = serde_json::from_str(&raw)
                .with_context(|| format!("invalid JSON payload for entity '{id}'"))?;
            return Ok(Some((id, val)));
        }
    }
    let lookup = skill_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| (!gem_id.is_empty()).then_some(gem_id));
    if let Some(sid) = lookup
        && let Some(val) = resolve_skill_entity_json(db, sid)?
    {
        return Ok(Some((sid.to_string(), val)));
    }
    Ok(None)
}

pub(crate) fn apply_group_stat_set_override(
    db: &IndexDb,
    group: &mut SkillGroup,
    requested_stat_set: Option<u32>,
) -> Result<ResolvedGroupStatSet> {
    if requested_stat_set == Some(0) {
        bail!("stat_set must be >= 1 (1-based)");
    }
    let preferred = group.main_active_skill.saturating_sub(1) as usize;
    let candidate_indices: Vec<usize> = std::iter::once(preferred)
        .filter(|&i| i < group.gems.len())
        .chain((0..group.gems.len()).filter(|&i| i != preferred))
        .collect();

    for idx in candidate_indices {
        if !group.gems[idx].enabled {
            continue;
        }
        let Some((entity_id, entity_json)) =
            lookup_active_gem_entity(db, &group.gems[idx].id, group.gems[idx].skill_id.as_deref())?
        else {
            continue;
        };
        let (primary_ge_id, available_stat_sets) =
            extract_primary_stat_sets(&entity_id, &entity_json);
        if let Some(req_idx) = requested_stat_set {
            if !available_stat_sets.is_empty() && (req_idx as usize) > available_stat_sets.len() {
                let choices: Vec<String> = available_stat_sets
                    .iter()
                    .map(|s| format!("{}: {}", s.index, s.label))
                    .collect();
                bail!(
                    "stat_set {req_idx} is out of range for '{}' (available: {})",
                    entity_id,
                    choices.join(", ")
                );
            }
            if let Some(ref ge_id) = primary_ge_id {
                group.gems[idx].stat_set.insert(ge_id.clone(), req_idx);
                group.gems[idx]
                    .stat_set_calcs
                    .insert(ge_id.clone(), req_idx);
            }
        }
        let active_stat_set_index = requested_stat_set
            .or_else(|| {
                primary_ge_id
                    .as_deref()
                    .and_then(|ge| group.gems[idx].stat_set.get(ge).copied())
            })
            .unwrap_or(1);
        let active_stat_set_label = available_stat_sets
            .iter()
            .find(|s| s.index == active_stat_set_index)
            .map(|s| s.label.clone());
        return Ok(ResolvedGroupStatSet {
            active_stat_set_index,
            active_stat_set_label,
            available_stat_sets,
        });
    }

    Ok(ResolvedGroupStatSet {
        active_stat_set_index: requested_stat_set.unwrap_or(1),
        active_stat_set_label: None,
        available_stat_sets: Vec::new(),
    })
}

pub(crate) fn extract_gem_families(val: Option<&JsonValue>) -> Vec<String> {
    match val {
        Some(JsonValue::String(s)) => s
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(ToString::to_string)
            .collect(),
        Some(JsonValue::Array(arr)) => arr
            .iter()
            .filter_map(JsonValue::as_str)
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(ToString::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn extract_string_array(val: Option<&JsonValue>) -> Vec<String> {
    val.and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(JsonValue::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn collect_support_conditional_lines(
    obj: &serde_json::Map<String, JsonValue>,
    description: &str,
) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut push_if_conditional = |raw: &str| {
        let clean = raw.replace('\n', " ").trim().to_string();
        if !clean.is_empty()
            && is_conditional_support_text(&clean)
            && !lines.iter().any(|existing| existing == &clean)
        {
            lines.push(clean);
        }
    };

    if !description.is_empty() {
        push_if_conditional(description);
    }

    if let Some(cov) = obj.get("coverage_lines").and_then(JsonValue::as_array) {
        for item in cov {
            if let Some(line) = item.get("line").and_then(JsonValue::as_str) {
                push_if_conditional(line);
            }
        }
    }

    if let Some(stat_sets) = obj.get("stat_sets").and_then(JsonValue::as_array) {
        for ss in stat_sets {
            if let Some(desc_lines) = ss.get("described_lines").and_then(JsonValue::as_array) {
                for line in desc_lines.iter().filter_map(JsonValue::as_str) {
                    push_if_conditional(line);
                }
            }
        }
    }

    lines
}

/// Detects conditional-padding clauses in support gem stat text / descriptions (mirroring
/// Pass 2's conditional review plus PoE 2 charge/ailment/enemy-state conditions).
pub fn is_conditional_support_text(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "if you",
        "if you've",
        "while ",
        "when you",
        "recently",
        "on low life",
        "on full life",
        "against enemies",
        "against targets",
        "against rare",
        "against unique",
        "against ignited",
        "against chilled",
        "against frozen",
        "against shocked",
        "against bleeding",
        "against poisoned",
        "against blinded",
        "against stunned",
        "heavy stunned",
        "on hit",
        "on kill",
        "on critical",
        "while stationary",
        "while moving",
        "while surrounded",
        "in your presence",
        "after spending",
        "if your hits",
        "consume a",
        "consumes",
        "if enemy",
        "if target",
        "if the target",
        "while you have",
        "combo",
        "glory",
        "rage",
        "infusion",
        "parried",
        "armour broken",
        "fully broken",
        "pinned",
        "electrocute",
        "culling strike",
    ];
    PATTERNS.iter().any(|pat| lower.contains(pat))
}
