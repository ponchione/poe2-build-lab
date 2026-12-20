use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::db::{CoverageRow, CoverageStatusCounts};

/// Aggregate PoB2 model-coverage classification for an entity or variant.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CoverageOverallStatus {
    /// Every recorded stat line parsed fully (`full > 0 && partial == 0 && none == 0`).
    Full,
    /// Mix of parsed/partial/unparsed lines, or at least one partially parsed line.
    Partial,
    /// Zero lines parsed (`none > 0 && full == 0 && partial == 0`).
    None,
    /// Entity has no recorded stat lines in the `coverage` table.
    NoLines,
}

impl CoverageOverallStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Partial => "partial",
            Self::None => "none",
            Self::NoLines => "no_lines",
        }
    }
}

/// Single line of PoB2 parse coverage recorded in `data/poe2.db`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoverageLine {
    pub line: String,
    pub status: String,
}

impl From<CoverageRow> for CoverageLine {
    fn from(row: CoverageRow) -> Self {
        Self {
            line: row.line,
            status: row.status,
        }
    }
}

impl std::ops::AddAssign<&CoverageStatusCounts> for CoverageStatusCounts {
    fn add_assign(&mut self, other: &CoverageStatusCounts) {
        self.full += other.full;
        self.partial += other.partial;
        self.none += other.none;
    }
}

impl CoverageStatusCounts {
    pub fn overall_status(&self) -> CoverageOverallStatus {
        if self.total() == 0 {
            CoverageOverallStatus::NoLines
        } else if self.partial == 0 && self.none == 0 {
            CoverageOverallStatus::Full
        } else if self.full == 0 && self.partial == 0 {
            CoverageOverallStatus::None
        } else {
            CoverageOverallStatus::Partial
        }
    }
}

/// Computes overall coverage status and per-status counts from coverage rows.
pub fn summarize_coverage(rows: &[CoverageRow]) -> (CoverageOverallStatus, CoverageStatusCounts) {
    let mut counts = CoverageStatusCounts::default();
    for row in rows {
        match row.status.as_str() {
            "full" => counts.full += 1,
            "partial" => counts.partial += 1,
            "none" => counts.none += 1,
            _ => {}
        }
    }
    (counts.overall_status(), counts)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryOptions {
    pub kind: Option<String>,
    pub scope: Option<String>,
    pub limit: usize,
}

impl Default for QueryOptions {
    fn default() -> Self {
        Self {
            kind: None,
            scope: None,
            limit: 20,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryResponse {
    pub query: String,
    pub fts_expr: String,
    pub kind: Option<String>,
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    pub limit: usize,
    pub total_returned: usize,
    pub hits: Vec<QueryHit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryHit {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub scope: String,
    pub score: f64,
    pub tags: Vec<String>,
    pub stats: Vec<String>,
    pub coverage_status: CoverageOverallStatus,
    pub coverage_counts: CoverageStatusCounts,
    pub coverage_lines: Vec<CoverageLine>,
    pub metadata: JsonValue,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedClassScope {
    pub requested: String,
    pub class_name: String,
    pub ascendancy_id: Option<String>,
    pub ascendancy_name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeFlags {
    pub is_notable: bool,
    pub is_keystone: bool,
    pub is_jewel_socket: bool,
    pub is_mastery: bool,
    pub is_generic_attribute: bool,
    pub is_blighted: bool,
    pub is_free: bool,
    pub is_multiple_choice: bool,
    pub is_multiple_choice_option: bool,
    pub is_multiple_choice_variant: bool,
    pub is_class_start: bool,
    pub is_ascendancy_start: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeCoverageFlags {
    pub unknown: bool,
    pub extra: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverrideBaseInfo {
    pub base_name: String,
    pub base_stats: Vec<String>,
    pub override_skill: Option<u32>,
    pub scope_kind: Option<String>,
    pub scope_class: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeOverrideSummary {
    pub scope: String,
    pub scope_kind: Option<String>,
    pub name: String,
    pub stats: Vec<String>,
    pub override_skill: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeNeighbor {
    pub node_id: u32,
    pub name: String,
    pub passive_kind: String,
    pub scope: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UnlockRequirementNode {
    pub id: u32,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UnlockConstraintInfo {
    pub ascendancy: Option<String>,
    pub required_nodes: Vec<UnlockRequirementNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeVariantInfo {
    pub effect_id: u32,
    pub granted_skill_name: Option<String>,
    pub stats: Vec<String>,
    pub coverage_status: CoverageOverallStatus,
    pub coverage_counts: CoverageStatusCounts,
    pub coverage_lines: Vec<CoverageLine>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeMatchRef {
    pub node_id: u32,
    pub name: String,
    pub scope: String,
    pub passive_kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeInspection {
    pub node_id: u32,
    pub ggg_id: String,
    pub name: String,
    pub passive_kind: String,
    pub requested_class: Option<String>,
    pub resolved_class: Option<ResolvedClassScope>,
    pub resolved_scope: String,
    pub override_applied: bool,
    pub base_node: Option<OverrideBaseInfo>,
    pub available_overrides: Vec<NodeOverrideSummary>,
    pub ascendancy_id: Option<String>,
    pub ascendancy_name: Option<String>,
    pub ascendancy_class: Option<String>,
    pub flags: NodeFlags,
    pub stats: Vec<String>,
    pub raw_stats: Vec<String>,
    pub granted_passive_points: Option<i64>,
    pub passive_points_granted: Option<i64>,
    pub weapon_passive_points_granted: Option<i64>,
    pub multiple_choice_parent: Option<u32>,
    pub neighbors: Vec<NodeNeighbor>,
    pub unlock_constraint: Option<UnlockConstraintInfo>,
    pub anoint_recipe: Vec<String>,
    pub variants: Vec<NodeVariantInfo>,
    pub coverage_status: CoverageOverallStatus,
    pub coverage_flags: NodeCoverageFlags,
    pub coverage_counts: CoverageStatusCounts,
    pub coverage_lines: Vec<CoverageLine>,
    pub other_matches: Vec<NodeMatchRef>,
}
