use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use crate::db::CoverageOverallStatus;

use super::extract::category_rank;
use super::types::{
    CandidateRecord, ExcludedEntityRef, FilteredUnverifiedSummary, ScoredPair, SynergyEntity,
    SynergyPair,
};

#[derive(Clone, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub(super) struct EntityDedupKey(String, String, String);

pub(super) fn entity_sort_key(e: &SynergyEntity) -> (&str, &str, &str) {
    (e.kind.as_str(), e.id.as_str(), e.scope.as_str())
}

pub(super) fn build_entity_dedup_key(
    kind: &str,
    name: &str,
    gem_family: Option<&str>,
) -> EntityDedupKey {
    if kind == "support"
        && let Some(fam) = gem_family
        && !fam.is_empty()
    {
        let stem = [" I", " II", " III", " IV", " V"]
            .into_iter()
            .find_map(|s| name.trim().strip_suffix(s))
            .unwrap_or_else(|| name.trim());
        return EntityDedupKey(
            kind.to_string(),
            fam.to_ascii_lowercase(),
            stem.to_ascii_lowercase(),
        );
    }
    EntityDedupKey(kind.to_string(), String::new(), name.to_ascii_lowercase())
}

pub(super) fn compare_side_candidates(
    a: &CandidateRecord,
    b: &CandidateRecord,
    is_enabler: bool,
) -> std::cmp::Ordering {
    let a_full = a.entity.coverage_status == CoverageOverallStatus::Full;
    let b_full = b.entity.coverage_status == CoverageOverallStatus::Full;
    let (a_score, b_score) = if is_enabler {
        (a.enabler_score, b.enabler_score)
    } else {
        (a.payoff_score, b.payoff_score)
    };
    b_full
        .cmp(&a_full)
        .then_with(|| b_score.total_cmp(&a_score))
        .then_with(|| category_rank(&a.entity.category).cmp(&category_rank(&b.entity.category)))
        .then_with(|| (&a.entity.name, &a.entity.id).cmp(&(&b.entity.name, &b.entity.id)))
}

pub(super) fn select_side_candidates(
    candidates: &[CandidateRecord],
    sorted_indices: &[usize],
    max_verified: usize,
    max_unverified: usize,
) -> Vec<usize> {
    let cap = (max_verified + max_unverified).min(sorted_indices.len());
    let mut out = Vec::with_capacity(cap);
    let mut seen_dedup = HashSet::with_capacity(cap);
    let (mut verified_taken, mut unverified_taken) = (0usize, 0usize);

    for &idx in sorted_indices {
        let c = &candidates[idx];
        let is_full = c.entity.coverage_status == CoverageOverallStatus::Full;
        let (counter, limit) = if is_full {
            (&mut verified_taken, max_verified)
        } else {
            (&mut unverified_taken, max_unverified)
        };
        if *counter >= limit || !seen_dedup.insert(&c.extract.dedup_key) {
            continue;
        }
        *counter += 1;
        out.push(idx);
    }
    out
}

pub(super) fn compare_scored_pairs(
    candidates: &[CandidateRecord],
    a: &ScoredPair,
    b: &ScoredPair,
) -> std::cmp::Ordering {
    let en_a = entity_sort_key(&candidates[a.en_idx].entity);
    let en_b = entity_sort_key(&candidates[b.en_idx].entity);
    let py_a = entity_sort_key(&candidates[a.py_idx].entity);
    let py_b = entity_sort_key(&candidates[b.py_idx].entity);
    b.verified
        .cmp(&a.verified)
        .then_with(|| b.score.total_cmp(&a.score))
        .then_with(|| (en_a, py_a).cmp(&(en_b, py_b)))
}

