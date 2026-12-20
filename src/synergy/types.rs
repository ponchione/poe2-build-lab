use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::db::{CoverageOverallStatus, CoverageStatusCounts};
use crate::pob::headline::ReportDetail;

use super::conflicts::UniqueEquipSlot;
use super::extract::ActiveSkillEffectTypes;
use super::ranking::EntityDedupKey;

/// Options controlling `poe2lab synergy` (§6.11).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SynergyOptions {
    /// Optional mechanic term or saved query ID (e.g. `"bleed"`, `"armour-break"`, `"frenzy charge"`).
    /// When `None`, runs all saved SQLite/FTS5 queries and surfaces top cross-mechanic synergies.
    pub mechanic: Option<String>,
    /// Include entities with `partial`, `none`, or `no_lines` PoB2 coverage (default: `false`).
    pub include_unverified: bool,
    /// Maximum number of ranked enabler↔payoff pairs returned (default: `20`).
    pub limit: usize,
}

impl Default for SynergyOptions {
    fn default() -> Self {
        Self {
            mechanic: None,
            include_unverified: false,
            limit: 20,
        }
    }
}

/// Functional role of an entity with respect to a mechanic.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum SynergyRole {
    Enabler,
    Payoff,
    Both,
}

/// Concrete entity participating in a synergy pair.
///
/// `(kind, id, scope)` is always the exact primary key in `data/poe2.db`'s `entities` table.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SynergyEntity {
    pub kind: String,
    pub id: String,
    pub scope: String,
    pub category: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class_name: Option<String>,
    pub role: SynergyRole,
    pub coverage_status: CoverageOverallStatus,
    pub coverage_counts: CoverageStatusCounts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matched_lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub role_reasons: Vec<String>,
}

/// A paired enabler and payoff backed by shared tags and/or stat text in `data/poe2.db`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SynergyPair {
    pub rank: usize,
    pub mechanic: String,
    pub score: f64,
    pub verified: bool,
    pub enabler: SynergyEntity,
    pub payoff: SynergyEntity,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_terms: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_support_compatible: Option<bool>,
    pub rationale: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_warning: Option<String>,
}

/// Reference to an unverified entity transparently filtered out under default coverage mode.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExcludedEntityRef {
    pub kind: String,
    pub id: String,
    pub scope: String,
    pub category: String,
    pub name: String,
    pub coverage_status: CoverageOverallStatus,
    pub coverage_counts: CoverageStatusCounts,
}

/// Summary of entities excluded by the default full-coverage filter.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FilteredUnverifiedSummary {
    pub total_filtered: usize,
    pub partial_count: usize,
    pub none_count: usize,
    pub no_lines_count: usize,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub by_kind: BTreeMap<String, usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sample_excluded: Vec<ExcludedEntityRef>,
}

/// Per-mechanic summary counts produced by saved or custom synergy queries.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MechanicBreakdown {
    pub mechanic: String,
    pub label: String,
    pub fts_expr: String,
    pub matched_entities: usize,
    pub verified_entities: usize,
    pub filtered_unverified_entities: usize,
    pub enabler_count: usize,
    pub payoff_count: usize,
    pub pairs_found: usize,
}

/// Complete structured report returned by `poe2lab synergy` (§6.11).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SynergyReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mechanic_query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_saved_query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fts_expr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    pub include_unverified: bool,
    pub limit: usize,
    pub total_pairs_found: usize,
    pub total_returned: usize,
    pub verified_returned: usize,
    pub unverified_returned: usize,
    pub filtered_unverified: FilteredUnverifiedSummary,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mechanics: Vec<MechanicBreakdown>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enablers: Vec<SynergyEntity>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub payoffs: Vec<SynergyEntity>,
    pub pairs: Vec<SynergyPair>,
    pub available_saved_mechanics: Vec<String>,
}

