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
use std::sync::Arc;

use anyhow::Result;

use crate::db::{
    ActFilter, IndexDb, ReadonlyDbCache, build_fts5_match_expr, load_base_level_requirements,
};

use evaluate::{
    EntityExtractCache, MechanicEvalParams, db_has_materialized_columns, evaluate_single_mechanic,
    preload_coverage_counts, preload_passive_overrides,
};
use queries::{SAVED_MECHANIC_QUERIES, normalize_mechanic_key};
use ranking::{compare_pairs, entity_sort_key, select_cross_mechanic_pairs, summarize_excluded};
use text_match::extract_custom_match_terms;
use types::PassiveOverrideMap;

pub use queries::{SavedMechanicQuery, resolve_saved_mechanic, saved_mechanic_queries};
pub use types::{
    ExcludedEntityRef, FilteredUnverifiedSummary, MechanicBreakdown, SynergyEntity,
    SynergyEntityRef, SynergyHeadlineReport, SynergyOptions, SynergyPair, SynergyPairHeadline,
    SynergyReport, SynergyRole,
};

/// Runs saved or free-form SQLite/FTS5 synergy queries over `data/poe2.db` (§6.11).
pub fn query_synergies(db: &IndexDb, opts: &SynergyOptions) -> Result<SynergyReport> {
    query_synergies_with_act_filter(db, opts, None)
}

struct SynergyDbMeta {
    has_materialized: bool,
    passive_overrides: PassiveOverrideMap,
    base_levels: HashMap<String, u8>,
}

static SYNERGY_DB_META: ReadonlyDbCache<SynergyDbMeta> = ReadonlyDbCache::new();

fn load_synergy_db_meta(db: &IndexDb) -> Result<Arc<SynergyDbMeta>> {
    SYNERGY_DB_META.get_or_load(db, |db| {
        Ok(SynergyDbMeta {
            has_materialized: db_has_materialized_columns(db),
            passive_overrides: preload_passive_overrides(db)?,
            base_levels: load_base_level_requirements(db)?,
        })
    })
}

/// Runs synergy queries optionally gated to entities available by `act_filter`.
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

    let (
        mechanic_query,
        resolved_saved_query,
        fts_expr,
        total_pairs_found,
        filtered_unverified,
        mechanics,
        enablers,
        payoffs,
        mut pairs,
    ) = if let Some(raw_term) = opts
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
                    saved.match_terms.iter().map(|s| (*s).to_string()).collect(),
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
        (
            Some(raw_term.to_string()),
            saved_id,
            Some(fts_expr),
            eval.breakdown.pairs_found,
            eval.filtered_unverified,
            vec![eval.breakdown],
            eval.enablers,
            eval.payoffs,
            eval.pairs,
        )
    } else {
        let coverage_map = if has_materialized {
            None
        } else {
            Some(preload_coverage_counts(db)?)
        };
        let per_mech_cap = (opts.limit.max(10) / 3).clamp(3, 8);
        let mut mechanics = Vec::with_capacity(SAVED_MECHANIC_QUERIES.len());
        let mut all_pairs = Vec::new();
        let mut excluded_seen = BTreeMap::new();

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
            let mut seen = HashSet::with_capacity(all_pairs.len());
            all_pairs
                .iter()
                .map(|p| seen.insert((entity_sort_key(&p.enabler), entity_sort_key(&p.payoff))))
                .collect()
        };
        let deduped_pairs: Vec<SynergyPair> = all_pairs
            .into_iter()
            .zip(keep_flags)
            .filter_map(|(pair, keep)| keep.then_some(pair))
            .collect();
        let total_pairs_found = deduped_pairs.len();
        mechanics.sort_by(|a, b| {
            b.pairs_found
                .cmp(&a.pairs_found)
                .then_with(|| b.verified_entities.cmp(&a.verified_entities))
                .then_with(|| a.mechanic.cmp(&b.mechanic))
        });

        (
            None,
            None,
            None,
            total_pairs_found,
            summarize_excluded(excluded_seen.into_values().collect()),
            mechanics,
            Vec::new(),
            Vec::new(),
            select_cross_mechanic_pairs(deduped_pairs, opts.limit),
        )
    };

    for (idx, p) in pairs.iter_mut().enumerate() {
        p.rank = idx + 1;
    }
    let verified_returned = pairs.iter().filter(|p| p.verified).count();
    let unverified_returned = pairs.len() - verified_returned;

    Ok(SynergyReport {
        mechanic_query,
        resolved_saved_query,
        fts_expr,
        milestone,
        include_unverified: opts.include_unverified,
        limit: opts.limit,
        total_pairs_found,
        total_returned: pairs.len(),
        verified_returned,
        unverified_returned,
        filtered_unverified,
        mechanics,
        enablers,
        payoffs,
        pairs,
        available_saved_mechanics,
    })
}

#[cfg(test)]
mod tests;
