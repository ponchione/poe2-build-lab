pub mod graph;
pub mod legality;
pub mod steiner;
pub mod weapon_set;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::buildspec::{InputFormat, load_buildspec_input};
use crate::config::{UpstreamPins, WorkspacePaths};

pub use graph::{
    AscendancyTreeInfo, ClassTreeInfo, GraphStats, PassiveGraph, PassiveNode, SkillOverride,
    VariantEffect, VariantRequirement,
};
pub use legality::{
    EngineTreeGrants, PointBudgetSummary, TreeValidationReport, TreeViolation, ViolationCode,
    validate_tree,
};
pub use steiner::{
    SteinerBackbone, SteinerError, SteinerOptions, solve_kmb_steiner_subgraph,
    solve_steiner_backbone,
};
pub use weapon_set::{
    LeafBranchCandidate, WeaponSetMoveKind, WeaponSetSplitMove, WeaponSetSplitOptions,
    WeaponSetSplitReport, WsExpansionBundle, enumerate_set0_leaf_branches,
    enumerate_ws_expansion_bundles, optimize_weapon_set_split,
};

/// Top-level JSON report emitted by `poe2lab check-tree <spec> [--milestone M] --json`
/// and shared with the MCP `check_tree` tool (`docs/AUDIT.md` L3).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckTreeCliReport {
    pub input: String,
    pub input_format: InputFormat,
    pub upstream: UpstreamPins,
    pub engine_grants: EngineTreeGrants,
    #[serde(flatten)]
    pub report: TreeValidationReport,
}

/// Reusable tree legality check over any build input (TOML/JSON BuildSpec, PoB2 XML, or
/// PoB2 share code), loading milestone definitions from `profiles/milestones.toml` via
/// [`load_buildspec_input`] (`docs/AUDIT.md` M10, L3).
pub fn check_tree(
    paths: &WorkspacePaths,
    graph: &PassiveGraph,
    input: &str,
    milestone: Option<&str>,
    strict_ws_pool: bool,
) -> Result<CheckTreeCliReport> {
    let lock = paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);
    let loaded = load_buildspec_input(input, milestone, Some(paths))?;
    let engine_grants =
        EngineTreeGrants::infer_from_tree_with_strict(graph, &loaded.spec, strict_ws_pool);
    let report = validate_tree(
        graph,
        &loaded.spec,
        &loaded.milestone_context,
        &engine_grants,
    );
    Ok(CheckTreeCliReport {
        input: loaded.source,
        input_format: loaded.format,
        upstream,
        engine_grants,
        report,
    })
}
