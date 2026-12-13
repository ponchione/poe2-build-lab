use std::collections::{BTreeSet, HashMap};

use crate::db::CoverageOverallStatus;

use super::extract::category_rank;
use super::types::{
    CandidateRecord, EntityKey, ExcludedEntityRef, FilteredUnverifiedSummary, SynergyPair,
};

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct EntityDedupKey(String, String, String);

pub(super) fn compare_side_candidates(
    a: &CandidateRecord,
    b: &CandidateRecord,
    is_enabler: bool,
) -> std::cmp::Ordering {
    let a_full = a.entity.coverage_status == CoverageOverallStatus::Full;
    let b_full = b.entity.coverage_status == CoverageOverallStatus::Full;
    let a_score = if is_enabler {
        a.enabler_score
    } else {
        a.payoff_score
    };
    let b_score = if is_enabler {
        b.enabler_score
    } else {
        b.payoff_score
    };
    b_full
        .cmp(&a_full)
        .then_with(|| b_score.total_cmp(&a_score))
        .then_with(|| category_rank(&a.entity.category).cmp(&category_rank(&b.entity.category)))
        .then_with(|| a.entity.name.cmp(&b.entity.name))
        .then_with(|| a.entity.id.cmp(&b.entity.id))
}

pub(super) fn select_side_candidates(
    candidates: &[CandidateRecord],
    sorted_indices: &[usize],
    max_verified: usize,
    max_unverified: usize,
) -> Vec<usize> {
    let mut out = Vec::new();
    let mut seen_dedup: BTreeSet<EntityDedupKey> = BTreeSet::new();
    let mut verified_taken = 0usize;
    let mut unverified_taken = 0usize;

    for &idx in sorted_indices {
        let c = &candidates[idx];
        let is_full = c.entity.coverage_status == CoverageOverallStatus::Full;
        if is_full && verified_taken >= max_verified {
            continue;
        }
        if !is_full && unverified_taken >= max_unverified {
            continue;
        }
        if !seen_dedup.insert(entity_dedup_key(c)) {
            continue;
        }
        out.push(idx);
        if is_full {
            verified_taken += 1;
        } else {
            unverified_taken += 1;
        }
    }
    out
}

pub(super) fn entity_dedup_key(c: &CandidateRecord) -> EntityDedupKey {
    if c.entity.kind == "support"
        && let Some(ref fam) = c.gem_family
        && !fam.is_empty()
    {
        return EntityDedupKey(
            c.entity.kind.clone(),
            fam.to_ascii_lowercase(),
            strip_roman_tier(&c.entity.name).to_ascii_lowercase(),
        );
    }
    EntityDedupKey(
        c.entity.kind.clone(),
        String::new(),
        c.entity.name.to_ascii_lowercase(),
    )
}

fn strip_roman_tier(name: &str) -> &str {
    let trimmed = name.trim();
    for suffix in [" I", " II", " III", " IV", " V"] {
        if let Some(stem) = trimmed.strip_suffix(suffix) {
            return stem;
        }
    }
    trimmed
}

pub(super) fn compare_pairs(a: &SynergyPair, b: &SynergyPair) -> std::cmp::Ordering {
    b.verified
        .cmp(&a.verified)
        .then_with(|| b.score.total_cmp(&a.score))
        .then_with(|| a.mechanic.cmp(&b.mechanic))
        .then_with(|| a.enabler.kind.cmp(&b.enabler.kind))
        .then_with(|| a.enabler.id.cmp(&b.enabler.id))
        .then_with(|| a.enabler.scope.cmp(&b.enabler.scope))
        .then_with(|| a.payoff.kind.cmp(&b.payoff.kind))
        .then_with(|| a.payoff.id.cmp(&b.payoff.id))
        .then_with(|| a.payoff.scope.cmp(&b.payoff.scope))
}

