use std::collections::HashMap;

use anyhow::{Context, Result};
use rusqlite::{params, params_from_iter};

use crate::db::{CoverageOverallStatus, CoverageStatusCounts, IndexDb};

use super::classifier::{RoleClassifierInput, classify_candidate_role};
use super::extract::{CachedEntityExtract, extract_cached_entity};
use super::lean_json::LeanEntityJson;
use super::pairing::pair_mechanic_candidates;
use super::ranking::summarize_excluded;
use super::types::{
    CandidateRecord, CoverageMap, ExcludedEntityRef, FilteredUnverifiedSummary, MechanicBreakdown,
    MechanicEvaluation, PassiveOverrideMap, SynergyEntity,
};

pub(super) type EntityExtractCache =
    HashMap<String, HashMap<String, HashMap<String, CachedEntityExtract>>>;

pub(super) struct MechanicEvalParams<'a> {
    pub(super) mechanic_id: &'a str,
    pub(super) label: &'a str,
    pub(super) fts_expr: &'a str,
    pub(super) match_terms: &'a [String],
    pub(super) defensive_mechanic: bool,
    pub(super) include_unverified: bool,
    pub(super) pair_limit: usize,
    pub(super) max_per_entity: usize,
    pub(super) side_return_limit: usize,
    pub(super) compute_excluded_summary: bool,
}

pub(super) fn preload_passive_overrides(db: &IndexDb) -> Result<PassiveOverrideMap> {
    let mut stmt = db
        .connection()
        .prepare_cached("SELECT id, scope FROM entities WHERE kind = 'passive' AND scope != ''")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut map: PassiveOverrideMap = HashMap::new();
    for row in rows {
        let (id, scope) = row?;
        map.entry(scope).or_default().insert(id);
    }
    Ok(map)
}

fn insert_coverage_count(
    map: &mut CoverageMap,
    kind: String,
    id: String,
    scope: String,
    status: &str,
    count: usize,
) {
    let entry = map
        .entry(kind)
        .or_default()
        .entry(id)
        .or_default()
        .entry(scope)
        .or_default();
    match status {
        "full" => entry.full += count,
        "partial" => entry.partial += count,
        "none" => entry.none += count,
        _ => {}
    }
}

pub(super) fn preload_coverage_counts(db: &IndexDb) -> Result<CoverageMap> {
    let mut stmt = db.connection().prepare_cached(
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
    let mut map: CoverageMap = HashMap::with_capacity(4);
    for row in rows {
        let (kind, id, scope, status, count) = row?;
        insert_coverage_count(&mut map, kind, id, scope, &status, count);
    }
    Ok(map)
}

fn load_coverage_counts_for_rows(
    db: &IndexDb,
    raw_rows: &[(String, String, String, String, String)],
) -> Result<CoverageMap> {
    let mut map: CoverageMap = HashMap::with_capacity(4);
    if raw_rows.is_empty() {
        return Ok(map);
    }
    const CHUNK_SIZE: usize = 64;
    for chunk in raw_rows.chunks(CHUNK_SIZE) {
        let mut sql = String::from("SELECT kind, id, scope, status, COUNT(*) FROM coverage WHERE ");
        let mut bind_vals: Vec<&str> = Vec::with_capacity(chunk.len() * 3);
        for (i, (kind, id, _name, scope, _json)) in chunk.iter().enumerate() {
            if i > 0 {
                sql.push_str(" OR ");
            }
            sql.push_str("(kind = ? AND id = ? AND scope = ?)");
            bind_vals.push(kind.as_str());
            bind_vals.push(id.as_str());
            bind_vals.push(scope.as_str());
        }
        sql.push_str(" GROUP BY kind, id, scope, status");
        let mut collect_rows = |stmt: &mut rusqlite::Statement<'_>| -> Result<()> {
            let rows = stmt.query_map(params_from_iter(bind_vals.iter().copied()), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)? as usize,
                ))
            })?;
            for row in rows {
                let (kind, id, scope, status, count) = row?;
                insert_coverage_count(&mut map, kind, id, scope, &status, count);
            }
            Ok(())
        };
        if chunk.len() == CHUNK_SIZE {
            let mut stmt = db.connection().prepare_cached(&sql)?;
            collect_rows(&mut stmt)?;
        } else {
            let mut stmt = db.connection().prepare(&sql)?;
            collect_rows(&mut stmt)?;
        }
    }
    Ok(map)
}

fn lookup_coverage(map: &CoverageMap, kind: &str, id: &str, scope: &str) -> CoverageStatusCounts {
    map.get(kind)
        .and_then(|by_id| by_id.get(id))
        .and_then(|by_scope| by_scope.get(scope))
        .cloned()
        .unwrap_or_default()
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

fn non_passive_category(kind: &str) -> &'static str {
    match kind {
        "gem" => "gem",
        "support" => "support",
        "unique" => "unique",
        _ => "other",
    }
}

