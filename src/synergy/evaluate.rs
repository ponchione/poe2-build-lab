use std::collections::{BTreeSet, HashMap};

use anyhow::{Context, Result};
use rusqlite::params;
use serde_json::Value as JsonValue;

use crate::db::{CoverageOverallStatus, CoverageStatusCounts, IndexDb};

use super::classifier::{RoleClassifierInput, classify_candidate_role};
use super::conflicts::derive_unique_slot;
use super::extract::{
    classify_entity_category, collect_domain_terms, collect_significant_tags, extract_entity_tags,
    extract_entity_text_lines, json_str, json_str_vec,
};
use super::pairing::pair_mechanic_candidates;
use super::ranking::summarize_excluded;
use super::types::{
    CandidateRecord, EntityKey, ExcludedEntityRef, MechanicBreakdown, MechanicEvaluation,
    PassiveOverrideMap, SynergyEntity,
};

pub(super) fn preload_passive_overrides(db: &IndexDb) -> Result<PassiveOverrideMap> {
    let mut stmt = db
        .connection()
        .prepare("SELECT id, scope FROM entities WHERE kind = 'passive' AND scope != ''")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut map: PassiveOverrideMap = HashMap::new();
    for row in rows {
        let (id, scope) = row?;
        map.entry(scope).or_default().insert(id);
    }
    Ok(map)
}

pub(super) fn preload_coverage_counts(
    db: &IndexDb,
) -> Result<HashMap<EntityKey, CoverageStatusCounts>> {
    let mut stmt = db.connection().prepare(
        "SELECT kind, id, scope, status, COUNT(*) \
         FROM coverage \
         WHERE kind IN ('gem', 'support', 'unique', 'passive') \
         GROUP BY kind, id, scope, status",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)? as usize,
        ))
    })?;
    let mut map: HashMap<EntityKey, CoverageStatusCounts> = HashMap::new();
    for row in rows {
        let (kind, id, scope, status, count) = row?;
        let entry = map.entry((kind, id, scope)).or_default();
        match status.as_str() {
            "full" => entry.full += count,
            "partial" => entry.partial += count,
            "none" => entry.none += count,
            _ => {}
        }
    }
    Ok(map)
}

