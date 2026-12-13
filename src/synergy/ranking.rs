use std::collections::{HashMap, HashSet};
use std::ops::Range;

use crate::db::CoverageOverallStatus;

use super::extract::category_rank;
use super::types::{
    CandidateRecord, ExcludedEntityRef, FilteredUnverifiedSummary, ScoredPair, SynergyPair,
};

#[derive(Clone, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub(super) struct EntityDedupKey(String, String, String);

pub(super) fn build_entity_dedup_key(
    kind: &str,
    name: &str,
    gem_family: Option<&str>,
) -> EntityDedupKey {
    if kind == "support"
        && let Some(fam) = gem_family
        && !fam.is_empty()
    {
        return EntityDedupKey(
            kind.to_string(),
            fam.to_ascii_lowercase(),
            strip_roman_tier(name).to_ascii_lowercase(),
        );
    }
    EntityDedupKey(kind.to_string(), String::new(), name.to_ascii_lowercase())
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
    let mut out = Vec::with_capacity((max_verified + max_unverified).min(sorted_indices.len()));
    let mut seen_dedup: HashSet<&EntityDedupKey> =
        HashSet::with_capacity((max_verified + max_unverified).min(sorted_indices.len()));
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
        if !seen_dedup.insert(&c.dedup_key) {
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

pub(super) fn compare_scored_pairs(
    candidates: &[CandidateRecord],
    a: &ScoredPair,
    b: &ScoredPair,
) -> std::cmp::Ordering {
    let en_a = &candidates[a.en_idx].entity;
    let en_b = &candidates[b.en_idx].entity;
    let py_a = &candidates[a.py_idx].entity;
    let py_b = &candidates[b.py_idx].entity;
    b.verified
        .cmp(&a.verified)
        .then_with(|| b.score.total_cmp(&a.score))
        .then_with(|| en_a.kind.cmp(&en_b.kind))
        .then_with(|| en_a.id.cmp(&en_b.id))
        .then_with(|| en_a.scope.cmp(&en_b.scope))
        .then_with(|| py_a.kind.cmp(&py_b.kind))
        .then_with(|| py_a.id.cmp(&py_b.id))
        .then_with(|| py_a.scope.cmp(&py_b.scope))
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

fn fill_diverse_scored_bucket(
    bucket: &[ScoredPair],
    limit: usize,
    max_per_entity: usize,
    selected: &mut Vec<ScoredPair>,
    entity_counts: &mut HashMap<usize, usize>,
) {
    let mut deferred: Vec<ScoredPair> = Vec::new();
    for &pair in bucket {
        if selected.len() >= limit {
            return;
        }
        let ec = entity_counts.get(&pair.en_idx).copied().unwrap_or(0);
        let pc = entity_counts.get(&pair.py_idx).copied().unwrap_or(0);
        if ec < max_per_entity && pc < max_per_entity {
            *entity_counts.entry(pair.en_idx).or_insert(0) += 1;
            *entity_counts.entry(pair.py_idx).or_insert(0) += 1;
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

/// Selects up to `limit` scored pairs while preserving verified-first ordering and preventing any
/// single entity from dominating the top results.
pub(super) fn select_diverse_scored(
    sorted_pairs: &[ScoredPair],
    limit: usize,
    max_per_entity: usize,
) -> Vec<ScoredPair> {
    if limit == 0 || sorted_pairs.is_empty() {
        return Vec::new();
    }
    let split = sorted_pairs.partition_point(|p| p.verified);
    let mut selected = Vec::with_capacity(limit.min(sorted_pairs.len()));
    let mut entity_counts: HashMap<usize, usize> = HashMap::new();
    fill_diverse_scored_bucket(
        &sorted_pairs[..split],
        limit,
        max_per_entity,
        &mut selected,
        &mut entity_counts,
    );
    fill_diverse_scored_bucket(
        &sorted_pairs[split..],
        limit,
        max_per_entity,
        &mut selected,
        &mut entity_counts,
    );
    selected
}

fn fill_diverse_cross_bucket<'a>(
    pairs: &'a [SynergyPair],
    range: Range<usize>,
    limit: usize,
    max_per_mechanic: usize,
    selected: &mut Vec<usize>,
    entity_counts: &mut HashMap<(&'a str, &'a str, &'a str), usize>,
    mech_counts: &mut HashMap<&'a str, usize>,
) {
    const MAX_PER_ENTITY: usize = 2;
    let mut deferred = Vec::new();
    for idx in range {
        if selected.len() >= limit {
            return;
        }
        let pair = &pairs[idx];
        let ek = (
            pair.enabler.kind.as_str(),
            pair.enabler.id.as_str(),
            pair.enabler.scope.as_str(),
        );
        let pk = (
            pair.payoff.kind.as_str(),
            pair.payoff.id.as_str(),
            pair.payoff.scope.as_str(),
        );
        let ec = entity_counts.get(&ek).copied().unwrap_or(0);
        let pc = entity_counts.get(&pk).copied().unwrap_or(0);
        let mc = mech_counts
            .get(pair.mechanic.as_str())
            .copied()
            .unwrap_or(0);
        if mc < max_per_mechanic && ec < MAX_PER_ENTITY && pc < MAX_PER_ENTITY {
            *mech_counts.entry(pair.mechanic.as_str()).or_insert(0) += 1;
            *entity_counts.entry(ek).or_insert(0) += 1;
            *entity_counts.entry(pk).or_insert(0) += 1;
            selected.push(idx);
        } else {
            deferred.push(idx);
        }
    }
    for idx in deferred {
        if selected.len() >= limit {
            break;
        }
        selected.push(idx);
    }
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
    let split = sorted_pairs.partition_point(|p| p.verified);
    let max_per_mechanic = (limit / 6).clamp(2, 4);
    let selected_indices = {
        let mut selected = Vec::with_capacity(limit.min(sorted_pairs.len()));
        let mut mech_counts: HashMap<&str, usize> = HashMap::new();
        let mut entity_counts: HashMap<(&str, &str, &str), usize> = HashMap::new();
        fill_diverse_cross_bucket(
            &sorted_pairs,
            0..split,
            limit,
            max_per_mechanic,
            &mut selected,
            &mut entity_counts,
            &mut mech_counts,
        );
        fill_diverse_cross_bucket(
            &sorted_pairs,
            split..sorted_pairs.len(),
            limit,
            max_per_mechanic,
            &mut selected,
            &mut entity_counts,
            &mut mech_counts,
        );
        selected
    };
    let mut slots: Vec<Option<SynergyPair>> = sorted_pairs.into_iter().map(Some).collect();
    selected_indices
        .into_iter()
        .filter_map(|idx| slots[idx].take())
        .collect()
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