pub(super) fn evaluate_single_mechanic(
    db: &IndexDb,
    coverage_map: Option<&CoverageMap>,
    passive_overrides: &PassiveOverrideMap,
    extract_cache: &mut EntityExtractCache,
    eval_params: &MechanicEvalParams<'_>,
) -> Result<MechanicEvaluation> {
    let mut stmt = db.connection().prepare_cached(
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
        .query_map(params![eval_params.fts_expr], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let local_coverage;
    let cov_map = match coverage_map {
        Some(preloaded) => preloaded,
        None => {
            local_coverage = load_coverage_counts_for_rows(db, &raw_rows)?;
            &local_coverage
        }
    };

    let mut base_passive_names: HashMap<String, String> = HashMap::new();
    let mut matched_entities = 0usize;
    let mut verified_entities = 0usize;
    let mut excluded_all: Vec<ExcludedEntityRef> = Vec::new();
    let mut candidates: Vec<CandidateRecord> = Vec::new();

    for (kind, id, name, scope, json_str) in raw_rows {
        let cov_counts = lookup_coverage(cov_map, &kind, &id, &scope);
        let cov_status = coverage_status_from_counts(&cov_counts);

        if kind != "passive"
            && !eval_params.include_unverified
            && cov_status != CoverageOverallStatus::Full
        {
            matched_entities += 1;
            excluded_all.push(ExcludedEntityRef {
                category: non_passive_category(&kind).to_string(),
                kind,
                id,
                scope,
                name,
                coverage_status: cov_status,
                coverage_counts: cov_counts,
            });
            continue;
        }

        let cached = extract_cache
            .get(kind.as_str())
            .and_then(|by_id| by_id.get(id.as_str()))
            .is_some_and(|by_scope| by_scope.contains_key(scope.as_str()));
        if !cached {
            let raw_json: LeanEntityJson = serde_json::from_str(&json_str)
                .with_context(|| format!("invalid JSON payload for {kind}:{id}:{scope}"))?;
            let extracted = extract_cached_entity(&kind, &name, &scope, raw_json);
            extract_cache
                .entry(kind.clone())
                .or_default()
                .entry(id.clone())
                .or_default()
                .insert(scope.clone(), extracted);
        }

        if kind == "passive" {
            if scope.is_empty() {
                base_passive_names.insert(id.clone(), name.clone());
            } else if base_passive_names
                .get(&id)
                .is_some_and(|base_name| *base_name == name)
                && let Some(by_scope) = extract_cache
                    .get("passive")
                    .and_then(|by_id| by_id.get(id.as_str()))
                && let (Some(base_ext), Some(cur_ext)) =
                    (by_scope.get(""), by_scope.get(scope.as_str()))
                && base_ext.all_lines == cur_ext.all_lines
            {
                continue;
            }
        }

        let ext = &extract_cache[&kind][&id][&scope];

        matched_entities += 1;
        if cov_status == CoverageOverallStatus::Full {
            verified_entities += 1;
        }

        if !eval_params.include_unverified && cov_status != CoverageOverallStatus::Full {
            excluded_all.push(ExcludedEntityRef {
                kind,
                id,
                scope,
                category: ext.category.to_string(),
                name,
                coverage_status: cov_status,
                coverage_counts: cov_counts,
            });
            continue;
        }

        let Some(classified) = classify_candidate_role(RoleClassifierInput {
            kind: &kind,
            category: ext.category,
            mechanic_id: eval_params.mechanic_id,
            name_lower: &ext.name_lower,
            tags_lower: &ext.tags_lower,
            all_lines: &ext.all_lines,
            all_lines_lower: &ext.all_lines_lower,
            match_terms: eval_params.match_terms,
            defensive_mechanic: eval_params.defensive_mechanic,
        }) else {
            continue;
        };

        let entity = SynergyEntity {
            kind,
            id,
            scope,
            category: ext.category.to_string(),
            name,
            ascendancy_id: ext.ascendancy_id.clone(),
            ascendancy_name: ext.ascendancy_name.clone(),
            class_name: ext.class_name.clone(),
            role: classified.role,
            coverage_status: cov_status,
            coverage_counts: cov_counts,
            tags: ext.tags.clone(),
            matched_lines: classified.matched_lines,
            role_reasons: classified.role_reasons,
        };

        candidates.push(CandidateRecord {
            entity,
            enabler_score: classified.enabler_score,
            payoff_score: classified.payoff_score,
            blocks_mechanic: classified.blocks_mechanic,
            dedup_key: ext.dedup_key.clone(),
            unique_slot: ext.unique_slot,
            skill_types: ext.skill_types.clone(),
            require_skill_types: ext.require_skill_types.clone(),
            exclude_skill_types: ext.exclude_skill_types.clone(),
            significant_tags: ext.significant_tags.clone(),
            domain_terms_mask: ext.domain_terms_mask,
        });
    }

    let paired = pair_mechanic_candidates(
        &candidates,
        passive_overrides,
        eval_params.mechanic_id,
        eval_params.include_unverified,
        eval_params.pair_limit,
        eval_params.max_per_entity,
        eval_params.side_return_limit,
    );

    let breakdown = MechanicBreakdown {
        mechanic: eval_params.mechanic_id.to_string(),
        label: eval_params.label.to_string(),
        fts_expr: eval_params.fts_expr.to_string(),
        matched_entities,
        verified_entities,
        filtered_unverified_entities: excluded_all.len(),
        enabler_count: paired.enabler_count,
        payoff_count: paired.payoff_count,
        pairs_found: paired.pairs_found,
    };

    let (filtered_unverified, all_excluded) = if eval_params.compute_excluded_summary {
        (summarize_excluded(excluded_all), Vec::new())
    } else {
        (FilteredUnverifiedSummary::default(), excluded_all)
    };

    Ok(MechanicEvaluation {
        breakdown,
        filtered_unverified,
        all_excluded,
        enablers: paired.enablers,
        payoffs: paired.payoffs,
        pairs: paired.pairs,
    })
}
