use std::collections::{HashMap, HashSet};

use crate::db::{CoverageOverallStatus, matches_support_type_rules};

use super::conflicts::entities_conflict;
use super::extract::materialize_domain_terms;
use super::ranking::{
    EntityDedupKey, compare_scored_pairs, compare_side_candidates, select_diverse_scored,
    select_side_candidates,
};
use super::types::{
    CandidateRecord, PassiveOverrideMap, ScoredPair, SynergyEntity, SynergyPair, SynergyRole,
};

pub(super) struct PairedMechanicResult {
    pub(super) enabler_count: usize,
    pub(super) payoff_count: usize,
    pub(super) pairs_found: usize,
    pub(super) enablers: Vec<SynergyEntity>,
    pub(super) payoffs: Vec<SynergyEntity>,
    pub(super) pairs: Vec<SynergyPair>,
}

pub(super) fn pair_mechanic_candidates(
    candidates: &[CandidateRecord],
    passive_overrides: &PassiveOverrideMap,
    mechanic_id: &str,
    include_unverified: bool,
    pair_limit: usize,
    max_per_entity: usize,
    side_return_limit: usize,
) -> PairedMechanicResult {
    let mut enabler_indices: Vec<usize> = Vec::new();
    let mut payoff_indices: Vec<usize> = Vec::new();
    for (idx, c) in candidates.iter().enumerate() {
        match c.entity.role {
            SynergyRole::Enabler => enabler_indices.push(idx),
            SynergyRole::Payoff => payoff_indices.push(idx),
            SynergyRole::Both => {
                enabler_indices.push(idx);
                payoff_indices.push(idx);
            }
        }
    }

    enabler_indices.sort_by(|&a, &b| compare_side_candidates(&candidates[a], &candidates[b], true));
    payoff_indices.sort_by(|&a, &b| compare_side_candidates(&candidates[a], &candidates[b], false));

    const MAX_SIDE_CANDIDATES: usize = 60;
    const MAX_UNVERIFIED_SIDE: usize = 30;
    let paired_enablers = select_side_candidates(
        candidates,
        &enabler_indices,
        MAX_SIDE_CANDIDATES,
        if include_unverified {
            MAX_UNVERIFIED_SIDE
        } else {
            0
        },
    );
    let paired_payoffs = select_side_candidates(
        candidates,
        &payoff_indices,
        MAX_SIDE_CANDIDATES,
        if include_unverified {
            MAX_UNVERIFIED_SIDE
        } else {
            0
        },
    );

    let mut raw_pairs: Vec<ScoredPair> = Vec::new();
    let mut seen_unordered: HashMap<(usize, usize), usize> = HashMap::new();

    for &ei in &paired_enablers {
        let en = &candidates[ei];
        for &pi in &paired_payoffs {
            if ei == pi {
                continue;
            }
            let py = &candidates[pi];
            if en.entity.kind == py.entity.kind
                && en.entity.id == py.entity.id
                && en.entity.scope == py.entity.scope
            {
                continue;
            }
            if en.entity.category == "ascendancy_passive"
                && py.entity.category == "ascendancy_passive"
            {
                continue;
            }
            if en.entity.kind == "support" && py.entity.kind == "support" {
                continue;
            }
            if entities_conflict(en, py, passive_overrides) {
                continue;
            }

            let Some(scored) = score_synergy_pair(ei, pi, en, py) else {
                continue;
            };

            let unordered = if ei < pi { (ei, pi) } else { (pi, ei) };
            if let Some(&existing_idx) = seen_unordered.get(&unordered) {
                if compare_scored_pairs(candidates, &scored, &raw_pairs[existing_idx]).is_lt() {
                    raw_pairs[existing_idx] = scored;
                }
            } else {
                let idx = raw_pairs.len();
                seen_unordered.insert(unordered, idx);
                raw_pairs.push(scored);
            }
        }
    }

    raw_pairs.sort_by(|a, b| compare_scored_pairs(candidates, a, b));

    let mut seen_named_pairs: HashSet<(&EntityDedupKey, &EntityDedupKey)> =
        HashSet::with_capacity(raw_pairs.len());
    let mut deduped: Vec<ScoredPair> = Vec::with_capacity(raw_pairs.len());
    for entry in raw_pairs {
        if seen_named_pairs.insert((
            &candidates[entry.en_idx].dedup_key,
            &candidates[entry.py_idx].dedup_key,
        )) {
            deduped.push(entry);
        }
    }

    let pairs_found = deduped.len();
    let selected = select_diverse_scored(&deduped, pair_limit, max_per_entity);
    let pairs = selected
        .into_iter()
        .map(|s| materialize_synergy_pair(mechanic_id, candidates, s))
        .collect();

    let enablers: Vec<SynergyEntity> = enabler_indices
        .iter()
        .take(side_return_limit)
        .map(|&i| candidates[i].entity.clone())
        .collect();
    let payoffs: Vec<SynergyEntity> = payoff_indices
        .iter()
        .take(side_return_limit)
        .map(|&i| candidates[i].entity.clone())
        .collect();

    PairedMechanicResult {
        enabler_count: enabler_indices.len(),
        payoff_count: payoff_indices.len(),
        pairs_found,
        enablers,
        payoffs,
        pairs,
    }
}

