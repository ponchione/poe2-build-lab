mod classifier;
mod conflicts;
mod evaluate;
mod extract;
mod lean_json;
mod pairing;
mod queries;
pub mod radar;
mod ranking;
mod role_cues;
mod text_match;
mod types;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::Result;

use crate::db::{
    ActFilter, DbCacheKey, IndexDb, build_fts5_match_expr, load_base_level_requirements,
};

use evaluate::{
    EntityExtractCache, MechanicEvalParams, db_has_materialized_columns, evaluate_single_mechanic,
    preload_coverage_counts, preload_passive_overrides,
};
use queries::{SAVED_MECHANIC_QUERIES, normalize_mechanic_key};
use ranking::{compare_pairs, select_cross_mechanic_pairs, summarize_excluded};
use text_match::extract_custom_match_terms;
use types::PassiveOverrideMap;

pub use queries::{SavedMechanicQuery, resolve_saved_mechanic, saved_mechanic_queries};
pub use types::{
    ExcludedEntityRef, FilteredUnverifiedSummary, MechanicBreakdown, SynergyEntity, SynergyOptions,
    SynergyPair, SynergyReport, SynergyRole,
};

/// Runs saved or free-form SQLite/FTS5 synergy queries over `data/poe2.db` (§6.11).
pub fn query_synergies(db: &IndexDb, opts: &SynergyOptions) -> Result<SynergyReport> {
    query_synergies_with_act_filter(db, opts, None)
}

/// Runs synergy queries optionally gated to entities available by `act_filter`.
struct SynergyDbMeta {
    has_materialized: bool,
    passive_overrides: PassiveOverrideMap,
    base_levels: HashMap<String, u8>,
}

fn load_synergy_db_meta(db: &IndexDb) -> Result<Arc<SynergyDbMeta>> {
    type CachedSynergyMeta = (DbCacheKey, Arc<SynergyDbMeta>);
    static CACHE: OnceLock<Mutex<Option<CachedSynergyMeta>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Some(key) = db.readonly_cache_key()
        && let Ok(guard) = cache.lock()
        && let Some((ck, cv)) = guard.as_ref()
        && ck == key
    {
        return Ok(Arc::clone(cv));
    }
    let meta = Arc::new(SynergyDbMeta {
        has_materialized: db_has_materialized_columns(db),
        passive_overrides: preload_passive_overrides(db)?,
        base_levels: load_base_level_requirements(db)?,
    });
    if let Some(key) = db.readonly_cache_key()
        && let Ok(mut guard) = cache.lock()
    {
        *guard = Some((key.clone(), Arc::clone(&meta)));
    }
    Ok(meta)
}

