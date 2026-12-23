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
mod greedy_fast;
mod greedy_frontier;
mod greedy_refine;
mod greedy_report;
mod greedy_search;
pub(crate) mod greedy_support;
mod headline;
mod helpers;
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
pub use anoint::{
    AnointCandidate, AnointMetric, AnointOptions, AnointRecommendation, AnointReport,
    AnointTierCVerification, apply_anoint_line_to_item_raw, load_anointable_notables,
    propose_anoints,
};
pub use ascendancy::resolve_ascendancy_stage;
pub use attr_prune::{attribute_pick_candidates, prune_attribute_only_picks};
pub use attr_prune_types::{
    AttrPruneCandidate, AttrPruneConfig, AttrPruneOutcome, AttrPruneReport, AttrPruneScreen,
    AttrPruneScreened, AttrPruneTrial, AttrPruneVerdict, MAX_ATTR_PRUNE_TRIALS,
};
pub use attrs::{
    AttributeDeficitSnapshot, AttributeSolverConfig, AttributeSolverResult,
    JointAttributeSolveResult, WeaponSetAttrState, kept_required_attribute_nodes, solve_attributes,
    solve_attributes_joint,
};
pub use gear_target_types::{
    GearGain, GearGoal, GearPickup, GearPlan, GearTarget, GearTargetAffix, GearTargetBase,
};
pub use greedy::{
    CandidateTargetKind, GreedyFillConfig, ObjectiveMetrics, PathBundle, ScoredBundle,
    boss_scoring_spec, enumerate_candidate_bundles, find_clear_primary_group, greedy_fill,
    measure_clear_primary_none_dps, score_candidate_bundles,
};
pub use greedy_report::{GreedyFillResult, GreedyStepRecord};
pub use headline::{
    HEADLINE_STAT_WEIGHTS, HEADLINE_SUPPORT_ROWS, SensitivityBaseline, SensitivityHeadlineReport,
    SlotNote, SupportHeadlineRow, SupportsBaseline, SupportsHeadlineReport,
};
pub use helpers::write_buildspec_file;
pub use pipeline::{optimize_spec_with_supervisor, run_optimize};
pub use provenance::{
    AnointPick, AttributeBy, DroppedPick, NodeReason, POE2LAB_GIT_REV, PROVENANCE_SCHEMA,
    PerPointGains, PickProvenance, ProvenanceRun, ReasonKind, RunAudit, RunAuditError, RunOptions,
    RunTool, WsMove,
};
pub use provenance_read::{
    NodeProvenanceView, NodeReport, ProvenanceStatus, RunSummary, node_provenance_view,
    node_report, plan_why_map, provenance_path_for, read_pick_provenance, write_pick_provenance,
};
pub use sensitivity::{
    ProbeCategory, ProbeSensitivityResult, RankedStatWeight, SensitivityOptions, SensitivityProbe,
    SensitivityReport, SensitivitySortBy, default_sensitivity_probes, run_sensitivity_report,
};
pub use services::{
    run_sensitivity_service, run_supports_service, sensitivity_with_supervisor,
    supports_with_supervisor,
};
pub use slot_priority::{
    AffixAction, NextUpgrade, ReplacedAffix, SlotAffixPriority, SlotStatPriority,
};
pub use solve::{run_solve_tree, solve_tree_with_supervisor};
pub use staged_attrs::StagedAttributeFlip;
pub use staged_audit::StagedAudit;
pub use supports::{
    CompatibleSupportsScan, SupportCandidate, SupportEvaluation, SupportRankMetric,
    SupportRankOptions, SupportRankReport, can_support_skill_types, compatible_supports_for_group,
    does_type_expression_match, is_conditional_support_text, rank_supports,
};
pub use tree_headline::{
    AnointHeadline, AnointHeadlineRow, NodeKindCounts, ObjectiveHeadline, OptimizeHeadlineReport,
    PickHeadline, SolveTreeHeadlineReport, WeaponSetSplitHeadline,
};
pub use types::{
    AscendancyMode, AscendancyStageOptions, AscendancyStageReport, BundleScoreEnv,
    ObjectiveComparison, OptimizeOptions, OptimizeReport, PipelineTimingsMs,
    SensitivityServiceReport, ServiceInput, SolveTreeOptions, SolveTreeReport, StageEvalEnv,
    SupportsServiceReport,
};
pub use what_if::{
    WhatIfBase, WhatIfOptions, WhatIfReport, WhatIfRow, WhatIfTimings, run_what_if_service,
    what_if_with_supervisor,
};
pub use what_if_patch::{AttrChoice, NodeAdd, NodePatch, PreparedPatch, prepare_patch};
