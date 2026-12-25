pub mod anoint;
pub mod attrs;
pub mod greedy;
pub mod sensitivity;
mod sensitivity_probes;
pub mod supports;
pub mod what_if;
pub mod what_if_patch;
mod what_if_score;

mod allocation_order;
mod anoint_eval;
mod ascendancy;
mod attr_prune;
mod attr_prune_types;
mod attrs_delta;
mod attrs_types;
mod db_cache;
mod finalize;
mod gear_target;
mod gear_target_slot;
mod gear_target_types;
mod greedy_anchors;
pub(crate) mod greedy_fast;
mod greedy_frontier;
mod greedy_refine;
mod greedy_report;
mod greedy_search;
pub(crate) mod greedy_support;
mod headline;
pub(crate) mod helpers;
mod item_affixes;
mod item_affixes_match;
mod objective;
pub(crate) mod output_proj;
mod pipeline;
mod provenance;
mod provenance_build;
mod provenance_read;
mod provenance_why;
mod run_status;
mod services;
mod slot_priority;
mod solve;
mod staged_attrs;
mod staged_attrs_eval;
mod staged_audit;
mod stages;
mod supports_eval;
mod supports_meta;
mod tree_headline;
mod types;

pub use allocation_order::build_leveling_allocation_order;
pub use anoint::{AnointMetric, AnointOptions, apply_anoint_line_to_item_raw, propose_anoints};
pub use ascendancy::resolve_ascendancy_stage;
pub use attr_prune::prune_attribute_only_picks;
pub use attr_prune_types::{
    AttrPruneCandidate, AttrPruneConfig, AttrPruneScreen, AttrPruneVerdict,
};
pub use attrs::{AttributeSolverConfig, solve_attributes, solve_attributes_joint};
pub use db_cache::load_anointable_notables;
pub use gear_target_types::{GearPlan, GearTarget};
pub use greedy::{
    CandidateTargetKind, GreedyFillConfig, ObjectiveMetrics, boss_scoring_spec,
    enumerate_candidate_bundles, greedy_fill, measure_clear_primary_none_dps,
    score_candidate_bundles,
};
pub use helpers::write_buildspec_file;
pub use pipeline::{optimize_spec_with_supervisor, run_optimize};
pub use provenance::{AttributeBy, ReasonKind, RunAuditError, RunTool};
pub use provenance_read::{
    NodeReport, ProvenanceStatus, node_provenance_view, node_report, plan_why_map,
    read_pick_provenance,
};
pub use sensitivity::{
    ProbeCategory, ProbeSensitivityResult, SensitivityOptions, SensitivityProbe, SensitivityReport,
    SensitivitySortBy, default_sensitivity_probes, run_sensitivity_report,
};
pub use services::{
    run_sensitivity_service, run_supports_service, sensitivity_with_supervisor,
    supports_with_supervisor,
};
pub use solve::{run_solve_tree, solve_tree_with_supervisor};
pub use staged_audit::StagedAudit;
pub use supports::{
    SupportRankMetric, SupportRankOptions, compatible_supports_for_group,
    does_type_expression_match, rank_supports,
};
pub use tree_headline::{OptimizeHeadlineReport, SolveTreeHeadlineReport};
pub use types::{
    AscendancyMode, AscendancyStageOptions, OptimizeOptions, OptimizeReport,
    SensitivityServiceReport, ServiceInput, SolveTreeOptions, SolveTreeReport, StageEvalEnv,
    SupportsServiceReport, TreeSearchOptions,
};
pub use what_if::{
    WhatIfOptions, WhatIfReport, WhatIfRow, run_what_if_service, what_if_with_supervisor,
};
pub use what_if_patch::{AttrChoice, NodeAdd, NodePatch};