pub fn query_synergies_with_act_filter(
    db: &IndexDb,
    opts: &SynergyOptions,
    act_filter: Option<&ActFilter>,
) -> Result<SynergyReport> {
    let available_saved_mechanics: Vec<String> = SAVED_MECHANIC_QUERIES
        .iter()
        .map(|q| q.id.to_string())
        .collect();

    let db_meta = load_synergy_db_meta(db)?;
    let has_materialized = db_meta.has_materialized;
    let passive_overrides = &db_meta.passive_overrides;
    let base_levels = act_filter.map(|_| &db_meta.base_levels);
    let milestone = act_filter.map(|af| af.milestone.clone());
    let mut extract_cache = EntityExtractCache::new();

    if let Some(raw_term) = opts
        .mechanic
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (mechanic_id, label, fts_expr, match_terms, defensive_mechanic, saved_id) =
            if let Some(saved) = resolve_saved_mechanic(raw_term) {
                (
                    saved.id.to_string(),
                    saved.label.to_string(),
                    saved.fts_expr.to_string(),
                    saved
                        .match_terms
                        .iter()
                        .map(|s| (*s).to_string())
                        .collect::<Vec<_>>(),
                    saved.defensive_mechanic,
                    Some(saved.id.to_string()),
                )
            } else {
                let expr = build_fts5_match_expr(raw_term)?;
                let terms = extract_custom_match_terms(raw_term);
                let is_def = terms.iter().any(|t| {
                    matches!(
                        t.as_str(),
                        "block"
                            | "parry"
                            | "charm"
                            | "armour"
                            | "evasion"
                            | "threshold"
                            | "defence"
                    )
                });
                (
                    normalize_mechanic_key(raw_term).replace(' ', "-"),
                    raw_term.to_string(),
                    expr,
                    terms,
                    is_def,
                    None,
                )
            };

        let eval = evaluate_single_mechanic(
            db,
            has_materialized,
            None,
            passive_overrides,
            &mut extract_cache,
            &MechanicEvalParams {
                mechanic_id: &mechanic_id,
                label: &label,
                fts_expr: &fts_expr,
                match_terms: &match_terms,
                defensive_mechanic,
                include_unverified: opts.include_unverified,
                pair_limit: opts.limit,
                max_per_entity: 3,
                side_return_limit: opts.limit.max(10),
                compute_excluded_summary: true,
                act_filter,
                base_levels,
            },
        )?;

        let total_pairs_found = eval.breakdown.pairs_found;
        let mut pairs = eval.pairs;
        for (idx, p) in pairs.iter_mut().enumerate() {
            p.rank = idx + 1;
        }
        let verified_returned = pairs.iter().filter(|p| p.verified).count();
        let unverified_returned = pairs.len() - verified_returned;

        Ok(SynergyReport {
            mechanic_query: Some(raw_term.to_string()),
            resolved_saved_query: saved_id,
            fts_expr: Some(fts_expr),
            milestone,
            include_unverified: opts.include_unverified,
            limit: opts.limit,
            total_pairs_found,
            total_returned: pairs.len(),
            verified_returned,
            unverified_returned,
            filtered_unverified: eval.filtered_unverified,
            mechanics: vec![eval.breakdown],
            enablers: eval.enablers,
            payoffs: eval.payoffs,
            pairs,
            available_saved_mechanics,
        })
    } else {
        let coverage_map = if has_materialized {
            None
        } else {
            Some(preload_coverage_counts(db)?)
        };
        let per_mech_cap = (opts.limit.max(10) / 3).clamp(3, 8);
        let mut mechanics = Vec::with_capacity(SAVED_MECHANIC_QUERIES.len());
        let mut all_pairs: Vec<SynergyPair> = Vec::new();
        let mut excluded_seen: BTreeMap<(String, String, String), ExcludedEntityRef> =
            BTreeMap::new();

        for saved in SAVED_MECHANIC_QUERIES {
            let terms: Vec<String> = saved.match_terms.iter().map(|s| (*s).to_string()).collect();
            let eval = evaluate_single_mechanic(
                db,
                has_materialized,
                coverage_map.as_ref(),
                passive_overrides,
                &mut extract_cache,
                &MechanicEvalParams {
                    mechanic_id: saved.id,
                    label: saved.label,
                    fts_expr: saved.fts_expr,
                    match_terms: &terms,
                    defensive_mechanic: saved.defensive_mechanic,
                    include_unverified: opts.include_unverified,
                    pair_limit: per_mech_cap,
                    max_per_entity: 2,
                    side_return_limit: 0,
                    compute_excluded_summary: false,
                    act_filter,
                    base_levels,
                },
            )?;
            for ex in eval.all_excluded {
                excluded_seen
                    .entry((ex.kind.clone(), ex.id.clone(), ex.scope.clone()))
                    .or_insert(ex);
            }
            mechanics.push(eval.breakdown);
            all_pairs.extend(eval.pairs);
        }

        all_pairs.sort_by(compare_pairs);
        let keep_flags: Vec<bool> = {
            let mut seen_pair_entities: HashSet<(&str, &str, &str, &str, &str, &str)> =
                HashSet::with_capacity(all_pairs.len());
            all_pairs
                .iter()
                .map(|pair| {
                    seen_pair_entities.insert((
                        pair.enabler.kind.as_str(),
                        pair.enabler.id.as_str(),
                        pair.enabler.scope.as_str(),
                        pair.payoff.kind.as_str(),
                        pair.payoff.id.as_str(),
                        pair.payoff.scope.as_str(),
                    ))
                })
                .collect()
        };
        let deduped_pairs: Vec<SynergyPair> = all_pairs
            .into_iter()
            .zip(keep_flags)
            .filter_map(|(pair, keep)| keep.then_some(pair))
            .collect();

        let total_pairs_found = deduped_pairs.len();
        let mut pairs = select_cross_mechanic_pairs(deduped_pairs, opts.limit);
        for (idx, p) in pairs.iter_mut().enumerate() {
            p.rank = idx + 1;
        }

        mechanics.sort_by(|a, b| {
            b.pairs_found
                .cmp(&a.pairs_found)
                .then_with(|| b.verified_entities.cmp(&a.verified_entities))
                .then_with(|| a.mechanic.cmp(&b.mechanic))
        });

        let filtered_unverified = summarize_excluded(excluded_seen.into_values().collect());
        let verified_returned = pairs.iter().filter(|p| p.verified).count();
        let unverified_returned = pairs.len() - verified_returned;

        Ok(SynergyReport {
            mechanic_query: None,
            resolved_saved_query: None,
            fts_expr: None,
            milestone,
            include_unverified: opts.include_unverified,
            limit: opts.limit,
            total_pairs_found,
            total_returned: pairs.len(),
            verified_returned,
            unverified_returned,
            filtered_unverified,
            mechanics,
            enablers: Vec::new(),
            payoffs: Vec::new(),
            pairs,
            available_saved_mechanics,
        })
    }
}

#[cfg(test)]
mod tests;
