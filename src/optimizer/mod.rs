pub mod anoint;
pub mod attrs;
pub mod greedy;
pub mod sensitivity;
mod sensitivity_probes;
pub mod supports;

mod allocation_order;
mod anoint_eval;
mod ascendancy;
mod attrs_delta;
mod attrs_types;
mod db_cache;
mod finalize;
mod greedy_anchors;
mod greedy_fast;
mod greedy_frontier;
mod greedy_refine;
mod greedy_search;
mod greedy_support;
mod helpers;
mod objective;
pub(crate) mod output_proj;
mod pipeline;
mod services;
mod slot_priority;
mod solve;
mod stages;
mod supports_eval;
mod supports_meta;
mod types;

pub use allocation_order::build_leveling_allocation_order;
pub use anoint::{
    AnointCandidate, AnointMetric, AnointOptions, AnointRecommendation, AnointReport,
    AnointTierCVerification, apply_anoint_line_to_item_raw, load_anointable_notables,
    propose_anoints,
};
pub use ascendancy::resolve_ascendancy_stage;
pub use attrs::{
    AttributeDeficitSnapshot, AttributeSolverConfig, AttributeSolverResult,
    JointAttributeSolveResult, WeaponSetAttrState, solve_attributes, solve_attributes_joint,
};
pub use greedy::{
    CandidateTargetKind, GreedyFillConfig, GreedyFillResult, GreedyStepRecord, ObjectiveMetrics,
    PathBundle, ScoredBundle, boss_scoring_spec, enumerate_candidate_bundles,
    find_clear_primary_group, greedy_fill, measure_clear_primary_none_dps, score_candidate_bundles,
};
pub use helpers::write_buildspec_file;
pub use pipeline::{optimize_spec_with_supervisor, run_optimize};
pub use sensitivity::{
    ProbeCategory, ProbeSensitivityResult, RankedStatWeight, SensitivityOptions, SensitivityProbe,
    SensitivityReport, SensitivitySortBy, default_sensitivity_probes, run_sensitivity_report,
};
pub use services::{
    run_sensitivity_service, run_supports_service, sensitivity_with_supervisor,
    supports_with_supervisor,
};
pub use slot_priority::{SlotAffixPriority, SlotStatPriority};
pub use solve::{run_solve_tree, solve_tree_with_supervisor};
pub use supports::{
    CompatibleSupportsScan, SupportCandidate, SupportEvaluation, SupportRankMetric,
    SupportRankOptions, SupportRankReport, can_support_skill_types, compatible_supports_for_group,
    does_type_expression_match, is_conditional_support_text, rank_supports,
};
pub use types::{
    AscendancyMode, AscendancyStageOptions, AscendancyStageReport, BundleScoreEnv,
    ObjectiveComparison, OptimizeOptions, OptimizeReport, PipelineTimingsMs,
    SensitivityServiceReport, ServiceInput, SolveTreeOptions, SolveTreeReport, StageEvalEnv,
    SupportsServiceReport,
};