/// Selects up to `limit` diverse pairs within one bucket (preserving input priority order).
fn fill_diverse_bucket(
    bucket: Vec<SynergyPair>,
    limit: usize,
    max_per_entity: usize,
    max_per_mechanic: Option<usize>,
    selected: &mut Vec<SynergyPair>,
    entity_counts: &mut HashMap<EntityKey, usize>,
    mech_counts: &mut HashMap<String, usize>,
) {
    let mut deferred = Vec::new();
    for pair in bucket {
        if selected.len() >= limit {
            return;
        }
        let ek = (
            pair.enabler.kind.clone(),
            pair.enabler.id.clone(),
            pair.enabler.scope.clone(),
        );
        let pk = (
            pair.payoff.kind.clone(),
            pair.payoff.id.clone(),
            pair.payoff.scope.clone(),
        );
        let ec = entity_counts.get(&ek).copied().unwrap_or(0);
        let pc = entity_counts.get(&pk).copied().unwrap_or(0);
        let mc_ok = max_per_mechanic
            .is_none_or(|cap| mech_counts.get(&pair.mechanic).copied().unwrap_or(0) < cap);
        if mc_ok && ec < max_per_entity && pc < max_per_entity {
            if max_per_mechanic.is_some() {
                *mech_counts.entry(pair.mechanic.clone()).or_insert(0) += 1;
            }
            *entity_counts.entry(ek).or_insert(0) += 1;
            *entity_counts.entry(pk).or_insert(0) += 1;
            selected.push(pair);
        } else {
            deferred.push(pair);
        }
    }
    for pair in deferred {
        if selected.len() >= limit {
            break;
        }
        selected.push(pair);
    }
}

/// Selects up to `limit` pairs while preserving verified-first ordering and preventing any single
/// entity from dominating the top results.
pub(super) fn select_diverse_pairs(
    sorted_pairs: Vec<SynergyPair>,
    limit: usize,
    max_per_entity: usize,
) -> Vec<SynergyPair> {
    if limit == 0 || sorted_pairs.is_empty() {
        return Vec::new();
    }
    let (verified_pairs, unverified_pairs): (Vec<_>, Vec<_>) =
        sorted_pairs.into_iter().partition(|p| p.verified);
    let mut selected = Vec::with_capacity(limit);
    let mut entity_counts: HashMap<EntityKey, usize> = HashMap::new();
    let mut mech_counts: HashMap<String, usize> = HashMap::new();
    fill_diverse_bucket(
        verified_pairs,
        limit,
        max_per_entity,
        None,
        &mut selected,
        &mut entity_counts,
        &mut mech_counts,
    );
    fill_diverse_bucket(
        unverified_pairs,
        limit,
        max_per_entity,
        None,
        &mut selected,
        &mut entity_counts,
        &mut mech_counts,
    );
    selected
}

/// Selects up to `limit` pairs across multiple mechanics so the default overview stays diverse
/// while strictly keeping verified pairs ahead of unverified pairs.
pub(super) fn select_cross_mechanic_pairs(
    sorted_pairs: Vec<SynergyPair>,
    limit: usize,
) -> Vec<SynergyPair> {
    if limit == 0 || sorted_pairs.is_empty() {
        return Vec::new();
    }
    let (verified_pairs, unverified_pairs): (Vec<_>, Vec<_>) =
        sorted_pairs.into_iter().partition(|p| p.verified);
    let mut selected = Vec::with_capacity(limit);
    let mut mech_counts: HashMap<String, usize> = HashMap::new();
    let mut entity_counts: HashMap<EntityKey, usize> = HashMap::new();
    let max_per_mechanic = (limit / 6).clamp(2, 4);
    fill_diverse_bucket(
        verified_pairs,
        limit,
        2,
        Some(max_per_mechanic),
        &mut selected,
        &mut entity_counts,
        &mut mech_counts,
    );
    fill_diverse_bucket(
        unverified_pairs,
        limit,
        2,
        Some(max_per_mechanic),
        &mut selected,
        &mut entity_counts,
        &mut mech_counts,
    );
    selected
}

pub(super) fn summarize_excluded(
    mut excluded: Vec<ExcludedEntityRef>,
) -> FilteredUnverifiedSummary {
    excluded.sort_by(|a, b| {
        category_rank(&a.category)
            .cmp(&category_rank(&b.category))
            .then_with(|| b.coverage_counts.full.cmp(&a.coverage_counts.full))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
            .then_with(|| a.scope.cmp(&b.scope))
    });

    let mut summary = FilteredUnverifiedSummary {
        total_filtered: excluded.len(),
        ..Default::default()
    };
    for ex in &excluded {
        match ex.coverage_status {
            CoverageOverallStatus::Partial => summary.partial_count += 1,
            CoverageOverallStatus::None => summary.none_count += 1,
            CoverageOverallStatus::NoLines => summary.no_lines_count += 1,
            CoverageOverallStatus::Full => {}
        }
        *summary.by_kind.entry(ex.kind.clone()).or_insert(0) += 1;
    }
    summary.sample_excluded = excluded.into_iter().take(10).collect();
    summary
}