pub(super) fn compare_pairs(a: &SynergyPair, b: &SynergyPair) -> std::cmp::Ordering {
    b.verified
        .cmp(&a.verified)
        .then_with(|| b.score.total_cmp(&a.score))
        .then_with(|| {
            (
                &a.mechanic,
                entity_sort_key(&a.enabler),
                entity_sort_key(&a.payoff),
            )
                .cmp(&(
                    &b.mechanic,
                    entity_sort_key(&b.enabler),
                    entity_sort_key(&b.payoff),
                ))
        })
}

/// Selects up to `limit` pairs, the first `verified` ones ahead of the rest. Within each group,
/// pairs that `try_take` accepts come before the ones it turns down.
fn select_verified_first<'a, T>(
    sorted_pairs: &'a [T],
    verified: usize,
    limit: usize,
    mut try_take: impl FnMut(&'a T) -> bool,
) -> Vec<&'a T> {
    let (verified, unverified) = sorted_pairs.split_at(verified);
    let mut selected = Vec::new();
    for bucket in [verified, unverified] {
        let mut deferred = Vec::new();
        for pair in bucket {
            if selected.len() >= limit {
                return selected;
            }
            if try_take(pair) {
                selected.push(pair);
            } else {
                deferred.push(pair);
            }
        }
        let room = limit - selected.len();
        selected.extend(deferred.into_iter().take(room));
    }
    selected
}

/// Counts one more pair for both entities unless either already has `max_per_entity`.
fn take_entities<K: Copy + Eq + Hash>(
    counts: &mut HashMap<K, usize>,
    pair: [K; 2],
    max_per_entity: usize,
) -> bool {
    let has_room = pair
        .iter()
        .all(|entity| counts.get(entity).is_none_or(|&n| n < max_per_entity));
    if has_room {
        for entity in pair {
            *counts.entry(entity).or_default() += 1;
        }
    }
    has_room
}

/// Selects up to `limit` scored pairs while preserving verified-first ordering and preventing any
/// single entity from dominating the top results.
pub(super) fn select_diverse_scored(
    sorted_pairs: &[ScoredPair],
    limit: usize,
    max_per_entity: usize,
) -> Vec<&ScoredPair> {
    let verified = sorted_pairs.partition_point(|p| p.verified);
    let mut entity_counts = HashMap::new();
    select_verified_first(sorted_pairs, verified, limit, |pair| {
        take_entities(
            &mut entity_counts,
            [pair.en_idx, pair.py_idx],
            max_per_entity,
        )
    })
}

/// Selects up to `limit` pairs across multiple mechanics so the default overview stays diverse
/// while strictly keeping verified pairs ahead of unverified pairs.
pub(super) fn select_cross_mechanic_pairs(
    sorted_pairs: &[SynergyPair],
    limit: usize,
) -> Vec<SynergyPair> {
    const MAX_PER_ENTITY: usize = 2;
    let verified = sorted_pairs.partition_point(|p| p.verified);
    let max_per_mechanic = (limit / 6).clamp(2, 4);
    let mut mechanic_counts: HashMap<&str, usize> = HashMap::new();
    let mut entity_counts = HashMap::new();
    select_verified_first(sorted_pairs, verified, limit, |pair| {
        let mechanic_count = mechanic_counts.entry(&pair.mechanic).or_default();
        let entities = [
            entity_sort_key(&pair.enabler),
            entity_sort_key(&pair.payoff),
        ];
        let is_taken = *mechanic_count < max_per_mechanic
            && take_entities(&mut entity_counts, entities, MAX_PER_ENTITY);
        *mechanic_count += usize::from(is_taken);
        is_taken
    })
    .into_iter()
    .cloned()
    .collect()
}

pub(super) fn summarize_excluded(
    mut excluded: Vec<ExcludedEntityRef>,
) -> FilteredUnverifiedSummary {
    excluded.sort_by(|a, b| {
        category_rank(&a.category)
            .cmp(&category_rank(&b.category))
            .then_with(|| b.coverage_counts.full.cmp(&a.coverage_counts.full))
            .then_with(|| (&a.name, &a.id, &a.scope).cmp(&(&b.name, &b.id, &b.scope)))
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
