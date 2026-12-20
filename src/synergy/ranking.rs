use std::collections::{HashMap, HashSet};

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
        let counter = if is_full {
            &mut verified_taken
        } else {
            &mut unverified_taken
        };
        let limit = if is_full {
            max_verified
        } else {
            max_unverified
        };
        if *counter >= limit || !seen_dedup.insert(&c.dedup_key) {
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

fn fill_diverse_bucket<T: Copy>(
    items: impl IntoIterator<Item = T>,
    limit: usize,
    selected: &mut Vec<T>,
    try_take: &mut impl FnMut(T) -> bool,
) {
    let mut deferred = Vec::new();
    for item in items {
        if selected.len() >= limit {
            return;
        }
        if try_take(item) {
            selected.push(item);
        } else {
            deferred.push(item);
        }
    }
    for item in deferred {
        if selected.len() >= limit {
            break;
        }
        selected.push(item);
    }
}

fn select_verified_first_diverse<T: Copy>(
    len: usize,
    split: usize,
    limit: usize,
    item_at: impl Fn(usize) -> T,
    mut try_take: impl FnMut(T) -> bool,
) -> Vec<T> {
    if limit == 0 || len == 0 {
        return Vec::new();
    }
    let mut selected = Vec::with_capacity(limit.min(len));
    fill_diverse_bucket(
        (0..split).map(&item_at),
        limit,
        &mut selected,
        &mut try_take,
    );
    fill_diverse_bucket(
        (split..len).map(&item_at),
        limit,
        &mut selected,
        &mut try_take,
    );
    selected
}

/// Selects up to `limit` scored pairs while preserving verified-first ordering and preventing any
/// single entity from dominating the top results.
pub(super) fn select_diverse_scored(
    sorted_pairs: &[ScoredPair],
    limit: usize,
    max_per_entity: usize,
) -> Vec<ScoredPair> {
    let split = sorted_pairs.partition_point(|p| p.verified);
    let mut entity_counts: HashMap<usize, usize> = HashMap::new();
    select_verified_first_diverse(
        sorted_pairs.len(),
        split,
        limit,
        |i| sorted_pairs[i],
        |pair| {
            let ec = entity_counts.get(&pair.en_idx).copied().unwrap_or(0);
            let pc = entity_counts.get(&pair.py_idx).copied().unwrap_or(0);
            if ec < max_per_entity && pc < max_per_entity {
                *entity_counts.entry(pair.en_idx).or_insert(0) += 1;
                *entity_counts.entry(pair.py_idx).or_insert(0) += 1;
                true
            } else {
                false
            }
        },
    )
}

/// Selects up to `limit` pairs across multiple mechanics so the default overview stays diverse
/// while strictly keeping verified pairs ahead of unverified pairs.
pub(super) fn select_cross_mechanic_pairs(
    sorted_pairs: Vec<SynergyPair>,
    limit: usize,
) -> Vec<SynergyPair> {
    const MAX_PER_ENTITY: usize = 2;
    let split = sorted_pairs.partition_point(|p| p.verified);
    let max_per_mechanic = (limit / 6).clamp(2, 4);
    let selected_indices = {
        let mut mech_counts: HashMap<&str, usize> = HashMap::new();
        let mut entity_counts: HashMap<(&str, &str, &str), usize> = HashMap::new();
        select_verified_first_diverse(
            sorted_pairs.len(),
            split,
            limit,
            |i| i,
            |idx| {
                let pair = &sorted_pairs[idx];
                let ek = entity_sort_key(&pair.enabler);
                let pk = entity_sort_key(&pair.payoff);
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
                    true
                } else {
                    false
                }
            },
        )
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
