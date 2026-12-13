mod classifier;
mod conflicts;
mod evaluate;
mod extract;
mod pairing;
mod queries;
pub mod radar;
mod ranking;
mod role_cues;
mod text_match;
mod types;

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;

use crate::db::{IndexDb, build_fts5_match_expr};

use evaluate::{evaluate_single_mechanic, preload_coverage_counts, preload_passive_overrides};
use queries::{SAVED_MECHANIC_QUERIES, normalize_mechanic_key};
use ranking::{
    compare_pairs, select_cross_mechanic_pairs, select_diverse_pairs, summarize_excluded,
};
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

    let coverage_map = preload_coverage_counts(db)?;
    let passive_overrides = preload_passive_overrides(db)?;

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
            &coverage_map,
            &passive_overrides,
            &mechanic_id,
            &label,
            &fts_expr,
            &match_terms,
            defensive_mechanic,
            opts.include_unverified,
        )?;

        let total_pairs_found = eval.pairs.len();
        let mut pairs = select_diverse_pairs(eval.pairs, opts.limit, 3);
        for (idx, p) in pairs.iter_mut().enumerate() {
            p.rank = idx + 1;
        }
        let verified_returned = pairs.iter().filter(|p| p.verified).count();
        let unverified_returned = pairs.len() - verified_returned;

        let enablers = eval.enablers.into_iter().take(opts.limit.max(10)).collect();
        let payoffs = eval.payoffs.into_iter().take(opts.limit.max(10)).collect();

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
            enablers,
            payoffs,
            pairs,
            available_saved_mechanics,
        })
    } else {
        let mut mechanics = Vec::with_capacity(SAVED_MECHANIC_QUERIES.len());
        let mut all_pairs: Vec<SynergyPair> = Vec::new();
        let mut excluded_seen: BTreeMap<(String, String, String), ExcludedEntityRef> =
            BTreeMap::new();

        for saved in SAVED_MECHANIC_QUERIES {
            let terms: Vec<String> = saved.match_terms.iter().map(|s| (*s).to_string()).collect();
            let eval = evaluate_single_mechanic(
                db,
                &coverage_map,
                &passive_overrides,
                saved.id,
                saved.label,
                saved.fts_expr,
                &terms,
                saved.defensive_mechanic,
                opts.include_unverified,
            )?;
            for ex in eval.all_excluded {
                excluded_seen
                    .entry((ex.kind.clone(), ex.id.clone(), ex.scope.clone()))
                    .or_insert(ex);
            }
            mechanics.push(eval.breakdown);
            let per_mech_cap = (opts.limit.max(10) / 3).clamp(3, 8);
            all_pairs.extend(select_diverse_pairs(eval.pairs, per_mech_cap, 2));
        }

        all_pairs.sort_by(compare_pairs);
        let mut seen_pair_entities: BTreeSet<(String, String, String, String, String, String)> =
            BTreeSet::new();
        let mut deduped_pairs = Vec::new();
        for pair in all_pairs {
            let key = (
                pair.enabler.kind.clone(),
                pair.enabler.id.clone(),
                pair.enabler.scope.clone(),
                pair.payoff.kind.clone(),
                pair.payoff.id.clone(),
                pair.payoff.scope.clone(),
            );
            if seen_pair_entities.insert(key) {
                deduped_pairs.push(pair);
            }
        }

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
        let enabler = classify_candidate_role(RoleClassifierInput {
            kind: "gem",
            category: "gem",
            mechanic_id: "freeze",
            name: "Freezing Shards",
            tags: &["cold".to_string(), "spell".to_string()],
            all_lines: &["100% more Freeze Buildup".to_string()],
            match_terms: &terms,
            defensive_mechanic: false,
        })
        .expect("enabler");
        assert_eq!(enabler.role, SynergyRole::Enabler);

        let payoff = classify_candidate_role(RoleClassifierInput {
            kind: "gem",
            category: "gem",
            mechanic_id: "freeze",
            name: "Fragmentation Rounds",
            tags: &["payoff".to_string(), "projectile".to_string()],
            all_lines: &["Bolts that hit a Frozen enemy Consume the Freeze and cause an explosion of shrapnel.".to_string()],
            match_terms: &terms,
            defensive_mechanic: false,
        })
        .expect("payoff");
        assert_eq!(payoff.role, SynergyRole::Payoff);

        let self_def = classify_candidate_role(RoleClassifierInput {
            kind: "passive",
            category: "notable",
            mechanic_id: "freeze",
            name: "Chillproof",
            tags: &["notable".to_string()],
            all_lines: &["30% increased Freeze Threshold".to_string()],
            match_terms: &terms,
            defensive_mechanic: false,
        });
        assert!(self_def.is_none());
    }
}