fn score_synergy_pair(
    en_idx: usize,
    py_idx: usize,
    en: &CandidateRecord,
    py: &CandidateRecord,
) -> Option<ScoredPair> {
    let mut direct_support_compatible = check_gem_support_compatibility(en, py);
    let mut blocked_direct_support = false;
    if direct_support_compatible == Some(true) {
        let sup = if en.entity.kind == "support" { en } else { py };
        if sup.blocks_mechanic {
            direct_support_compatible = Some(false);
            blocked_direct_support = true;
        }
    }

    let shared_tags_count = en
        .significant_tags
        .intersection(&py.significant_tags)
        .count();
    let shared_terms_mask = en.domain_terms_mask & py.domain_terms_mask;
    let shared_terms_count = shared_terms_mask.count_ones() as usize;

    let mut score = en.enabler_score + py.payoff_score;
    score += cross_category_bonus(&en.entity.category, &py.entity.category);
    score += (shared_tags_count.min(5) as f64) * 1.4;
    score += (shared_terms_count.min(6) as f64) * 0.85;

    match direct_support_compatible {
        Some(true) => score += 3.0,
        Some(false) => {
            if blocked_direct_support {
                score -= 2.5;
            } else if en.enabler_score >= 3.0 && py.payoff_score >= 3.0 {
                score -= 1.0;
            } else {
                score -= 3.5;
            }
        }
        None => {}
    }

    if en.entity.category == "ascendancy_passive" {
        score -= 2.5;
    }
    if py.entity.category == "ascendancy_passive" {
        score -= 2.5;
    }

    if score <= 0.5 {
        return None;
    }

    let verified = en.entity.coverage_status == CoverageOverallStatus::Full
        && py.entity.coverage_status == CoverageOverallStatus::Full;
    if verified {
        score += 4.0;
    } else {
        score *= 0.55;
    }

    Some(ScoredPair {
        en_idx,
        py_idx,
        score: (score * 100.0).round() / 100.0,
        verified,
        direct_support_compatible,
        blocked_direct_support,
        shared_terms_mask,
    })
}