fn coverage_status_from_counts(counts: &CoverageStatusCounts) -> CoverageOverallStatus {
    if counts.total() == 0 {
        CoverageOverallStatus::NoLines
    } else if counts.partial == 0 && counts.none == 0 {
        CoverageOverallStatus::Full
    } else if counts.full == 0 && counts.partial == 0 {
        CoverageOverallStatus::None
    } else {
        CoverageOverallStatus::Partial
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_single_mechanic(
    db: &IndexDb,
    coverage_map: &HashMap<EntityKey, CoverageStatusCounts>,
    passive_overrides: &PassiveOverrideMap,
    mechanic_id: &str,
    label: &str,
    fts_expr: &str,
    match_terms: &[String],
    defensive_mechanic: bool,
    include_unverified: bool,
) -> Result<MechanicEvaluation> {
    let mut stmt = db.connection().prepare(
        "SELECT e.kind, e.id, e.name, e.scope, e.json \
         FROM search_fts AS f \
         JOIN entities AS e \
           ON e.kind = f.kind AND e.id = f.id AND e.scope = f.scope \
         WHERE search_fts MATCH ?1 \
           AND ( \
             e.kind IN ('gem', 'support', 'unique') \
             OR ( \
               e.kind = 'passive' \
               AND ( \
                 json_extract(e.json, '$.isKeystone') = 1 \
                 OR json_extract(e.json, '$.isNotable') = 1 \
                 OR ( \
                   json_extract(e.json, '$.ascendancyId') IS NOT NULL \
                   AND COALESCE(json_extract(e.json, '$.isAscendancyStart'), 0) = 0 \
                   AND COALESCE(json_extract(e.json, '$.isJewelSocket'), 0) = 0 \
                 ) \
               ) \
             ) \
           ) \
         ORDER BY e.kind ASC, CASE WHEN e.scope = '' THEN 0 ELSE 1 END ASC, e.id ASC, e.scope ASC",
    )?;

    let raw_rows: Vec<(String, String, String, String, String)> = stmt
        .query_map(params![fts_expr], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let mut base_passive_signatures: HashMap<String, (String, Vec<String>)> = HashMap::new();
    let mut parsed_rows: Vec<(String, String, String, String, JsonValue, Vec<String>)> =
        Vec::with_capacity(raw_rows.len());

    for (kind, id, name, scope, json_str) in raw_rows {
        let json_val: JsonValue = serde_json::from_str(&json_str)
            .with_context(|| format!("invalid JSON payload for {kind}:{id}:{scope}"))?;
        let stats = extract_entity_text_lines(&kind, &name, &json_val);
        if kind == "passive" && scope.is_empty() {
            base_passive_signatures.insert(id.clone(), (name.clone(), stats.clone()));
        }
        parsed_rows.push((kind, id, name, scope, json_val, stats));
    }

    let mut matched_entities = 0usize;
    let mut verified_entities = 0usize;
    let mut excluded_all: Vec<ExcludedEntityRef> = Vec::new();
    let mut candidates: Vec<CandidateRecord> = Vec::new();

    for (kind, id, name, scope, json_val, all_lines) in parsed_rows {
        if kind == "passive"
            && !scope.is_empty()
            && let Some((base_name, base_stats)) = base_passive_signatures.get(&id)
            && *base_name == name
            && *base_stats == all_lines
        {
            continue;
        }

        let category = classify_entity_category(&kind, &json_val);
        let cov_counts = coverage_map
            .get(&(kind.clone(), id.clone(), scope.clone()))
            .cloned()
            .unwrap_or_default();
        let cov_status = coverage_status_from_counts(&cov_counts);

        matched_entities += 1;
        if cov_status == CoverageOverallStatus::Full {
            verified_entities += 1;
        }

        if !include_unverified && cov_status != CoverageOverallStatus::Full {
            excluded_all.push(ExcludedEntityRef {
                kind,
                id,
                scope,
                category: category.to_string(),
                name,
                coverage_status: cov_status,
                coverage_counts: cov_counts,
            });
            continue;
        }

        let tags = extract_entity_tags(&kind, &scope, &json_val);
        let Some(classified) = classify_candidate_role(RoleClassifierInput {
            kind: &kind,
            category,
            mechanic_id,
            name: &name,
            tags: &tags,
            all_lines: &all_lines,
            match_terms,
            defensive_mechanic,
        }) else {
            continue;
        };

        let obj = json_val.as_object();
        let ascendancy_id = obj
            .and_then(|o| json_str(o, "ascendancyId"))
            .map(ToString::to_string);
        let ascendancy_name = obj
            .and_then(|o| json_str(o, "ascendancy_name"))
            .map(ToString::to_string);
        let class_name = obj
            .and_then(|o| json_str(o, "ascendancy_class").or_else(|| json_str(o, "scope_class")))
            .map(ToString::to_string)
            .or_else(|| {
                if kind == "passive" && !scope.is_empty() && ascendancy_id.is_none() {
                    Some(scope.clone())
                } else {
                    None
                }
            });

        let unique_slot = if kind == "unique" {
            obj.and_then(derive_unique_slot)
        } else {
            None
        };
        let gem_family = if kind == "support" {
            obj.and_then(|o| json_str(o, "gem_family"))
                .map(ToString::to_string)
        } else {
            None
        };

        let skill_types: BTreeSet<String> = obj
            .map(|o| json_str_vec(o, "skill_types").into_iter().collect())
            .unwrap_or_default();
        let require_skill_types = obj
            .map(|o| json_str_vec(o, "require_skill_types"))
            .unwrap_or_default();
        let exclude_skill_types = obj
            .map(|o| json_str_vec(o, "exclude_skill_types"))
            .unwrap_or_default();

        let significant_tags = collect_significant_tags(&tags, &skill_types);
        let domain_terms = collect_domain_terms(&name, &all_lines, &tags);

        let entity = SynergyEntity {
            kind,
            id,
            scope,
            category: category.to_string(),
            name,
            ascendancy_id,
            ascendancy_name,
            class_name,
            role: classified.role,
            coverage_status: cov_status,
            coverage_counts: cov_counts,
            tags,
            matched_lines: classified.matched_lines,
            role_reasons: classified.role_reasons,
        };

        candidates.push(CandidateRecord {
            entity,
            enabler_score: classified.enabler_score,
            payoff_score: classified.payoff_score,
            all_lines,
            unique_slot,
            gem_family,
            skill_types,
            require_skill_types,
            exclude_skill_types,
            significant_tags,
            domain_terms,
        });
    }

    let (enablers, payoffs, pairs) = pair_mechanic_candidates(
        &candidates,
        passive_overrides,
        mechanic_id,
        match_terms,
        include_unverified,
    );

    let breakdown = MechanicBreakdown {
        mechanic: mechanic_id.to_string(),
        label: label.to_string(),
        fts_expr: fts_expr.to_string(),
        matched_entities,
        verified_entities,
        filtered_unverified_entities: excluded_all.len(),
        enabler_count: enablers.len(),
        payoff_count: payoffs.len(),
        pairs_found: pairs.len(),
    };

    let filtered_unverified = summarize_excluded(excluded_all.clone());

    Ok(MechanicEvaluation {
        breakdown,
        filtered_unverified,
        all_excluded: excluded_all,
        enablers,
        payoffs,
        pairs,
    })
}
