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

use crate::db::{IndexDb, build_fts5_match_expr};

use evaluate::{
    EntityExtractCache, MechanicEvalParams, db_has_materialized_columns, evaluate_single_mechanic,
    preload_coverage_counts, preload_passive_overrides,
};
use queries::{SAVED_MECHANIC_QUERIES, normalize_mechanic_key};
use ranking::{compare_pairs, select_cross_mechanic_pairs, summarize_excluded};
use text_match::extract_custom_match_terms;

pub use queries::{SavedMechanicQuery, resolve_saved_mechanic, saved_mechanic_queries};
pub use types::{
    ExcludedEntityRef, FilteredUnverifiedSummary, MechanicBreakdown, SynergyEntity, SynergyOptions,
    SynergyPair, SynergyReport, SynergyRole,
};

/// Runs saved or free-form SQLite/FTS5 synergy queries over `data/poe2.db` (§6.11).
pub fn query_synergies(db: &IndexDb, opts: &SynergyOptions) -> Result<SynergyReport> {
    let available_saved_mechanics: Vec<String> = SAVED_MECHANIC_QUERIES
        .iter()
        .map(|q| q.id.to_string())
        .collect();

    let has_materialized = db_has_materialized_columns(db);
    let passive_overrides = preload_passive_overrides(db)?;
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
            &passive_overrides,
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
                &passive_overrides,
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
mod tests {
    use super::classifier::{RoleClassifierInput, classify_candidate_role};
    use super::extract::{DOMAIN_TERMS, collect_domain_terms_mask, materialize_domain_terms};
    use super::text_match::is_self_mitigation_line;
    use super::*;

    #[test]
    fn saved_mechanic_resolution_handles_aliases_and_case() {
        assert_eq!(resolve_saved_mechanic("Bleed").map(|q| q.id), Some("bleed"));
        assert_eq!(
            resolve_saved_mechanic("broken armour").map(|q| q.id),
            Some("armour-break")
        );
        assert_eq!(
            resolve_saved_mechanic("Frenzy Charges").map(|q| q.id),
            Some("frenzy-charge")
        );
        assert_eq!(
            resolve_saved_mechanic("ambush").map(|q| q.id),
            Some("stealth")
        );
        assert!(resolve_saved_mechanic("nonexistent_mechanic_xyz").is_none());
    }

    #[test]
    fn self_mitigation_guard_filters_defensive_ailment_lines() {
        assert!(is_self_mitigation_line("30% increased freeze threshold"));
        assert!(is_self_mitigation_line("cannot be ignited"));
        assert!(is_self_mitigation_line("+500 to armour while frozen"));
        assert!(!is_self_mitigation_line(
            "enemies frozen by you take 20% increased cold damage"
        ));
        assert!(!is_self_mitigation_line(
            "gain 25% of cold damage as extra fire damage against frozen targets"
        ));
    }

    #[test]
    fn role_classifier_distinguishes_enabler_and_payoff() {
        let terms = vec!["freez".to_string(), "frozen".to_string()];
        let en_lines = vec!["100% more Freeze Buildup".to_string()];
        let en_lower: Vec<String> = en_lines.iter().map(|l| l.to_ascii_lowercase()).collect();
        let enabler = classify_candidate_role(RoleClassifierInput {
            kind: "gem",
            category: "gem",
            mechanic_id: "freeze",
            name_lower: "freezing shards",
            tags_lower: &["cold".to_string(), "spell".to_string()],
            all_lines: &en_lines,
            all_lines_lower: &en_lower,
            match_terms: &terms,
            defensive_mechanic: false,
        })
        .expect("enabler");
        assert_eq!(enabler.role, SynergyRole::Enabler);

        let py_lines = vec![
            "Bolts that hit a Frozen enemy Consume the Freeze and cause an explosion of shrapnel."
                .to_string(),
        ];
        let py_lower: Vec<String> = py_lines.iter().map(|l| l.to_ascii_lowercase()).collect();
        let payoff = classify_candidate_role(RoleClassifierInput {
            kind: "gem",
            category: "gem",
            mechanic_id: "freeze",
            name_lower: "fragmentation rounds",
            tags_lower: &["payoff".to_string(), "projectile".to_string()],
            all_lines: &py_lines,
            all_lines_lower: &py_lower,
            match_terms: &terms,
            defensive_mechanic: false,
        })
        .expect("payoff");
        assert_eq!(payoff.role, SynergyRole::Payoff);

        let def_lines = vec!["30% increased Freeze Threshold".to_string()];
        let def_lower: Vec<String> = def_lines.iter().map(|l| l.to_ascii_lowercase()).collect();
        let self_def = classify_candidate_role(RoleClassifierInput {
            kind: "passive",
            category: "notable",
            mechanic_id: "freeze",
            name_lower: "chillproof",
            tags_lower: &["notable".to_string()],
            all_lines: &def_lines,
            all_lines_lower: &def_lower,
            match_terms: &terms,
            defensive_mechanic: false,
        });
        assert!(self_def.is_none());
    }

    #[test]
    fn domain_terms_bitmask_preserves_sorted_order_and_intersection() {
        assert!(DOMAIN_TERMS.len() <= 64);
        assert!(DOMAIN_TERMS.windows(2).all(|w| w[0].0 < w[1].0));

        let mask_a = collect_domain_terms_mask(
            "frost bolt",
            &[
                "deals cold damage and breaks armour on critical hit".to_string(),
                "cannot inflict poison".to_string(),
            ],
            &["projectile".to_string(), "spell".to_string()],
        );
        let mask_b = collect_domain_terms_mask(
            "shatter lance",
            &["hits against frozen targets with broken armour".to_string()],
            &["projectile".to_string()],
        );
        let shared = materialize_domain_terms(mask_a & mask_b);
        assert_eq!(shared, vec!["armour_break", "cold", "projectile"]);
    }

    #[test]
    fn role_cues_bitmask_gating_and_scored_pair_selection_parity() {
        use super::ranking::select_diverse_scored;
        use super::role_cues::{score_enabler_line, score_payoff_line};
        use super::types::ScoredPair;

        let mut pmask = 0u16;
        let mut pscore = 0.0;
        let mut preasons = Vec::new();
        score_payoff_line(
            "consumes freeze to explode",
            &mut pmask,
            &mut pscore,
            &mut preasons,
        );
        let first_score = pscore;
        score_payoff_line(
            "consuming freeze causes detonation",
            &mut pmask,
            &mut pscore,
            &mut preasons,
        );
        assert_eq!(pscore, first_score);
        assert_eq!(preasons.len(), 2);

        let mut emask = 0u16;
        let mut escore = 0.0;
        let mut ereasons = Vec::new();
        score_enabler_line(
            "cannot inflict freeze, grants a frenzy charge",
            &mut emask,
            &mut escore,
            &mut ereasons,
        );
        assert_eq!(escore, 0.0);
        score_enabler_line(
            "hits inflict freeze and 50% more freeze buildup",
            &mut emask,
            &mut escore,
            &mut ereasons,
        );
        assert!((escore - 7.2).abs() < 1e-9);

        let scored = vec![
            ScoredPair {
                en_idx: 0,
                py_idx: 1,
                score: 12.0,
                verified: true,
                direct_support_compatible: None,
                blocked_direct_support: false,
                shared_terms_mask: 1,
            },
            ScoredPair {
                en_idx: 0,
                py_idx: 2,
                score: 11.0,
                verified: true,
                direct_support_compatible: None,
                blocked_direct_support: false,
                shared_terms_mask: 1,
            },
            ScoredPair {
                en_idx: 3,
                py_idx: 4,
                score: 10.0,
                verified: true,
                direct_support_compatible: None,
                blocked_direct_support: false,
                shared_terms_mask: 1,
            },
            ScoredPair {
                en_idx: 5,
                py_idx: 6,
                score: 15.0,
                verified: false,
                direct_support_compatible: None,
                blocked_direct_support: false,
                shared_terms_mask: 1,
            },
        ];
        let picked = select_diverse_scored(&scored, 3, 1);
        assert_eq!(
            picked
                .iter()
                .map(|p| (p.en_idx, p.py_idx))
                .collect::<Vec<_>>(),
            vec![(0, 1), (3, 4), (0, 2)]
        );
    }
}