fn materialize_synergy_pair(
    mechanic_id: &str,
    candidates: &[CandidateRecord],
    s: ScoredPair,
) -> SynergyPair {
    let en = &candidates[s.en_idx];
    let py = &candidates[s.py_idx];
    let shared_tags: Vec<String> = en
        .significant_tags
        .intersection(&py.significant_tags)
        .cloned()
        .collect();
    let shared_terms = materialize_domain_terms(s.shared_terms_mask);

    let mut rationale_parts: Vec<String> = Vec::with_capacity(4);
    rationale_parts.push(format!(
        "{} [{}] enables {} -> {} [{}] pays it off",
        en.entity.name, en.entity.category, mechanic_id, py.entity.name, py.entity.category
    ));
    if let Some(true) = s.direct_support_compatible {
        rationale_parts.push("direct support-gem compatible".to_string());
    } else if s.blocked_direct_support {
        rationale_parts.push(
            "cross-skill combo (support blocks mechanic on directly supported skill)".to_string(),
        );
    } else if let Some(false) = s.direct_support_compatible {
        rationale_parts.push("cross-skill combo (support links to a separate skill)".to_string());
    }
    if !shared_tags.is_empty() {
        let preview: Vec<&str> = shared_tags.iter().take(4).map(String::as_str).collect();
        rationale_parts.push(format!("shared tags: {}", preview.join(", ")));
    }
    if !shared_terms.is_empty() {
        let preview: Vec<&str> = shared_terms.iter().take(4).map(String::as_str).collect();
        rationale_parts.push(format!("shared mechanics: {}", preview.join(", ")));
    }

    let coverage_warning = if s.verified {
        None
    } else {
        let mut sides = Vec::new();
        if en.entity.coverage_status != CoverageOverallStatus::Full {
            sides.push(format!(
                "enabler '{}' ({}, f={}/p={}/n={})",
                en.entity.name,
                en.entity.coverage_status.as_str(),
                en.entity.coverage_counts.full,
                en.entity.coverage_counts.partial,
                en.entity.coverage_counts.none
            ));
        }
        if py.entity.coverage_status != CoverageOverallStatus::Full {
            sides.push(format!(
                "payoff '{}' ({}, f={}/p={}/n={})",
                py.entity.name,
                py.entity.coverage_status.as_str(),
                py.entity.coverage_counts.full,
                py.entity.coverage_counts.partial,
                py.entity.coverage_counts.none
            ));
        }
        Some(format!(
            "unverified PoB2 coverage on {}",
            sides.join(" and ")
        ))
    };

    SynergyPair {
        rank: 0,
        mechanic: mechanic_id.to_string(),
        score: s.score,
        verified: s.verified,
        enabler: en.entity.clone(),
        payoff: py.entity.clone(),
        shared_tags,
        shared_terms,
        direct_support_compatible: s.direct_support_compatible,
        rationale: rationale_parts.join("; "),
        coverage_warning,
    }
}

fn check_gem_support_compatibility(en: &CandidateRecord, py: &CandidateRecord) -> Option<bool> {
    let (gem, sup) = match (en.entity.kind.as_str(), py.entity.kind.as_str()) {
        ("gem", "support") => (en, py),
        ("support", "gem") => (py, en),
        _ => return None,
    };
    if gem.active_effects.is_empty() {
        return None;
    }
    let compatible = gem.active_effects.iter().any(|eff| {
        if eff.cannot_be_supported {
            return false;
        }
        let minion_types = if eff.minion_skill_types.is_empty() {
            None
        } else {
            Some(&eff.minion_skill_types)
        };
        matches_support_type_rules(
            &sup.require_skill_types,
            &sup.exclude_skill_types,
            sup.ignore_minion_types,
            &eff.skill_types,
            minion_types,
        )
    });
    Some(compatible)
}

fn cross_category_bonus(a: &str, b: &str) -> f64 {
    let pair = if a <= b { (a, b) } else { (b, a) };
    match pair {
        ("gem", "unique")
        | ("gem", "keystone")
        | ("ascendancy_notable", "gem")
        | ("ascendancy_option", "gem") => 4.2,
        ("gem", "gem") | ("gem", "support") | ("gem", "notable") => 3.5,
        ("keystone", "unique")
        | ("ascendancy_notable", "unique")
        | ("ascendancy_option", "unique")
        | ("support", "unique") => 3.4,
        ("ascendancy_notable", "keystone")
        | ("ascendancy_notable", "support")
        | ("keystone", "support") => 3.1,
        ("notable", "unique") | ("notable", "support") | ("keystone", "notable") => 2.4,
        ("ascendancy_notable", "notable") | ("ascendancy_option", "notable") => 2.2,
        ("unique", "unique") => 2.0,
        ("notable", "notable") => 0.8,
        _ if a != b => 1.8,
        _ => 0.5,
    }
}
