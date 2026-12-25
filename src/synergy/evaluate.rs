use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{Context, Result};

use crate::db::{
    ActFilter, CoverageOverallStatus, CoverageStatusCounts, ENTITY_FLAG_ASCENDANCY,
    ENTITY_FLAG_ASCENDANCY_START, ENTITY_FLAG_JEWEL_SOCKET, ENTITY_FLAG_KEYSTONE,
    ENTITY_FLAG_NOTABLE, IndexDb, ReadonlyDbCache, load_base_level_requirements,
};

use super::classifier::{RoleClassifierInput, classify_candidate_role};
use super::extract::{CachedEntityExtract, extract_cached_entity};
use super::lean_json::LeanEntityJson;
use super::pairing::pair_mechanic_candidates;
use super::queries::SavedMechanicQuery;
use super::types::{
    CandidateRecord, ExcludedEntityRef, MechanicBreakdown, MechanicEvaluation, PassiveOverrideMap,
    SynergyEntity,
};

/// Parsed entities by `entities.rowid`, shared across the mechanics of one report.
pub(super) type EntityExtractCache = HashMap<i64, Rc<CachedEntityExtract>>;

/// Saved or user-written mechanic search.
pub(super) struct MechanicQuery {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) fts_expr: String,
    pub(super) match_terms: Vec<String>,
    pub(super) defensive: bool,
}

impl From<&SavedMechanicQuery> for MechanicQuery {
    fn from(saved: &SavedMechanicQuery) -> Self {
        Self {
            id: saved.id.to_string(),
            label: saved.label.to_string(),
            fts_expr: saved.fts_expr.to_string(),
            match_terms: saved.match_terms.iter().map(|s| s.to_string()).collect(),
            defensive: saved.defensive_mechanic,
        }
    }
}

pub(super) struct MechanicEvalParams<'a> {
    pub(super) query: &'a MechanicQuery,
    pub(super) include_unverified: bool,
    pub(super) act_filter: Option<&'a ActFilter>,
    pub(super) pair_limit: usize,
    pub(super) max_per_entity: usize,
    pub(super) side_return_limit: usize,
}

pub(super) struct SynergyDbMeta {
    has_materialized: bool,
    passive_overrides: PassiveOverrideMap,
    base_levels: HashMap<String, u8>,
}

static SYNERGY_DB_META: ReadonlyDbCache<SynergyDbMeta> = ReadonlyDbCache::new();

pub(super) fn load_synergy_db_meta(db: &IndexDb) -> Result<Arc<SynergyDbMeta>> {
    SYNERGY_DB_META.get_or_load(db, |db| {
        let mut passive_overrides = PassiveOverrideMap::new();
        let override_rows: Vec<(String, String)> = db.rows(
            "SELECT id, scope FROM entities WHERE kind = 'passive' AND scope != ''",
            [],
        )?;
        for (id, scope) in override_rows {
            passive_overrides.entry(scope).or_default().insert(id);
        }
        Ok(SynergyDbMeta {
            has_materialized: db_has_materialized_columns(db),
            passive_overrides,
            base_levels: load_base_level_requirements(db)?,
        })
    })
}

fn db_has_materialized_columns(db: &IndexDb) -> bool {
    db.connection()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM entities WHERE flags != 0) \
             AND (NOT EXISTS(SELECT 1 FROM coverage) \
                  OR EXISTS(SELECT 1 FROM entities WHERE cov_full > 0 OR cov_partial > 0 OR cov_none > 0))",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false)
}

type MechanicEntityRow = (
    i64,
    String,
    String,
    String,
    String,
    String,
    usize,
    usize,
    usize,
);

fn query_mechanic_rows(
    db: &IndexDb,
    fts_expr: &str,
    has_materialized: bool,
) -> Result<Vec<MechanicEntityRow>> {
    const KEYSTONE_OR_NOTABLE: i64 = ENTITY_FLAG_KEYSTONE | ENTITY_FLAG_NOTABLE;
    const EXCLUDED_ASC_FLAGS: i64 = ENTITY_FLAG_JEWEL_SOCKET | ENTITY_FLAG_ASCENDANCY_START;
    let (coverage_columns, passive_filter) = if has_materialized {
        (
            "e.cov_full, e.cov_partial, e.cov_none".to_string(),
            format!(
                "(e.flags & {KEYSTONE_OR_NOTABLE}) != 0 \
                 OR ((e.flags & {ENTITY_FLAG_ASCENDANCY}) != 0 AND (e.flags & {EXCLUDED_ASC_FLAGS}) = 0)"
            ),
        )
    } else {
        let count_lines = |status| {
            format!(
                "(SELECT COUNT(*) FROM coverage AS c WHERE c.kind = e.kind AND c.id = e.id \
                 AND c.scope = e.scope AND c.status = '{status}')"
            )
        };
        (
            ["full", "partial", "none"].map(count_lines).join(", "),
            "json_extract(e.json, '$.isKeystone') = 1 \
             OR json_extract(e.json, '$.isNotable') = 1 \
             OR (json_extract(e.json, '$.ascendancyId') IS NOT NULL \
               AND COALESCE(json_extract(e.json, '$.isAscendancyStart'), 0) = 0 \
               AND COALESCE(json_extract(e.json, '$.isJewelSocket'), 0) = 0)"
                .to_string(),
        )
    };
    db.rows(
        &format!(
            "SELECT e.rowid, e.kind, e.id, e.name, e.scope, e.json, {coverage_columns} \
             FROM search_fts AS f \
             JOIN entities AS e ON e.kind = f.kind AND e.id = f.id AND e.scope = f.scope \
             WHERE search_fts MATCH ?1 AND (e.kind IN ('gem', 'support', 'unique') \
               OR (e.kind = 'passive' AND ({passive_filter}))) \
             ORDER BY e.kind ASC, CASE WHEN e.scope = '' THEN 0 ELSE 1 END ASC, e.id ASC, e.scope ASC"
        ),
        [fts_expr],
    )
}