/// Compact projection of [`SynergyReport`] returned by MCP `synergy` by default.
#[derive(Debug, Clone, Serialize)]
pub struct SynergyHeadlineReport {
    pub detail: ReportDetail,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mechanic_query: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_saved_query: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    pub include_unverified: bool,
    pub limit: usize,
    pub total_pairs_found: usize,
    pub total_returned: usize,
    pub pairs: Vec<SynergyPairHeadline>,
    pub filtered_unverified: usize,
    pub available_saved_mechanics: Vec<String>,
}

/// Compact ranked synergy pair retaining entity refs and rationale.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SynergyPairHeadline {
    pub rank: usize,
    pub mechanic: String,
    pub score: f64,
    pub verified: bool,
    pub enabler: SynergyEntityRef,
    pub payoff: SynergyEntityRef,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direct_support_compatible: Option<bool>,
    pub rationale: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage_warning: Option<String>,
}

/// Minimal entity identifier for a headline synergy pair.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SynergyEntityRef {
    pub kind: String,
    pub id: String,
    pub name: String,
}

impl SynergyReport {
    pub fn headline(&self) -> SynergyHeadlineReport {
        let pairs = self
            .pairs
            .iter()
            .map(|p| SynergyPairHeadline {
                rank: p.rank,
                mechanic: p.mechanic.clone(),
                score: p.score,
                verified: p.verified,
                enabler: SynergyEntityRef {
                    kind: p.enabler.kind.clone(),
                    id: p.enabler.id.clone(),
                    name: p.enabler.name.clone(),
                },
                payoff: SynergyEntityRef {
                    kind: p.payoff.kind.clone(),
                    id: p.payoff.id.clone(),
                    name: p.payoff.name.clone(),
                },
                direct_support_compatible: p.direct_support_compatible,
                rationale: p.rationale.clone(),
                coverage_warning: p.coverage_warning.clone(),
            })
            .collect();
        SynergyHeadlineReport {
            detail: ReportDetail::Headline,
            mechanic_query: self.mechanic_query.clone(),
            resolved_saved_query: self.resolved_saved_query.clone(),
            milestone: self.milestone.clone(),
            include_unverified: self.include_unverified,
            limit: self.limit,
            total_pairs_found: self.total_pairs_found,
            total_returned: self.total_returned,
            pairs,
            filtered_unverified: self.filtered_unverified.total_filtered,
            available_saved_mechanics: self.available_saved_mechanics.clone(),
        }
    }
}

pub(super) type CoverageMap =
    HashMap<String, HashMap<String, HashMap<String, CoverageStatusCounts>>>;

/// Preloaded mapping from override scope (e.g. `"Shadow"`, `"Witch3b"`) to overridden passive node IDs.
pub(super) type PassiveOverrideMap = HashMap<String, HashSet<String>>;

pub(super) struct MechanicEvaluation {
    pub(super) breakdown: MechanicBreakdown,
    pub(super) filtered_unverified: FilteredUnverifiedSummary,
    pub(super) all_excluded: Vec<ExcludedEntityRef>,
    pub(super) enablers: Vec<SynergyEntity>,
    pub(super) payoffs: Vec<SynergyEntity>,
    pub(super) pairs: Vec<SynergyPair>,
}

#[derive(Clone, Copy)]
pub(super) struct ScoredPair {
    pub(super) en_idx: usize,
    pub(super) py_idx: usize,
    pub(super) score: f64,
    pub(super) verified: bool,
    pub(super) direct_support_compatible: Option<bool>,
    pub(super) blocked_direct_support: bool,
    pub(super) shared_terms_mask: u64,
}

pub(super) struct CandidateRecord {
    pub(super) entity: SynergyEntity,
    pub(super) enabler_score: f64,
    pub(super) payoff_score: f64,
    pub(super) blocks_mechanic: bool,
    pub(super) dedup_key: EntityDedupKey,
    pub(super) unique_slot: Option<UniqueEquipSlot>,
    pub(super) active_effects: Vec<ActiveSkillEffectTypes>,
    pub(super) require_skill_types: Vec<String>,
    pub(super) exclude_skill_types: Vec<String>,
    pub(super) ignore_minion_types: bool,
    pub(super) significant_tags: BTreeSet<String>,
    pub(super) domain_terms_mask: u64,
}
