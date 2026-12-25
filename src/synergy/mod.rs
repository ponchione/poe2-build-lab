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

use std::collections::{BTreeMap, HashSet};

use anyhow::Result;

use crate::db::{ActFilter, IndexDb, build_fts5_match_expr};

use evaluate::{
    EntityExtractCache, MechanicEvalParams, MechanicQuery, evaluate_single_mechanic,
    load_synergy_db_meta,
};
use queries::normalize_mechanic_key;
use ranking::{compare_pairs, select_cross_mechanic_pairs, summarize_excluded};
use text_match::extract_custom_match_terms;

pub use queries::{SAVED_MECHANIC_QUERIES, resolve_saved_mechanic};
pub use types::{SynergyEntity, SynergyOptions, SynergyPair, SynergyReport, SynergyRole};

/// Runs saved or free-form SQLite/FTS5 synergy queries over `data/poe2.db` (§6.11).
pub fn query_synergies(db: &IndexDb, opts: &SynergyOptions) -> Result<SynergyReport> {
    query_synergies_with_act_filter(db, opts, None)
}

fn custom_mechanic_query(raw_term: &str) -> Result<MechanicQuery> {
    let fts_expr = build_fts5_match_expr(raw_term)?;
    let match_terms = extract_custom_match_terms(raw_term);
    let defensive = match_terms.iter().any(|term| {
        matches!(
            term.as_str(),
            "block" | "parry" | "charm" | "armour" | "evasion" | "threshold" | "defence"
        )
    });
    Ok(MechanicQuery {
        id: normalize_mechanic_key(raw_term).replace(' ', "-"),
        label: raw_term.to_string(),
        fts_expr,
        match_terms,
        defensive,
    })
}

/// Runs synergy queries optionally gated to entities available by `act_filter`.
pub fn query_synergies_with_act_filter(
    db: &IndexDb,
    opts: &SynergyOptions,
    act_filter: Option<&ActFilter>,
) -> Result<SynergyReport> {
    let db_meta = load_synergy_db_meta(db)?;
    let mut extract_cache = EntityExtractCache::new();
    let mut evaluate = |query: &MechanicQuery, pair_limit, max_per_entity, side_return_limit| {
        let params = MechanicEvalParams {
            query,
            include_unverified: opts.include_unverified,
            act_filter,
            pair_limit,
            max_per_entity,
            side_return_limit,
        };
        evaluate_single_mechanic(db, &db_meta, &mut extract_cache, &params)
    };
    let mut report = SynergyReport {
        milestone: act_filter.map(|af| af.milestone.clone()),
        include_unverified: opts.include_unverified,
        limit: opts.limit,
        available_saved_mechanics: SAVED_MECHANIC_QUERIES
            .iter()
            .map(|q| q.id.to_string())
            .collect(),
        ..Default::default()
    };

    let raw_term = opts.mechanic.as_deref().map(str::trim);
    if let Some(raw_term) = raw_term.filter(|s| !s.is_empty()) {
        let saved = resolve_saved_mechanic(raw_term);
        let query = match saved {
            Some(saved) => saved.into(),
            None => custom_mechanic_query(raw_term)?,
        };
        let eval = evaluate(&query, opts.limit, 3, opts.limit.max(10))?;
        report.mechanic_query = Some(raw_term.to_string());
        report.resolved_saved_query = saved.map(|saved| saved.id.to_string());
        report.fts_expr = Some(query.fts_expr);
        report.total_pairs_found = eval.breakdown.pairs_found;
        report.filtered_unverified = summarize_excluded(eval.excluded);
        report.mechanics = vec![eval.breakdown];
        report.enablers = eval.enablers;
        report.payoffs = eval.payoffs;
        report.pairs = eval.pairs;
    } else {
        let per_mechanic_limit = (opts.limit.max(10) / 3).clamp(3, 8);
        let mut pairs = Vec::new();
        let mut excluded = BTreeMap::new();
        for saved in SAVED_MECHANIC_QUERIES {
            let eval = evaluate(&saved.into(), per_mechanic_limit, 2, 0)?;
            for ex in eval.excluded {
                excluded
                    .entry((ex.kind.clone(), ex.id.clone(), ex.scope.clone()))
                    .or_insert(ex);
            }
            report.mechanics.push(eval.breakdown);
            pairs.extend(eval.pairs);
        }

        pairs.sort_by(compare_pairs);
        let mut seen = HashSet::with_capacity(pairs.len());
        pairs.retain(|pair| {
            let key = |e: &SynergyEntity| (e.kind.clone(), e.id.clone(), e.scope.clone());
            seen.insert((key(&pair.enabler), key(&pair.payoff)))
        });
        report.mechanics.sort_by(|a, b| {
            b.pairs_found
                .cmp(&a.pairs_found)
                .then_with(|| b.verified_entities.cmp(&a.verified_entities))
                .then_with(|| a.mechanic.cmp(&b.mechanic))
        });
        report.total_pairs_found = pairs.len();
        report.filtered_unverified = summarize_excluded(excluded.into_values().collect());
        report.pairs = select_cross_mechanic_pairs(&pairs, opts.limit);
    }

    for (idx, pair) in report.pairs.iter_mut().enumerate() {
        pair.rank = idx + 1;
    }
    report.total_returned = report.pairs.len();
    report.verified_returned = report.pairs.iter().filter(|p| p.verified).count();
    report.unverified_returned = report.total_returned - report.verified_returned;
    Ok(report)
}

#[cfg(test)]
mod tests;