pub(super) fn evaluate_single_mechanic(
    db: &IndexDb,
    db_meta: &SynergyDbMeta,
    extract_cache: &mut EntityExtractCache,
    params: &MechanicEvalParams<'_>,
) -> Result<MechanicEvaluation> {
    let query = params.query;
    let mut base_passives: HashMap<String, (String, Rc<CachedEntityExtract>)> = HashMap::new();
    let mut matched_entities = 0usize;
    let mut verified_entities = 0usize;
    let mut excluded: Vec<ExcludedEntityRef> = Vec::new();
    let mut candidates: Vec<CandidateRecord> = Vec::new();

    let rows = query_mechanic_rows(db, &query.fts_expr, db_meta.has_materialized)?;
    for (rowid, kind, id, name, scope, json_str, full, partial, none) in rows {
        let cached = extract_cache.get(&rowid).cloned();
        if cached.is_none()
            && let Some(af) = params.act_filter
            && !af.allows_entity_str(&kind, &json_str, Some(&db_meta.base_levels))
        {
            continue;
        }
        let coverage_counts = CoverageStatusCounts {
            full,
            partial,
            none,
        };
        let coverage_status = coverage_counts.overall_status();
        let is_verified = coverage_status == CoverageOverallStatus::Full;
        let is_excluded = !is_verified && !params.include_unverified;
        if is_excluded && kind != "passive" {
            matched_entities += 1;
            excluded.push(ExcludedEntityRef {
                category: kind.clone(),
                kind,
                id,
                scope,
                name,
                coverage_status,
                coverage_counts,
            });
            continue;
        }

        let ext = match cached {
            Some(ext) => ext,
            None => {
                let raw_json: LeanEntityJson = serde_json::from_str(&json_str)
                    .with_context(|| format!("invalid JSON payload for {kind}:{id}:{scope}"))?;
                let ext = Rc::new(extract_cached_entity(&kind, &name, &scope, raw_json));
                extract_cache.insert(rowid, Rc::clone(&ext));
                ext
            }
        };

        if kind == "passive" {
            if ext.is_ascendancy_start {
                continue;
            }
            if scope.is_empty() {
                base_passives.insert(id.clone(), (name.clone(), Rc::clone(&ext)));
            } else if base_passives.get(&id).is_some_and(|(base_name, base_ext)| {
                *base_name == name && base_ext.all_lines == ext.all_lines
            }) {
                continue;
            }
        }

        matched_entities += 1;
        verified_entities += usize::from(is_verified);
        let category = ext.category.to_string();
        if is_excluded {
            excluded.push(ExcludedEntityRef {
                kind,
                id,
                scope,
                category,
                name,
                coverage_status,
                coverage_counts,
            });
            continue;
        }

        let Some(classified) = classify_candidate_role(RoleClassifierInput {
            kind: &kind,
            category: ext.category,
            mechanic_id: &query.id,
            name_lower: &ext.name_lower,
            tags_lower: &ext.tags_lower,
            all_lines: &ext.all_lines,
            all_lines_lower: &ext.all_lines_lower,
            match_terms: &query.match_terms,
            defensive_mechanic: query.defensive,
        }) else {
            continue;
        };

        candidates.push(CandidateRecord {
            entity: SynergyEntity {
                kind,
                id,
                scope,
                category,
                name,
                ascendancy_id: ext.ascendancy_id.clone(),
                ascendancy_name: ext.ascendancy_name.clone(),
                class_name: ext.class_name.clone(),
                role: classified.role,
                coverage_status,
                coverage_counts,
                tags: ext.tags.clone(),
                matched_lines: classified.matched_lines,
                role_reasons: classified.role_reasons,
            },
            enabler_score: classified.enabler_score,
            payoff_score: classified.payoff_score,
            blocks_mechanic: classified.blocks_mechanic,
            extract: ext,
        });
    }

    let paired = pair_mechanic_candidates(&candidates, &db_meta.passive_overrides, params);
    Ok(MechanicEvaluation {
        breakdown: MechanicBreakdown {
            mechanic: query.id.clone(),
            label: query.label.clone(),
            fts_expr: query.fts_expr.clone(),
            matched_entities,
            verified_entities,
            filtered_unverified_entities: excluded.len(),
            enabler_count: paired.enabler_count,
            payoff_count: paired.payoff_count,
            pairs_found: paired.pairs_found,
        },
        excluded,
        enablers: paired.enablers,
        payoffs: paired.payoffs,
        pairs: paired.pairs,
    })
}
