use std::collections::{BTreeMap, BTreeSet, VecDeque};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml};
use crate::config::WorkspacePaths;
use crate::db::{IndexDb, default_db_path};
use crate::guardrails::pass5_resources::{SustainResource, spec_has_claimed_resource_sustain};
use crate::guardrails::types::is_chaos_inoculation;
use crate::guardrails::{
    GuardrailProfile, GuardrailsFile, MilestonesFile, OutputKeyRegistry, Pass4SurvivabilityReport,
    Pass5ResourcesReport, SurvivabilityFloors, active_weapon_sets_for_spec,
    primary_skill_group_for_ws, run_pass4_survivability, run_pass5_resources_with_db,
};
use crate::optimizer::greedy::{
    assign_deficit_attributes, default_attribute_for_class, delta_combined_or_minion_dps,
    eval_combined_or_minion_dps, set_generic_attribute_choice,
};
use crate::pob::{AttributeChoice, DeltaNodeAdd, DeltaOverride, DeltaResult, EvalOutput, PobSupervisor};
use crate::tree::{EngineTreeGrants, PassiveGraph, TreeValidationReport, validate_tree};

/// Options controlling the §6.10 step 5 weapon-set split pass.
#[derive(Debug, Clone)]
pub struct WeaponSetSplitOptions {
    /// Override guardrail profile (`balanced`, `relaxed`, `active`).
    pub profile: Option<String>,
    /// Override milestone (`act1`, `act3`, `act6`, `early-maps`, `endgame`).
    pub milestone: Option<String>,
    /// Enforce §6.4 Rule 3 `strict_ws_pool` check (default `false`, aligned with F4).
    pub strict_ws_pool: bool,
    /// Optional explicit weapon sets to optimize across (defaults to active sets in `spec`).
    pub target_weapon_sets: Vec<u8>,
    /// Maximum node count for a single Set 0 leaf branch or WS expansion path bundle.
    pub max_branch_size: usize,
    /// Maximum iterative split / expansion rounds.
    pub max_rounds: usize,
    /// Minimum aggregate combat-set percentage DPS gain required to accept a move.
    pub min_dps_gain_pct: f64,
    /// Keep `spec.tree.required` nodes anchored in Set 0 so they stay active on all weapon sets.
    pub protect_required_in_set0: bool,
    /// Allow allocating unallocated WS-specialized leaf branches into freed / spare WS budget.
    pub allow_ws_expansion: bool,
    /// Deterministic cap on unallocated expansion bundles evaluated per weapon set per round.
    pub max_expansion_candidates_per_set: usize,
    /// Maximum Set 0 leaf branches paired with counter-set expansions per round.
    pub max_paired_branches: usize,
}

impl Default for WeaponSetSplitOptions {
    fn default() -> Self {
        Self {
            profile: None,
            milestone: None,
            strict_ws_pool: false,
            target_weapon_sets: Vec::new(),
            max_branch_size: 6,
            max_rounds: 6,
            min_dps_gain_pct: 0.1,
            protect_required_in_set0: true,
            allow_ws_expansion: true,
            max_expansion_candidates_per_set: 32,
            max_paired_branches: 8,
        }
    }
}

/// A connected Set 0 leaf branch that can legally be moved to a target weapon set without
/// breaking Set 0 connectivity or any other weapon set's `CanPathThroughAllocMode` path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeafBranchCandidate {
    pub root_node_id: u32,
    pub node_ids: Vec<u32>,
    pub notable_names: Vec<String>,
}

/// An unallocated shortest-path leaf bundle attached to `Set 0 ∪ WS[target_ws]` targeting an
/// unallocated notable (or direct adjacent passive) for weapon-set specialization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WsExpansionBundle {
    pub target_node_id: u32,
    pub target_name: String,
    pub is_notable: bool,
    pub node_ids: Vec<u32>,
    pub generic_attribute_nodes: Vec<u32>,
}

/// Kind of weapon-set split move accepted during optimization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeaponSetMoveKind {
    /// Allocate a set-specific unallocated branch into spare/asymmetric weapon-set budget.
    ExpandWeaponSet,
    /// Move a Set 0 leaf branch into one weapon set when removing it from other sets improves DPS.
    MoveBranchToWeaponSet,
    /// Move a Set 0 leaf branch into WS `i` and spend freed budget on a specialized branch in WS `j`.
    SplitAndExpand,
    /// Move two disjoint Set 0 leaf branches into complementary weapon sets to free passive points.
    DualBranchSplit,
}

/// Detailed record of a single accepted, Tier-C-verified weapon-set split move.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeaponSetSplitMove {
    pub round: usize,
    pub kind: WeaponSetMoveKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_to_ws: Option<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved_nodes: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary_moved_to_ws: Option<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secondary_moved_nodes: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_to_ws: Option<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_nodes: Vec<u32>,
    pub ws_dps_before: BTreeMap<u8, f64>,
    pub ws_dps_after: BTreeMap<u8, f64>,
    pub net_dps_gain_pct: f64,
    pub swap_ehp_drop_pct_after: f64,
    pub swap_phys_max_hit_drop_pct_after: f64,
}

/// Result returned by [`optimize_weapon_set_split`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeaponSetSplitReport {
    pub applied: bool,
    pub profile: String,
    pub milestone: String,
    pub active_weapon_sets: Vec<u8>,
    pub combat_weapon_sets: Vec<u8>,
    pub spec: BuildSpec,
    pub tree_legality: TreeValidationReport,
    pub baseline_pass5: Pass5ResourcesReport,
    pub final_pass5: Pass5ResourcesReport,
    pub baseline_ws_dps: BTreeMap<u8, f64>,
    pub final_ws_dps: BTreeMap<u8, f64>,
    pub total_dps_gain_pct: f64,
    pub moves: Vec<WeaponSetSplitMove>,
    pub tier_c_verified: bool,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Compact verified metric snapshot for one weapon set (from either `EvalOutput` or `DeltaResult`).
#[derive(Debug, Clone)]
struct WsSnapshot {
    combined_dps: f64,
    total_ehp: f64,
    phys_max_hit: f64,
    fire_max_hit: f64,
    cold_max_hit: f64,
    light_max_hit: f64,
    chaos_max_hit: f64,
    fire_res: f64,
    cold_res: f64,
    light_res: f64,
    chaos_res: f64,
    fire_overcap: f64,
    cold_overcap: f64,
    light_overcap: f64,
    missing_fire: f64,
    missing_cold: f64,
    missing_light: f64,
    missing_chaos: f64,
    life: f64,
    energy_shield: f64,
    life_regen_recovery: f64,
    es_regen_recovery: f64,
    life_leech_rate: f64,
    es_leech_rate: f64,
    life_flask_recovery: f64,
    spirit_unreserved: f64,
    mana_unreserved: f64,
    str_val: f64,
    dex_val: f64,
    int_val: f64,
    req_str: f64,
    req_dex: f64,
    req_int: f64,
    mana_per_second_cost: f64,
    mana_regen_recovery: f64,
    mana_leech_rate: f64,
    life_per_second_cost: f64,
}

impl WsSnapshot {
    fn from_eval(keys: &OutputKeyRegistry, eval: &EvalOutput) -> Result<Self> {
        Ok(Self {
            combined_dps: eval_combined_or_minion_dps(keys, eval)?,
            total_ehp: keys.require_f64(eval, "TotalEHP")?,
            phys_max_hit: keys.require_f64(eval, "PhysicalMaximumHitTaken")?,
            fire_max_hit: keys.require_f64(eval, "FireMaximumHitTaken")?,
            cold_max_hit: keys.require_f64(eval, "ColdMaximumHitTaken")?,
            light_max_hit: keys.require_f64(eval, "LightningMaximumHitTaken")?,
            chaos_max_hit: keys.require_f64(eval, "ChaosMaximumHitTaken")?,
            fire_res: keys.require_f64(eval, "FireResist")?,
            cold_res: keys.require_f64(eval, "ColdResist")?,
            light_res: keys.require_f64(eval, "LightningResist")?,
            chaos_res: keys.require_f64(eval, "ChaosResist")?,
            fire_overcap: keys.require_f64(eval, "FireResistOverCap")?,
            cold_overcap: keys.require_f64(eval, "ColdResistOverCap")?,
            light_overcap: keys.require_f64(eval, "LightningResistOverCap")?,
            missing_fire: keys.require_f64(eval, "MissingFireResist")?,
            missing_cold: keys.require_f64(eval, "MissingColdResist")?,
            missing_light: keys.require_f64(eval, "MissingLightningResist")?,
            missing_chaos: keys.require_f64(eval, "MissingChaosResist")?,
            life: keys.require_f64(eval, "Life")?,
            energy_shield: keys.require_f64(eval, "EnergyShield")?,
            life_regen_recovery: keys.require_f64(eval, "LifeRegenRecovery")?,
            es_regen_recovery: keys.require_f64(eval, "EnergyShieldRegenRecovery")?,
            life_leech_rate: keys.optional_f64(eval, "LifeLeechRateTotal")?.unwrap_or(0.0),
            es_leech_rate: keys
                .optional_f64(eval, "EnergyShieldLeechRateTotal")?
                .unwrap_or(0.0),
            life_flask_recovery: keys.optional_f64(eval, "LifeFlaskRecovery")?.unwrap_or(0.0),
            spirit_unreserved: keys.require_f64(eval, "SpiritUnreserved")?,
            mana_unreserved: keys.require_f64(eval, "ManaUnreserved")?,
            str_val: keys.require_f64(eval, "Str")?,
            dex_val: keys.require_f64(eval, "Dex")?,
            int_val: keys.require_f64(eval, "Int")?,
            req_str: keys.require_f64_with_fallback(eval, "ReqStr", "ReqStrString")?,
            req_dex: keys.require_f64_with_fallback(eval, "ReqDex", "ReqDexString")?,
            req_int: keys.require_f64_with_fallback(eval, "ReqInt", "ReqIntString")?,
            mana_per_second_cost: keys.optional_f64(eval, "ManaPerSecondCost")?.unwrap_or(0.0),
            mana_regen_recovery: keys.require_f64(eval, "ManaRegenRecovery")?,
            mana_leech_rate: keys.optional_f64(eval, "ManaLeechRateTotal")?.unwrap_or(0.0),
            life_per_second_cost: keys.optional_f64(eval, "LifePerSecondCost")?.unwrap_or(0.0),
        })
    }

    fn from_delta(keys: &OutputKeyRegistry, delta: &DeltaResult) -> Result<Self> {
        Ok(Self {
            combined_dps: delta_combined_or_minion_dps(keys, delta)?,
            total_ehp: delta_require_f64(keys, delta, "TotalEHP")?,
            phys_max_hit: delta_require_f64(keys, delta, "PhysicalMaximumHitTaken")?,
            fire_max_hit: delta_require_f64(keys, delta, "FireMaximumHitTaken")?,
            cold_max_hit: delta_require_f64(keys, delta, "ColdMaximumHitTaken")?,
            light_max_hit: delta_require_f64(keys, delta, "LightningMaximumHitTaken")?,
            chaos_max_hit: delta_require_f64(keys, delta, "ChaosMaximumHitTaken")?,
            fire_res: delta_require_f64(keys, delta, "FireResist")?,
            cold_res: delta_require_f64(keys, delta, "ColdResist")?,
            light_res: delta_require_f64(keys, delta, "LightningResist")?,
            chaos_res: delta_require_f64(keys, delta, "ChaosResist")?,
            fire_overcap: delta_require_f64(keys, delta, "FireResistOverCap")?,
            cold_overcap: delta_require_f64(keys, delta, "ColdResistOverCap")?,
            light_overcap: delta_require_f64(keys, delta, "LightningResistOverCap")?,
            missing_fire: delta_require_f64(keys, delta, "MissingFireResist")?,
            missing_cold: delta_require_f64(keys, delta, "MissingColdResist")?,
            missing_light: delta_require_f64(keys, delta, "MissingLightningResist")?,
            missing_chaos: delta_require_f64(keys, delta, "MissingChaosResist")?,
            life: delta_require_f64(keys, delta, "Life")?,
            energy_shield: delta_require_f64(keys, delta, "EnergyShield")?,
            life_regen_recovery: delta_require_f64(keys, delta, "LifeRegenRecovery")?,
            es_regen_recovery: delta_require_f64(keys, delta, "EnergyShieldRegenRecovery")?,
            life_leech_rate: delta_optional_f64(keys, delta, "LifeLeechRateTotal")?.unwrap_or(0.0),
            es_leech_rate: delta_optional_f64(keys, delta, "EnergyShieldLeechRateTotal")?
                .unwrap_or(0.0),
            life_flask_recovery: delta_optional_f64(keys, delta, "LifeFlaskRecovery")?
                .unwrap_or(0.0),
            spirit_unreserved: delta_require_f64(keys, delta, "SpiritUnreserved")?,
            mana_unreserved: delta_require_f64(keys, delta, "ManaUnreserved")?,
            str_val: delta_require_f64(keys, delta, "Str")?,
            dex_val: delta_require_f64(keys, delta, "Dex")?,
            int_val: delta_require_f64(keys, delta, "Int")?,
            req_str: delta_require_f64_fallback(keys, delta, "ReqStr", "ReqStrString")?,
            req_dex: delta_require_f64_fallback(keys, delta, "ReqDex", "ReqDexString")?,
            req_int: delta_require_f64_fallback(keys, delta, "ReqInt", "ReqIntString")?,
            mana_per_second_cost: delta_optional_f64(keys, delta, "ManaPerSecondCost")?
                .unwrap_or(0.0),
            mana_regen_recovery: delta_require_f64(keys, delta, "ManaRegenRecovery")?,
            mana_leech_rate: delta_optional_f64(keys, delta, "ManaLeechRateTotal")?.unwrap_or(0.0),
            life_per_second_cost: delta_optional_f64(keys, delta, "LifePerSecondCost")?
                .unwrap_or(0.0),
        })
    }

    fn worst_elem_max_hit(&self) -> f64 {
        self.fire_max_hit.min(self.cold_max_hit).min(self.light_max_hit)
    }

    fn mana_recovery(&self) -> f64 {
        self.mana_regen_recovery + self.mana_leech_rate
    }

    fn mana_sustain_covered(&self, has_claimed_mana_sustain: bool) -> bool {
        self.mana_per_second_cost <= 1e-6
            || self.mana_recovery() + 1e-6 >= self.mana_per_second_cost
            || has_claimed_mana_sustain
    }

    fn mana_deficit(&self) -> f64 {
        (self.mana_per_second_cost - self.mana_recovery()).max(0.0)
    }

    fn life_recovery(&self) -> f64 {
        self.life_regen_recovery + self.life_leech_rate
    }

    fn is_ci(&self) -> bool {
        is_chaos_inoculation(
            self.life,
            self.chaos_max_hit,
            self.chaos_res,
            self.missing_chaos,
        )
    }

    fn life_sustain_covered(&self, has_claimed_life_sustain: bool) -> bool {
        let ci_life_cost_fatal = self.is_ci() && self.life_per_second_cost > 1e-6;
        !ci_life_cost_fatal
            && (self.life_per_second_cost <= 1e-6
                || self.life_recovery() + 1e-6 >= self.life_per_second_cost
                || has_claimed_life_sustain)
    }

    fn life_cost_deficit(&self) -> f64 {
        (self.life_per_second_cost - self.life_recovery()).max(0.0)
    }

    /// Pass 4 resist, max-hit, and recovery floor deficits matching `pass4_survivability.rs`
    /// so Stage 5 cannot drop resist caps or defensive floors on any active weapon set (C12).
    fn pass4_deficits(&self, floors: &SurvivabilityFloors) -> (f64, f64, f64) {
        let ci = self.is_ci();

        let mut resist_deficit = 0.0;
        for (res, missing, overcap) in [
            (self.fire_res, self.missing_fire, self.fire_overcap),
            (self.cold_res, self.missing_cold, self.cold_overcap),
            (self.light_res, self.missing_light, self.light_overcap),
        ] {
            if floors.elem_capped {
                if missing > 1e-6 {
                    resist_deficit += missing / 75.0;
                }
            } else if res + 1e-6 < floors.elem_resist_min {
                resist_deficit += (floors.elem_resist_min - res) / 75.0;
            }
            if floors.elem_overcap_min > 0.0 && overcap + 1e-6 < floors.elem_overcap_min {
                resist_deficit += (floors.elem_overcap_min - overcap) / 75.0;
            }
        }
        if !ci {
            if floors.chaos_capped_or_ci {
                if self.missing_chaos > 1e-6 {
                    resist_deficit += self.missing_chaos / 75.0;
                }
            } else if self.chaos_res + 1e-6 < floors.chaos_resist_min {
                resist_deficit += (floors.chaos_resist_min - self.chaos_res) / 75.0;
            }
        }

        let mut max_hit_deficit = 0.0;
        if floors.phys_max_hit > 0.0 && self.phys_max_hit + 1e-6 < floors.phys_max_hit {
            max_hit_deficit += (floors.phys_max_hit - self.phys_max_hit) / floors.phys_max_hit;
        }
        for elem_mh in [self.fire_max_hit, self.cold_max_hit, self.light_max_hit] {
            if floors.elem_max_hit > 0.0 && elem_mh + 1e-6 < floors.elem_max_hit {
                max_hit_deficit += (floors.elem_max_hit - elem_mh) / floors.elem_max_hit;
            }
        }
        if !ci
            && !self.chaos_max_hit.is_infinite()
            && floors.chaos_max_hit > 0.0
            && self.chaos_max_hit + 1e-6 < floors.chaos_max_hit
        {
            max_hit_deficit += (floors.chaos_max_hit - self.chaos_max_hit) / floors.chaos_max_hit;
        }

        let primary_pool = if ci {
            self.energy_shield
        } else {
            self.life + self.energy_shield
        };
        let net_regen = self.life_regen_recovery + self.es_regen_recovery;
        let leech_total = self.life_leech_rate + self.es_leech_rate;
        let total_recovery = net_regen + leech_total;
        let recovery_pct = if primary_pool > 0.0 {
            (total_recovery / primary_pool) * 100.0
        } else {
            0.0
        };
        let mut recovery_deficit = 0.0;
        if floors.require_net_positive_regen {
            if self.life_regen_recovery < -1e-6 {
                recovery_deficit += (-self.life_regen_recovery) / primary_pool.max(100.0);
            }
            if self.energy_shield > 0.0 && self.es_regen_recovery < -1e-6 {
                recovery_deficit += (-self.es_regen_recovery) / primary_pool.max(100.0);
            }
        }
        let has_continuous_regen = self.life_regen_recovery > 0.0
            || (self.energy_shield > 0.0 && self.es_regen_recovery > 0.0);
        let has_life_flask = !ci && self.life_flask_recovery > 0.0;
        if floors.require_recovery_plan
            && !has_continuous_regen
            && leech_total <= 0.0
            && !has_life_flask
        {
            recovery_deficit += 1.0;
        }
        if floors.min_recovery_pct_of_pool > 0.0
            && recovery_pct + 1e-6 < floors.min_recovery_pct_of_pool
        {
            recovery_deficit +=
                (floors.min_recovery_pct_of_pool - recovery_pct) / floors.min_recovery_pct_of_pool;
        }

        (resist_deficit, max_hit_deficit, recovery_deficit)
    }
}

#[derive(Debug, Clone, Copy)]
struct SwapCheckResult {
    safe: bool,
}

#[derive(Debug, Clone)]
enum CandidateMovePlan {
    Expand {
        target_ws: u8,
        bundle: WsExpansionBundle,
        chosen_attributes: BTreeMap<u32, AttributeChoice>,
        priority_score: f64,
    },
    PureMove {
        target_ws: u8,
        branch: LeafBranchCandidate,
        priority_score: f64,
    },
    PairedSplit {
        moved_to_ws: u8,
        branch: LeafBranchCandidate,
        added_to_ws: u8,
        bundle: WsExpansionBundle,
        chosen_attributes: BTreeMap<u32, AttributeChoice>,
        priority_score: f64,
    },
    DualSplit {
        ws_a: u8,
        branch_a: LeafBranchCandidate,
        ws_b: u8,
        branch_b: LeafBranchCandidate,
        priority_score: f64,
    },
}

impl CandidateMovePlan {
    fn priority_score(&self) -> f64 {
        match self {
            Self::Expand { priority_score, .. }
            | Self::PureMove { priority_score, .. }
            | Self::PairedSplit { priority_score, .. }
            | Self::DualSplit { priority_score, .. } => *priority_score,
        }
    }

    fn tie_break_key(&self) -> (u8, u8, Vec<u32>, u8, Vec<u32>) {
        match self {
            Self::Expand {
                target_ws, bundle, ..
            } => (0, *target_ws, bundle.node_ids.clone(), 0, Vec::new()),
            Self::PairedSplit {
                moved_to_ws,
                branch,
                added_to_ws,
                bundle,
                ..
            } => (
                1,
                *moved_to_ws,
                branch.node_ids.clone(),
                *added_to_ws,
                bundle.node_ids.clone(),
            ),
            Self::PureMove {
                target_ws, branch, ..
            } => (2, *target_ws, branch.node_ids.clone(), 0, Vec::new()),
            Self::DualSplit {
                ws_a,
                branch_a,
                ws_b,
                branch_b,
                ..
            } => (
                3,
                *ws_a,
                branch_a.node_ids.clone(),
                *ws_b,
                branch_b.node_ids.clone(),
            ),
        }
    }
}

/// Enumerates all legal Set 0 leaf branches (up to `max_branch_size` nodes) that can move into
/// `target_ws` (`1..=3`) without violating §6.4 Rules 1, 2, 6, or 7.
pub fn enumerate_set0_leaf_branches(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    grants: &EngineTreeGrants,
    target_ws: u8,
    max_branch_size: usize,
    protect_required: bool,
) -> Vec<LeafBranchCandidate> {
    if max_branch_size == 0 || !(1..=3).contains(&target_ws) {
        return Vec::new();
    }
    if target_ws == 3 && !grants.additional_weapon_set {
        return Vec::new();
    }
    let Some(class_info) = graph.class(&spec.character.class) else {
        return Vec::new();
    };
    let asc_opt = if spec.character.ascendancy.is_empty() {
        None
    } else {
        Some(spec.character.ascendancy.as_str())
    };

    let main_roots = collect_main_roots(graph, class_info.start_node_id, grants);

    let set0_main: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&nid| {
            graph
                .node(nid)
                .is_some_and(|n| n.ascendancy_id.is_none() && !n.is_start_node())
        })
        .collect();

    let ws_sets: [BTreeSet<u32>; 4] = [
        set0_main.clone(),
        spec.tree.weapon_set_1.iter().copied().collect(),
        spec.tree.weapon_set_2.iter().copied().collect(),
        spec.tree.weapon_set_3.iter().copied().collect(),
    ];

    let all_alloc: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .chain(spec.tree.weapon_set_1.iter())
        .chain(spec.tree.weapon_set_2.iter())
        .chain(spec.tree.weapon_set_3.iter())
        .copied()
        .collect();

    let required_set: BTreeSet<u32> = if protect_required {
        spec.tree.required.iter().copied().collect()
    } else {
        BTreeSet::new()
    };

    // Map node_id -> set of allocated nodes that depend on it via unlockConstraint / variant / MC.
    let mut external_dependents: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &nid in &all_alloc {
        if let Some(node) = graph.node(nid) {
            for &req in &node.unlock_constraint_nodes {
                external_dependents.entry(req).or_default().push(nid);
            }
            if let Some(vr) = node.variant_requirement {
                external_dependents
                    .entry(vr.parent_node_id)
                    .or_default()
                    .push(nid);
            }
            if let Some(parent) = node.multiple_choice_parent {
                external_dependents.entry(parent).or_default().push(nid);
            }
        }
    }

    let mut seen_branches: BTreeSet<Vec<u32>> = BTreeSet::new();
    let mut out: Vec<LeafBranchCandidate> = Vec::new();

    for &root_u in &set0_main {
        let Some(u_node) = graph.node(root_u) else {
            continue;
        };
        if u_node.is_global_only() {
            continue;
        }

        // Compute exact Set 0 cut-branch rooted at `root_u`: every Set 0 main node unreachable
        // from class start(s) once `root_u` is removed from Set 0.
        let reachable_without_u = bfs_reachable(graph, &main_roots, |nid| {
            nid != root_u && set0_main.contains(&nid)
        });
        let branch: Vec<u32> = set0_main
            .iter()
            .copied()
            .filter(|nid| !reachable_without_u.contains(nid))
            .collect();

        if branch.is_empty() || branch.len() > max_branch_size {
            continue;
        }
        if !seen_branches.insert(branch.clone()) {
            continue;
        }

        let branch_set: BTreeSet<u32> = branch.iter().copied().collect();

        // Check Rule 2 (no global-only nodes in branch) and protected required nodes.
        let mut valid_branch = true;
        for &nid in &branch {
            let Some(node) = graph.node(nid) else {
                valid_branch = false;
                break;
            };
            if node.is_global_only() || required_set.contains(&nid) {
                valid_branch = false;
                break;
            }
            // Do not move a node if another node outside this branch (and outside target_ws)
            // depends on it via unlockConstraint / variant / multiple-choice parent.
            if let Some(deps) = external_dependents.get(&nid)
                && deps
                    .iter()
                    .any(|dep| !branch_set.contains(dep) && !ws_sets[target_ws as usize].contains(dep))
            {
                valid_branch = false;
                break;
            }
        }
        if !valid_branch {
            continue;
        }

        // Rule 1 check for every OTHER weapon set k != target_ws:
        // all WS[k] nodes must remain reachable through (Set 0 \ branch) ∪ WS[k].
        for (k, ws_set) in ws_sets.iter().enumerate().skip(1) {
            if k == target_ws as usize || ws_set.is_empty() {
                continue;
            }
            let reachable_k = bfs_reachable(graph, &main_roots, |nid| {
                (set0_main.contains(&nid) && !branch_set.contains(&nid)) || ws_set.contains(&nid)
            });
            if !ws_set.iter().all(|nid| reachable_k.contains(nid)) {
                valid_branch = false;
                break;
            }
        }
        if !valid_branch {
            continue;
        }

        // Rule 1 check for target_ws: branch + existing WS[target_ws] must all be reachable
        // through (Set 0 \ branch) ∪ WS[target_ws] ∪ branch.
        let reachable_target = bfs_reachable(graph, &main_roots, |nid| {
            set0_main.contains(&nid) || ws_sets[target_ws as usize].contains(&nid)
        });
        if !branch.iter().all(|nid| reachable_target.contains(nid)) {
            continue;
        }

        let notable_names: Vec<String> = branch
            .iter()
            .filter_map(|&nid| {
                let resolved = graph.resolve_node(nid, Some(&class_info.name), asc_opt)?;
                if resolved.is_notable {
                    Some(resolved.name.clone())
                } else {
                    None
                }
            })
            .collect();

        out.push(LeafBranchCandidate {
            root_node_id: root_u,
            node_ids: branch,
            notable_names,
        });
    }

    out.sort_by(|a, b| {
        a.node_ids
            .len()
            .cmp(&b.node_ids.len())
            .then_with(|| a.node_ids.cmp(&b.node_ids))
    });
    out
}

/// Enumerates unallocated shortest-path leaf bundles attached to `(Set 0 \ excluded_set0) ∪ WS[target_ws]`
/// that can legally be allocated into `target_ws` within `max_bundle_size` points.
pub fn enumerate_ws_expansion_bundles(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    grants: &EngineTreeGrants,
    target_ws: u8,
    excluded_set0: &BTreeSet<u32>,
    max_bundle_size: usize,
    max_candidates: usize,
) -> Vec<WsExpansionBundle> {
    if max_candidates == 0 {
        return Vec::new();
    }
    let mut bundles = enumerate_all_ws_expansion_bundles(
        graph,
        spec,
        grants,
        target_ws,
        excluded_set0,
        max_bundle_size,
    );
    bundles.truncate(max_candidates);
    bundles
}

fn enumerate_all_ws_expansion_bundles(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    grants: &EngineTreeGrants,
    target_ws: u8,
    excluded_set0: &BTreeSet<u32>,
    max_bundle_size: usize,
) -> Vec<WsExpansionBundle> {
    if max_bundle_size == 0 || !(1..=3).contains(&target_ws) {
        return Vec::new();
    }
    if target_ws == 3 && !grants.additional_weapon_set {
        return Vec::new();
    }
    let Some(class_info) = graph.class(&spec.character.class) else {
        return Vec::new();
    };
    let asc_opt = if spec.character.ascendancy.is_empty() {
        None
    } else {
        Some(spec.character.ascendancy.as_str())
    };

    let main_roots = collect_main_roots(graph, class_info.start_node_id, grants);

    let set0_active: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|nid| !excluded_set0.contains(nid))
        .filter(|&nid| {
            graph
                .node(nid)
                .is_some_and(|n| n.ascendancy_id.is_none() && !n.is_start_node())
        })
        .collect();

    let target_ws_set: BTreeSet<u32> = match target_ws {
        1 => spec.tree.weapon_set_1.iter().copied().collect(),
        2 => spec.tree.weapon_set_2.iter().copied().collect(),
        3 => spec.tree.weapon_set_3.iter().copied().collect(),
        _ => BTreeSet::new(),
    };

    // Nodes already allocated anywhere in the spec (including excluded_set0 which are moving to
    // another WS in a paired split) cannot be allocated into target_ws!
    let mut occupied: BTreeSet<u32> = BTreeSet::new();
    occupied.extend(spec.tree.nodes.iter().copied());
    occupied.extend(spec.tree.weapon_set_1.iter().copied());
    occupied.extend(spec.tree.weapon_set_2.iter().copied());
    occupied.extend(spec.tree.weapon_set_3.iter().copied());
    occupied.extend(excluded_set0.iter().copied());

    // Effective anchors for WS[target_ws]: main_roots + active Set 0 + existing WS[target_ws].
    let mut anchors: BTreeSet<u32> = BTreeSet::new();
    anchors.extend(main_roots.iter().copied());
    anchors.extend(set0_active.iter().copied());
    anchors.extend(target_ws_set.iter().copied());

    // Nodes allocated on this WS for unlockConstraint checks.
    let mut available_for_constraints: BTreeSet<u32> = anchors.clone();
    // Ascendancy nodes in Set 0 are also active on all weapon sets.
    for &nid in &spec.tree.nodes {
        if graph.node(nid).is_some_and(|n| n.ascendancy_id.is_some()) {
            available_for_constraints.insert(nid);
        }
    }

    // Multi-source BFS up to depth `max_bundle_size` from `anchors`.
    let mut dist: BTreeMap<u32, usize> = BTreeMap::new();
    let mut parent: BTreeMap<u32, u32> = BTreeMap::new();
    let mut queue: VecDeque<u32> = VecDeque::new();

    for &anchor in &anchors {
        dist.insert(anchor, 0);
        queue.push_back(anchor);
    }

    while let Some(u) = queue.pop_front() {
        let d = dist[&u];
        if d >= max_bundle_size {
            continue;
        }
        for &v in graph.neighbors(u) {
            if dist.contains_key(&v) || occupied.contains(&v) {
                continue;
            }
            let Some(node) = graph.node(v) else {
                continue;
            };
            if !is_ws_allocatable_candidate(node, &available_for_constraints) {
                continue;
            }
            dist.insert(v, d + 1);
            parent.insert(v, u);
            queue.push_back(v);
        }
    }

    let mut bundles: Vec<WsExpansionBundle> = Vec::new();
    for (&target_id, &d) in &dist {
        if d == 0 {
            continue;
        }
        let Some(resolved) = graph.resolve_node(target_id, Some(&class_info.name), asc_opt) else {
            continue;
        };
        // Prioritize notables (any distance 1..=max_bundle_size) and direct distance-1 non-attribute
        // small passives so we discover rich weapon-set clusters cleanly.
        if !resolved.is_notable && (d > 1 || resolved.is_generic_attribute) {
            continue;
        }

        // Reconstruct path from target back to anchor.
        let mut path: Vec<u32> = Vec::with_capacity(d);
        let mut cur = target_id;
        while !anchors.contains(&cur) {
            path.push(cur);
            let Some(&p) = parent.get(&cur) else {
                path.clear();
                break;
            };
            cur = p;
        }
        if path.is_empty() || path.len() > max_bundle_size {
            continue;
        }
        path.sort_unstable();

        let generic_attribute_nodes: Vec<u32> = path
            .iter()
            .copied()
            .filter(|&nid| graph.node(nid).is_some_and(|n| n.is_generic_attribute))
            .collect();

        bundles.push(WsExpansionBundle {
            target_node_id: target_id,
            target_name: resolved.name.clone(),
            is_notable: resolved.is_notable,
            node_ids: path,
            generic_attribute_nodes,
        });
    }

    order_expansion_bundles_for_ws(&mut bundles, None);
    bundles
}

fn order_expansion_bundles_for_ws(
    bundles: &mut [WsExpansionBundle],
    deprioritized_targets: Option<&BTreeSet<u32>>,
) {
    // Deterministic priority: fresh candidates before previously zero/rejected targets,
    // then notables first, shorter paths first, lower node ID first.
    bundles.sort_by(|a, b| {
        let a_dep = deprioritized_targets.is_some_and(|s| s.contains(&a.target_node_id));
        let b_dep = deprioritized_targets.is_some_and(|s| s.contains(&b.target_node_id));
        a_dep
            .cmp(&b_dep)
            .then_with(|| b.is_notable.cmp(&a.is_notable))
            .then_with(|| a.node_ids.len().cmp(&b.node_ids.len()))
            .then_with(|| a.target_node_id.cmp(&b.target_node_id))
    });
}

fn is_ws_allocatable_candidate(
    node: &crate::tree::PassiveNode,
    available_for_constraints: &BTreeSet<u32>,
) -> bool {
    if node.is_global_only()
        || node.is_unallocatable()
        || node.is_blighted
        || node.is_multiple_choice_variant
        || node.is_multiple_choice_option
        || node.variant_requirement.is_some()
        || node.unlock_constraint_ascendancy.is_some()
    {
        return false;
    }
    node.unlock_constraint_nodes
        .iter()
        .all(|req| available_for_constraints.contains(req))
}

/// Evaluates moving Set 0 leaf branches into Weapon Set 1 / 2 (and WS 3 when unlocked) and
/// allocating weapon-set-specialized branches within the per-set cap `Q + C` and strict §6.4
/// connectivity rules, preserving Pass 5 swap EHP / PhysMaxHit / attribute / Spirit safety.
#[allow(clippy::too_many_arguments)]
pub fn optimize_weapon_set_split(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    graph: &PassiveGraph,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    guardrails: &GuardrailsFile,
    base_spec: &BuildSpec,
    opts: &WeaponSetSplitOptions,
) -> Result<WeaponSetSplitReport> {
    let effective_milestone = opts
        .milestone
        .as_deref()
        .or_else(|| {
            let m = base_spec.meta.milestone.trim();
            if m.is_empty() { None } else { Some(m) }
        })
        .unwrap_or(&milestones.default_milestone);
    let milestone_profile = milestones.get(effective_milestone)?;
    let milestone_ctx = milestone_profile.to_milestone_context();

    let effective_profile_name = opts
        .profile
        .as_deref()
        .or_else(|| {
            let p = base_spec.meta.profile.trim();
            if p.is_empty() { None } else { Some(p) }
        })
        .unwrap_or(&guardrails.default_profile);
    let profile = guardrails.get(effective_profile_name)?;
    let floors = profile.survivability_for_milestone(effective_milestone)?;
    let db_opt = IndexDb::open_readonly(&default_db_path(paths)).ok();

    // Precondition: validate input tree legality before touching PoB2.
    let initial_grants =
        EngineTreeGrants::infer_from_tree_with_strict(graph, base_spec, opts.strict_ws_pool);
    let initial_legality = validate_tree(graph, base_spec, &milestone_ctx, &initial_grants);
    if !initial_legality.legal {
        let codes: Vec<&str> = initial_legality
            .violations
            .iter()
            .map(|v| v.code.as_str())
            .collect();
        bail!(
            "cannot run weapon-set split on an illegal input tree (violations: {:?})",
            codes
        );
    }

    // Determine active & combat weapon sets.
    let mut active_sets = if opts.target_weapon_sets.is_empty() {
        active_weapon_sets_for_spec(base_spec)
    } else {
        let mut s: BTreeSet<u8> = opts.target_weapon_sets.iter().copied().collect();
        s.extend(active_weapon_sets_for_spec(base_spec));
        s.into_iter().collect()
    };
    active_sets.retain(|&ws| (1..=2).contains(&ws) || (ws == 3 && initial_grants.additional_weapon_set));
    if active_sets.is_empty() {
        active_sets.push(1);
    }

    let combat_sets = identify_combat_weapon_sets(base_spec, &active_sets);

    // Load baseline build via Tier C and evaluate every active weapon set.
    let TierCWeaponSetEval {
        snapshots: mut current_snapshots,
        pass5: baseline_pass5,
        pass4_passed: mut current_pass4_passed,
    } = evaluate_tier_c_weapon_sets(
        sup,
        graph,
        keys,
        profile,
        floors,
        db_opt.as_ref(),
        base_spec,
        &milestone_ctx,
        &active_sets,
    )
    .with_context(|| {
        format!(
            "failed baseline Tier C evaluation for weapon-set split (workspace {})",
            paths.root.display()
        )
    })?;

    let baseline_ws_dps: BTreeMap<u8, f64> = current_snapshots
        .iter()
        .map(|(&ws, snap)| (ws, snap.combined_dps))
        .collect();

    let mut notes: Vec<String> = Vec::new();
    if active_sets.len() < 2 {
        notes.push(
            "build uses only 1 active weapon set; skipped weapon-set split (no second set to specialize)"
                .to_string(),
        );
        return Ok(WeaponSetSplitReport {
            applied: false,
            profile: effective_profile_name.to_string(),
            milestone: effective_milestone.to_string(),
            active_weapon_sets: active_sets,
            combat_weapon_sets: combat_sets,
            spec: base_spec.clone(),
            tree_legality: initial_legality,
            baseline_pass5: baseline_pass5.clone(),
            final_pass5: baseline_pass5,
            baseline_ws_dps: baseline_ws_dps.clone(),
            final_ws_dps: baseline_ws_dps,
            total_dps_gain_pct: 0.0,
            moves: Vec::new(),
            tier_c_verified: true,
            notes,
        });
    }

    let has_claimed_mana_sustain = spec_has_claimed_resource_sustain(
        base_spec,
        profile,
        SustainResource::Mana,
        db_opt.as_ref(),
    )
    .unwrap_or(false);
    let has_claimed_life_sustain = spec_has_claimed_resource_sustain(
        base_spec,
        profile,
        SustainResource::Life,
        db_opt.as_ref(),
    )
    .unwrap_or(false);

    struct SplitCheckpoint {
        spec: BuildSpec,
        legality: TreeValidationReport,
        snapshots: BTreeMap<u8, WsSnapshot>,
        pass5: Pass5ResourcesReport,
        accepted_moves_len: usize,
    }

    let starting_total_points = initial_legality.budget.total_points_used;
    let mut current_spec = base_spec.clone();
    let mut current_legality = initial_legality;
    let mut current_pass5 = baseline_pass5.clone();
    let mut accepted_moves: Vec<WeaponSetSplitMove> = Vec::new();
    let mut checkpoint = SplitCheckpoint {
        spec: current_spec.clone(),
        legality: current_legality.clone(),
        snapshots: current_snapshots.clone(),
        pass5: current_pass5.clone(),
        accepted_moves_len: 0,
    };
    let mut deprioritized_expand_targets: BTreeMap<u8, BTreeSet<u32>> = BTreeMap::new();
    let mut tier_c_blocked_expand_targets: BTreeMap<u8, BTreeSet<u32>> = BTreeMap::new();
    let mut tier_c_retried_this_round = false;
    let mut consecutive_dual_splits_without_expand = 0usize;

    // Scale round budget beyond default 6 rounds when spare WS/cap points remain (H14),
    // while strictly honoring explicit small test round limits (`max_rounds < 6`).
    let effective_max_rounds = if opts.max_rounds >= 6 {
        opts.max_rounds.saturating_add(32)
    } else {
        opts.max_rounds
    };

    let mut round = 1usize;
    while round <= effective_max_rounds {
        if round > opts.max_rounds {
            let has_spare_ws_or_cap = combat_sets.iter().any(|&ws| {
                available_ws_points_for_set(&current_legality.budget, ws) > 0
                    || current_legality
                        .budget
                        .weapon_set_cap
                        .saturating_sub(ws_used_for_set(&current_legality.budget, ws))
                        > 0
            });
            if !has_spare_ws_or_cap {
                break;
            }
        }
        let grants =
            EngineTreeGrants::infer_from_tree_with_strict(graph, &current_spec, opts.strict_ws_pool);
        let budget = &current_legality.budget;
        let can_refill_later = opts.allow_ws_expansion
            && opts.max_expansion_candidates_per_set > 0
            && round < effective_max_rounds;
        let ws_groups: BTreeMap<u8, usize> = active_sets
            .iter()
            .map(|&ws| (ws, primary_skill_group_for_ws(&current_spec, ws)))
            .collect();

        let mut candidates: Vec<CandidateMovePlan> = Vec::new();

        // -------------------------------------------------------------------
        // 1. Free / spare WS expansion (uses asymmetric WS headroom or remaining budget)
        //    Pages deterministically in windows of `max_expansion_candidates_per_set`
        //    so zero-DPS / Pass-5-rejected notables never starve valid expansions.
        // -------------------------------------------------------------------
        if opts.allow_ws_expansion && opts.max_expansion_candidates_per_set > 0 {
            let empty_excl = BTreeSet::new();
            for &ws in &combat_sets {
                let avail = available_ws_points_for_set(budget, ws);
                if avail == 0 {
                    continue;
                }
                let max_len = avail.min(opts.max_branch_size);
                let deprioritized = deprioritized_expand_targets.entry(ws).or_default();
                let blocked = tier_c_blocked_expand_targets.get(&ws);
                let window_cands = scan_expansion_windows_for_ws(
                    sup,
                    graph,
                    keys,
                    &current_spec,
                    &grants,
                    ws,
                    ws_groups[&ws],
                    &empty_excl,
                    None,
                    &current_snapshots[&ws],
                    current_snapshots.clone(),
                    &current_snapshots,
                    &combat_sets,
                    max_len,
                    opts.max_expansion_candidates_per_set,
                    opts.min_dps_gain_pct,
                    has_claimed_mana_sustain,
                    has_claimed_life_sustain,
                    profile,
                    floors,
                    deprioritized,
                    blocked,
                    true,
                    |bundle, chosen_attributes, priority_score| CandidateMovePlan::Expand {
                        target_ws: ws,
                        bundle,
                        chosen_attributes,
                        priority_score,
                    },
                )
                .with_context(|| format!("WS{ws} expansion Tier A delta batch failed"))?;
                candidates.extend(window_cands);
            }
        }

        // -------------------------------------------------------------------
        // 2. Enumerate Set 0 movable leaf branches & batch-evaluate removing each on active sets
        // -------------------------------------------------------------------
        let mut branches_by_target: BTreeMap<u8, Vec<LeafBranchCandidate>> = BTreeMap::new();
        let mut unique_branches: Vec<Vec<u32>> = Vec::new();
        let mut unique_branch_idx: BTreeMap<Vec<u32>, usize> = BTreeMap::new();

        for &target_ws in &combat_sets {
            let ws_used = ws_used_for_set(budget, target_ws);
            let remaining_ws_cap = budget.weapon_set_cap.saturating_sub(ws_used) as usize;
            if remaining_ws_cap == 0 {
                continue;
            }
            let max_len = remaining_ws_cap.min(opts.max_branch_size);
            let branches = enumerate_set0_leaf_branches(
                graph,
                &current_spec,
                &grants,
                target_ws,
                max_len,
                opts.protect_required_in_set0,
            );
            for b in &branches {
                if !unique_branch_idx.contains_key(&b.node_ids) {
                    let idx = unique_branches.len();
                    unique_branch_idx.insert(b.node_ids.clone(), idx);
                    unique_branches.push(b.node_ids.clone());
                }
            }
            branches_by_target.insert(target_ws, branches);
        }

        // Evaluate `remove_nodes = branch` across every active weapon set in one Tier A batch.
        let mut remove_snaps: BTreeMap<(usize, u8), WsSnapshot> = BTreeMap::new();
        if !unique_branches.is_empty() {
            let mut batch_meta: Vec<(usize, u8)> = Vec::new();
            let mut overrides: Vec<DeltaOverride> = Vec::new();
            for (b_idx, branch_nodes) in unique_branches.iter().enumerate() {
                for &ws in &active_sets {
                    batch_meta.push((b_idx, ws));
                    overrides.push(DeltaOverride {
                        remove_nodes: Some(branch_nodes.clone()),
                        weapon_set: Some(ws),
                        main_socket_group: Some(ws_groups[&ws]),
                        use_full_dps: Some(false),
                        skip_ehp: Some(false),
                        ..Default::default()
                    });
                }
            }
            let results = sup
                .delta(&overrides)
                .context("Set 0 branch removal Tier A delta batch failed")?;
            for ((b_idx, ws), res) in batch_meta.into_iter().zip(results.iter()) {
                let snap = WsSnapshot::from_delta(keys, res)?;
                remove_snaps.insert((b_idx, ws), snap);
            }
        }

        // Classify Set 0 -> WS[target_ws] candidates:
        // (a) pure moves that already strictly gain DPS,
        // (b) clean specialization candidates (Pass-5-safe, tiny/zero loss on other sets) for
        //     paired counter-set expansion and dual-branch split.
        struct CleanBranch {
            target_ws: u8,
            branch: LeafBranchCandidate,
            b_idx: usize,
            other_dps_delta_pct: f64,
        }

        let mut clean_branches: Vec<CleanBranch> = Vec::new();

        for (&target_ws, branches) in &branches_by_target {
            for branch in branches {
                let b_idx = unique_branch_idx[&branch.node_ids];
                // Moving `branch` from Set 0 -> target_ws leaves target_ws unchanged and removes
                // `branch` from every other active set j != target_ws.
                let mut next_snaps = current_snapshots.clone();
                for &ws in &active_sets {
                    if ws != target_ws {
                        next_snaps.insert(ws, remove_snaps[&(b_idx, ws)].clone());
                    }
                }
                let swap_check = check_pass5_snapshots(
                    &next_snaps,
                    &current_snapshots,
                    has_claimed_mana_sustain,
                    has_claimed_life_sustain,
                    profile,
                    floors,
                );
                if !swap_check.safe {
                    continue;
                }

                let gain_pct =
                    combat_dps_gain_pct(&current_snapshots, &next_snaps, &combat_sets);
                if gain_pct >= opts.min_dps_gain_pct
                    && no_combat_set_regressed(&current_snapshots, &next_snaps, &combat_sets, 0.5)
                {
                    candidates.push(CandidateMovePlan::PureMove {
                        target_ws,
                        branch: branch.clone(),
                        priority_score: gain_pct / (branch.node_ids.len().max(1) as f64),
                    });
                }

                // Also retain as a clean specialization branch if removing it from other combat
                // sets loses at most 3.0% per set (e.g. Fire nodes removed from Cold WS2 lose 0%).
                if no_combat_set_regressed(&current_snapshots, &next_snaps, &combat_sets, 3.0) {
                    clean_branches.push(CleanBranch {
                        target_ws,
                        branch: branch.clone(),
                        b_idx,
                        other_dps_delta_pct: gain_pct,
                    });
                }
            }
        }

        // Deterministic ranking of clean Set 0 specialization branches: highest (least-negative)
        // other-set delta first, larger freed branch next, lower node IDs last.
        clean_branches.sort_by(|a, b| {
            b.other_dps_delta_pct
                .total_cmp(&a.other_dps_delta_pct)
                .then_with(|| b.branch.node_ids.len().cmp(&a.branch.node_ids.len()))
                .then_with(|| a.target_ws.cmp(&b.target_ws))
                .then_with(|| a.branch.node_ids.cmp(&b.branch.node_ids))
        });

        // -------------------------------------------------------------------
        // 3. Paired Split + Counter-Set Expansion:
        //    Move Set 0 branch B -> WS_i AND allocate specialized branch A -> WS_j
        //    using the freed weapon-set points at ZERO net total-point increase!
        // -------------------------------------------------------------------
        if opts.allow_ws_expansion
            && opts.max_expansion_candidates_per_set > 0
            && !clean_branches.is_empty()
        {
            let top_clean = &clean_branches[..clean_branches.len().min(opts.max_paired_branches)];

            for cb in top_clean {
                let moved_len = cb.branch.node_ids.len() as u32;
                let excluded_set0: BTreeSet<u32> = cb.branch.node_ids.iter().copied().collect();

                for &other_ws in &combat_sets {
                    if other_ws == cb.target_ws {
                        continue;
                    }
                    let avail_other =
                        available_ws_points_after_move(budget, cb.target_ws, moved_len, other_ws);
                    if avail_other == 0 {
                        continue;
                    }
                    let max_len = avail_other.min(opts.max_branch_size);
                    let mut base_snaps_for_check = current_snapshots.clone();
                    for &ws in &active_sets {
                        if ws != cb.target_ws && ws != other_ws {
                            base_snaps_for_check.insert(ws, remove_snaps[&(cb.b_idx, ws)].clone());
                        }
                    }
                    let post_rem_snap = &remove_snaps[&(cb.b_idx, other_ws)];
                    let deprioritized = deprioritized_expand_targets.entry(other_ws).or_default();
                    let window_cands = scan_expansion_windows_for_ws(
                        sup,
                        graph,
                        keys,
                        &current_spec,
                        &grants,
                        other_ws,
                        ws_groups[&other_ws],
                        &excluded_set0,
                        Some(&cb.branch.node_ids),
                        post_rem_snap,
                        base_snaps_for_check,
                        &current_snapshots,
                        &combat_sets,
                        max_len,
                        opts.max_expansion_candidates_per_set,
                        opts.min_dps_gain_pct,
                        has_claimed_mana_sustain,
                        has_claimed_life_sustain,
                        profile,
                        floors,
                        deprioritized,
                        None,
                        false,
                        |bundle, chosen_attributes, priority_score| CandidateMovePlan::PairedSplit {
                            moved_to_ws: cb.target_ws,
                            branch: cb.branch.clone(),
                            added_to_ws: other_ws,
                            bundle,
                            chosen_attributes,
                            priority_score,
                        },
                    )
                    .with_context(|| {
                        format!(
                            "paired split (Set0->WS{}, expand WS{}) Tier A delta batch failed",
                            cb.target_ws, other_ws
                        )
                    })?;
                    candidates.extend(window_cands);
                }
            }
        }

        // -------------------------------------------------------------------
        // 4. Dual Set 0 Split: disjoint zero-loss branches B_a -> WS_a and B_b -> WS_b
        //    (generalized to >= 2 active weapon sets including 3-WS Duelist, M14).
        //    Only proposed when subsequent rounds can expand into freed WS budget.
        // -------------------------------------------------------------------
        let all_combat_already_at_max_branch_headroom = current_legality.budget.total_points_used
            < starting_total_points
            && combat_sets
                .iter()
                .all(|&ws| available_ws_points_for_set(budget, ws) >= opts.max_branch_size);
        if candidates.is_empty()
            && can_refill_later
            && consecutive_dual_splits_without_expand < 2
            && !all_combat_already_at_max_branch_headroom
            && clean_branches.len() >= 2
            && active_sets.len() >= 2
        {
            let dual_pool = &clean_branches[..clean_branches.len().min(opts.max_paired_branches)];
            struct LegalDualPair<'a> {
                a: &'a CleanBranch,
                b: &'a CleanBranch,
                extra_sets: Vec<u8>,
            }
            let mut eligible_pairs: Vec<LegalDualPair<'_>> = Vec::new();
            for (i, a) in dual_pool.iter().enumerate() {
                if a.other_dps_delta_pct < -0.05 {
                    continue;
                }
                let set_a: BTreeSet<u32> = a.branch.node_ids.iter().copied().collect();
                for b in &dual_pool[(i + 1)..] {
                    if b.target_ws == a.target_ws || b.other_dps_delta_pct < -0.05 {
                        continue;
                    }
                    if b.branch.node_ids.iter().any(|nid| set_a.contains(nid)) {
                        continue;
                    }
                    let mut trial_spec = current_spec.clone();
                    move_nodes_set0_to_ws(&mut trial_spec, &a.branch.node_ids, a.target_ws);
                    move_nodes_set0_to_ws(&mut trial_spec, &b.branch.node_ids, b.target_ws);
                    let trial_grants = EngineTreeGrants::infer_from_tree_with_strict(
                        graph,
                        &trial_spec,
                        opts.strict_ws_pool,
                    );
                    let trial_legality =
                        validate_tree(graph, &trial_spec, &milestone_ctx, &trial_grants);
                    if !trial_legality.legal {
                        continue;
                    }
                    let has_expandable_combat_set = combat_sets.iter().any(|&ws| {
                        ws_used_for_set(&trial_legality.budget, ws)
                            < trial_legality.budget.weapon_set_cap
                    });
                    if !has_expandable_combat_set {
                        continue;
                    }
                    let extra_sets: Vec<u8> = active_sets
                        .iter()
                        .copied()
                        .filter(|&ws| ws != a.target_ws && ws != b.target_ws)
                        .collect();
                    eligible_pairs.push(LegalDualPair { a, b, extra_sets });
                }
            }

            if active_sets.len() == 2 {
                for pair in eligible_pairs {
                    let mut next_snaps = current_snapshots.clone();
                    next_snaps.insert(
                        pair.a.target_ws,
                        remove_snaps[&(pair.b.b_idx, pair.a.target_ws)].clone(),
                    );
                    next_snaps.insert(
                        pair.b.target_ws,
                        remove_snaps[&(pair.a.b_idx, pair.b.target_ws)].clone(),
                    );

                    let swap_check = check_pass5_snapshots(
                        &next_snaps,
                        &current_snapshots,
                        has_claimed_mana_sustain,
                        has_claimed_life_sustain,
                        profile,
                        floors,
                    );
                    if !swap_check.safe {
                        continue;
                    }
                    let gain_pct =
                        combat_dps_gain_pct(&current_snapshots, &next_snaps, &combat_sets);
                    if gain_pct >= -0.05 {
                        let freed = pair
                            .a
                            .branch
                            .node_ids
                            .len()
                            .min(pair.b.branch.node_ids.len())
                            as f64;
                        candidates.push(CandidateMovePlan::DualSplit {
                            ws_a: pair.a.target_ws,
                            branch_a: pair.a.branch.clone(),
                            ws_b: pair.b.target_ws,
                            branch_b: pair.b.branch.clone(),
                            priority_score: gain_pct + 0.01 * freed,
                        });
                    }
                }
            } else if !eligible_pairs.is_empty() {
                eligible_pairs.truncate(opts.max_paired_branches);
                let mut joint_overrides: Vec<DeltaOverride> = Vec::new();
                let mut joint_meta: Vec<(usize, u8)> = Vec::new();
                for (p_idx, pair) in eligible_pairs.iter().enumerate() {
                    let mut union_nodes: Vec<u32> = pair.a.branch.node_ids.clone();
                    union_nodes.extend(pair.b.branch.node_ids.iter().copied());
                    union_nodes.sort_unstable();
                    union_nodes.dedup();
                    for &extra_ws in &pair.extra_sets {
                        joint_meta.push((p_idx, extra_ws));
                        joint_overrides.push(DeltaOverride {
                            remove_nodes: Some(union_nodes.clone()),
                            weapon_set: Some(extra_ws),
                            main_socket_group: Some(ws_groups[&extra_ws]),
                            use_full_dps: Some(false),
                            skip_ehp: Some(false),
                            ..Default::default()
                        });
                    }
                }
                let joint_results = sup
                    .delta(&joint_overrides)
                    .context("multi-set DualSplit Tier A delta batch failed")?;
                let mut extra_snaps_by_pair: BTreeMap<(usize, u8), WsSnapshot> = BTreeMap::new();
                for ((p_idx, extra_ws), res) in joint_meta.into_iter().zip(joint_results.iter()) {
                    extra_snaps_by_pair.insert((p_idx, extra_ws), WsSnapshot::from_delta(keys, res)?);
                }

                for (p_idx, pair) in eligible_pairs.iter().enumerate() {
                    let mut next_snaps = current_snapshots.clone();
                    next_snaps.insert(
                        pair.a.target_ws,
                        remove_snaps[&(pair.b.b_idx, pair.a.target_ws)].clone(),
                    );
                    next_snaps.insert(
                        pair.b.target_ws,
                        remove_snaps[&(pair.a.b_idx, pair.b.target_ws)].clone(),
                    );
                    for &extra_ws in &pair.extra_sets {
                        if let Some(s) = extra_snaps_by_pair.get(&(p_idx, extra_ws)) {
                            next_snaps.insert(extra_ws, s.clone());
                        }
                    }

                    let swap_check = check_pass5_snapshots(
                        &next_snaps,
                        &current_snapshots,
                        has_claimed_mana_sustain,
                        has_claimed_life_sustain,
                        profile,
                        floors,
                    );
                    if !swap_check.safe {
                        continue;
                    }
                    let gain_pct =
                        combat_dps_gain_pct(&current_snapshots, &next_snaps, &combat_sets);
                    if gain_pct >= -0.05
                        && no_combat_set_regressed(&current_snapshots, &next_snaps, &combat_sets, 0.5)
                    {
                        let freed = pair
                            .a
                            .branch
                            .node_ids
                            .len()
                            .min(pair.b.branch.node_ids.len())
                            as f64;
                        candidates.push(CandidateMovePlan::DualSplit {
                            ws_a: pair.a.target_ws,
                            branch_a: pair.a.branch.clone(),
                            ws_b: pair.b.target_ws,
                            branch_b: pair.b.branch.clone(),
                            priority_score: gain_pct + 0.01 * freed,
                        });
                    }
                }
            }
        }

        if !can_refill_later {
            candidates.retain(|cand| {
                projected_total_points_after_plan(graph, budget, cand) >= starting_total_points
            });
        }

        if candidates.is_empty() {
            break;
        }

        // Deterministic sort: highest priority score first, deterministic structural tie-break.
        candidates.sort_by(|a, b| {
            b.priority_score()
                .total_cmp(&a.priority_score())
                .then_with(|| a.tie_break_key().cmp(&b.tie_break_key()))
        });

        // Try candidates in ranked order until one passes strict validate_tree + Tier C verification.
        let mut accepted_in_round = false;
        let mut tried_tier_c_expand_rejects: Vec<(u8, u32)> = Vec::new();
        for cand in candidates.into_iter().take(6) {
            let expand_key = match &cand {
                CandidateMovePlan::Expand {
                    target_ws, bundle, ..
                } => Some((*target_ws, bundle.target_node_id)),
                _ => None,
            };
            let mut trial_spec = current_spec.clone();
            let (moved_to_ws, moved_nodes, sec_ws, sec_nodes, added_to_ws, added_nodes) =
                match &cand {
                    CandidateMovePlan::Expand {
                        target_ws,
                        bundle,
                        chosen_attributes,
                        ..
                    } => {
                        add_bundle_to_ws(
                            &mut trial_spec,
                            graph,
                            *target_ws,
                            bundle,
                            chosen_attributes,
                            &current_snapshots[target_ws],
                        );
                        (
                            None,
                            Vec::new(),
                            None,
                            Vec::new(),
                            Some(*target_ws),
                            bundle.node_ids.clone(),
                        )
                    }
                    CandidateMovePlan::PureMove {
                        target_ws, branch, ..
                    } => {
                        move_nodes_set0_to_ws(&mut trial_spec, &branch.node_ids, *target_ws);
                        (
                            Some(*target_ws),
                            branch.node_ids.clone(),
                            None,
                            Vec::new(),
                            None,
                            Vec::new(),
                        )
                    }
                    CandidateMovePlan::PairedSplit {
                        moved_to_ws,
                        branch,
                        added_to_ws,
                        bundle,
                        chosen_attributes,
                        ..
                    } => {
                        move_nodes_set0_to_ws(&mut trial_spec, &branch.node_ids, *moved_to_ws);
                        add_bundle_to_ws(
                            &mut trial_spec,
                            graph,
                            *added_to_ws,
                            bundle,
                            chosen_attributes,
                            &current_snapshots[added_to_ws],
                        );
                        (
                            Some(*moved_to_ws),
                            branch.node_ids.clone(),
                            None,
                            Vec::new(),
                            Some(*added_to_ws),
                            bundle.node_ids.clone(),
                        )
                    }
                    CandidateMovePlan::DualSplit {
                        ws_a,
                        branch_a,
                        ws_b,
                        branch_b,
                        ..
                    } => {
                        move_nodes_set0_to_ws(&mut trial_spec, &branch_a.node_ids, *ws_a);
                        move_nodes_set0_to_ws(&mut trial_spec, &branch_b.node_ids, *ws_b);
                        (
                            Some(*ws_a),
                            branch_a.node_ids.clone(),
                            Some(*ws_b),
                            branch_b.node_ids.clone(),
                            None,
                            Vec::new(),
                        )
                    }
                };

            let trial_grants = EngineTreeGrants::infer_from_tree_with_strict(
                graph,
                &trial_spec,
                opts.strict_ws_pool,
            );
            let trial_legality = validate_tree(graph, &trial_spec, &milestone_ctx, &trial_grants);
            if !trial_legality.legal
                || (!can_refill_later
                    && trial_legality.budget.total_points_used < starting_total_points)
            {
                if let Some(ek) = expand_key {
                    tried_tier_c_expand_rejects.push(ek);
                }
                continue;
            }

            // Tier C re-verification (§6.2): load full XML and verify Pass 4 + Pass 5 safety across all active weapon sets.
            let tier_c_res = evaluate_tier_c_weapon_sets(
                sup,
                graph,
                keys,
                profile,
                floors,
                db_opt.as_ref(),
                &trial_spec,
                &milestone_ctx,
                &active_sets,
            );
            let Ok(TierCWeaponSetEval {
                snapshots: new_snaps,
                pass5: new_pass5,
                pass4_passed: new_pass4_passed,
            }) = tier_c_res
            else {
                // Reload current incumbent so worker stays synchronized.
                let _ = reload_spec_into_supervisor(sup, &current_spec, &milestone_ctx);
                if let Some(ek) = expand_key {
                    tried_tier_c_expand_rejects.push(ek);
                }
                continue;
            };

            let swap_check = check_pass5_snapshots(
                &new_snaps,
                &current_snapshots,
                has_claimed_mana_sustain,
                has_claimed_life_sustain,
                profile,
                floors,
            );
            let pass4_regressed = active_sets.iter().any(|ws| {
                current_pass4_passed.get(ws) == Some(&true)
                    && new_pass4_passed.get(ws) == Some(&false)
            });
            if !swap_check.safe || (current_pass5.passed && !new_pass5.passed) || pass4_regressed {
                let _ = reload_spec_into_supervisor(sup, &current_spec, &milestone_ctx);
                if let Some(ek) = expand_key {
                    tried_tier_c_expand_rejects.push(ek);
                }
                continue;
            }

            let actual_gain_pct =
                combat_dps_gain_pct(&current_snapshots, &new_snaps, &combat_sets);
            let is_dual = matches!(cand, CandidateMovePlan::DualSplit { .. });
            let gain_ok = if is_dual {
                actual_gain_pct >= -0.05
            } else {
                actual_gain_pct >= opts.min_dps_gain_pct
                    && no_combat_set_regressed(&current_snapshots, &new_snaps, &combat_sets, 0.5)
            };
            if !gain_ok {
                let _ = reload_spec_into_supervisor(sup, &current_spec, &milestone_ctx);
                if let Some(ek) = expand_key {
                    tried_tier_c_expand_rejects.push(ek);
                }
                continue;
            }

            let ws_dps_before: BTreeMap<u8, f64> = current_snapshots
                .iter()
                .map(|(&ws, s)| (ws, s.combined_dps))
                .collect();
            let ws_dps_after: BTreeMap<u8, f64> = new_snaps
                .iter()
                .map(|(&ws, s)| (ws, s.combined_dps))
                .collect();

            let kind = match cand {
                CandidateMovePlan::Expand { .. } => WeaponSetMoveKind::ExpandWeaponSet,
                CandidateMovePlan::PureMove { .. } => WeaponSetMoveKind::MoveBranchToWeaponSet,
                CandidateMovePlan::PairedSplit { .. } => WeaponSetMoveKind::SplitAndExpand,
                CandidateMovePlan::DualSplit { .. } => WeaponSetMoveKind::DualBranchSplit,
            };

            accepted_moves.push(WeaponSetSplitMove {
                round,
                kind,
                moved_to_ws,
                moved_nodes,
                secondary_moved_to_ws: sec_ws,
                secondary_moved_nodes: sec_nodes,
                added_to_ws,
                added_nodes,
                ws_dps_before,
                ws_dps_after,
                net_dps_gain_pct: round_metric(actual_gain_pct),
                swap_ehp_drop_pct_after: round_metric(new_pass5.max_ehp_swap_drop_pct),
                swap_phys_max_hit_drop_pct_after: round_metric(
                    new_pass5.max_phys_max_hit_swap_drop_pct,
                ),
            });

            current_spec = trial_spec;
            current_legality = trial_legality;
            current_snapshots = new_snaps;
            current_pass5 = new_pass5;
            current_pass4_passed = new_pass4_passed;
            accepted_in_round = true;

            match kind {
                WeaponSetMoveKind::ExpandWeaponSet | WeaponSetMoveKind::SplitAndExpand => {
                    consecutive_dual_splits_without_expand = 0;
                }
                WeaponSetMoveKind::DualBranchSplit => {
                    consecutive_dual_splits_without_expand += 1;
                }
                WeaponSetMoveKind::MoveBranchToWeaponSet => {}
            }

            let total_ok_vs_start =
                current_legality.budget.total_points_used >= starting_total_points;
            let dps_vs_ckpt =
                combat_dps_gain_pct(&checkpoint.snapshots, &current_snapshots, &combat_sets);
            let no_shed_vs_ckpt = current_legality.budget.total_points_used
                >= checkpoint.legality.budget.total_points_used;
            if total_ok_vs_start && ((no_shed_vs_ckpt && dps_vs_ckpt >= -1e-6) || dps_vs_ckpt > 0.0)
            {
                checkpoint = SplitCheckpoint {
                    spec: current_spec.clone(),
                    legality: current_legality.clone(),
                    snapshots: current_snapshots.clone(),
                    pass5: current_pass5.clone(),
                    accepted_moves_len: accepted_moves.len(),
                };
            }
            break;
        }

        if !accepted_in_round {
            if !tried_tier_c_expand_rejects.is_empty() && !tier_c_retried_this_round {
                for (ws, target_id) in tried_tier_c_expand_rejects {
                    tier_c_blocked_expand_targets
                        .entry(ws)
                        .or_default()
                        .insert(target_id);
                    deprioritized_expand_targets
                        .entry(ws)
                        .or_default()
                        .insert(target_id);
                }
                tier_c_retried_this_round = true;
                continue;
            }
            break;
        }
        tier_c_blocked_expand_targets.clear();
        tier_c_retried_this_round = false;
        round += 1;
    }

    // Never return a tree with fewer total_points_used than it started with (or with a trailing
    // unrefilled DualBranchSplit that lost points and net DPS vs the last valid checkpoint).
    let shed_below_start = current_legality.budget.total_points_used < starting_total_points;
    let trailing_unrefilled_dual = accepted_moves.len() > checkpoint.accepted_moves_len
        && current_legality.budget.total_points_used
            < checkpoint.legality.budget.total_points_used
        && combat_dps_gain_pct(&checkpoint.snapshots, &current_snapshots, &combat_sets) <= 0.0;
    if shed_below_start || trailing_unrefilled_dual {
        current_spec = checkpoint.spec;
        current_legality = checkpoint.legality;
        current_snapshots = checkpoint.snapshots;
        current_pass5 = checkpoint.pass5;
        accepted_moves.truncate(checkpoint.accepted_moves_len);
        notes.push(
            "rolled back unrefilled point-shedding weapon-set split moves to preserve passive point budget"
                .to_string(),
        );
        let _ = reload_spec_into_supervisor(sup, &current_spec, &milestone_ctx);
    }

    let final_ws_dps: BTreeMap<u8, f64> = current_snapshots
        .iter()
        .map(|(&ws, s)| (ws, s.combined_dps))
        .collect();

    let total_dps_gain_pct = combat_sets
        .iter()
        .map(|ws| {
            let b = baseline_ws_dps.get(ws).copied().unwrap_or(0.0);
            let f = final_ws_dps.get(ws).copied().unwrap_or(0.0);
            if b > 1e-9 {
                ((f - b) / b) * 100.0
            } else if f > 1e-9 {
                100.0
            } else {
                0.0
            }
        })
        .sum::<f64>();

    Ok(WeaponSetSplitReport {
        applied: !accepted_moves.is_empty(),
        profile: effective_profile_name.to_string(),
        milestone: effective_milestone.to_string(),
        active_weapon_sets: active_sets,
        combat_weapon_sets: combat_sets,
        spec: current_spec,
        tree_legality: current_legality,
        baseline_pass5,
        final_pass5: current_pass5,
        baseline_ws_dps,
        final_ws_dps,
        total_dps_gain_pct: round_metric(total_dps_gain_pct),
        moves: accepted_moves,
        tier_c_verified: true,
        notes,
    })
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn reload_spec_into_supervisor(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    milestone_ctx: &MilestoneContext,
) -> Result<()> {
    let xml = buildspec_to_xml(spec, milestone_ctx)?;
    sup.load_xml(&xml)?;
    Ok(())
}

struct TierCWeaponSetEval {
    snapshots: BTreeMap<u8, WsSnapshot>,
    pass5: Pass5ResourcesReport,
    pass4_passed: BTreeMap<u8, bool>,
}

#[allow(clippy::too_many_arguments)]
fn evaluate_tier_c_weapon_sets(
    sup: &mut PobSupervisor,
    graph: &PassiveGraph,
    keys: &OutputKeyRegistry,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    db: Option<&IndexDb>,
    spec: &BuildSpec,
    milestone_ctx: &MilestoneContext,
    active_sets: &[u8],
) -> Result<TierCWeaponSetEval> {
    let xml = buildspec_to_xml(spec, milestone_ctx)
        .context("failed to render BuildSpec XML for weapon-set evaluation")?;
    let load_ack = sup
        .load_xml(&xml)
        .context("PoB2 Tier C load failed during weapon-set split")?;

    for warn in &load_ack.applied_state.warnings {
        let lower = warn.to_ascii_lowercase();
        if lower.contains("passive")
            && (lower.contains("exceed") || lower.contains("too many") || lower.contains("point"))
        {
            bail!("Tier C weapon-set load reported PoB2 passive point warning: {warn}");
        }
    }

    let mut ws_evals: BTreeMap<u8, EvalOutput> = BTreeMap::new();
    let mut snapshots: BTreeMap<u8, WsSnapshot> = BTreeMap::new();
    let mut pass4_passed: BTreeMap<u8, bool> = BTreeMap::new();
    for &ws in active_sets {
        let group_idx = primary_skill_group_for_ws(spec, ws);
        let eval_out = sup
            .eval(Some(ws), Some(group_idx))
            .with_context(|| format!("PoB2 eval failed on weapon set {ws}"))?;
        let snap = WsSnapshot::from_eval(keys, &eval_out)?;
        if let Some(index_db) = db {
            let pass4: Pass4SurvivabilityReport =
                run_pass4_survivability(spec, floors, keys, &eval_out, graph, index_db)?;
            pass4_passed.insert(ws, pass4.passed);
        }
        ws_evals.insert(ws, eval_out);
        snapshots.insert(ws, snap);
    }

    let pass5 = run_pass5_resources_with_db(spec, profile, keys, &ws_evals, db)?;
    Ok(TierCWeaponSetEval {
        snapshots,
        pass5,
        pass4_passed,
    })
}

fn identify_combat_weapon_sets(spec: &BuildSpec, active_sets: &[u8]) -> Vec<u8> {
    let mut combat: Vec<u8> = active_sets
        .iter()
        .copied()
        .filter(|&ws| {
            spec.skills.iter().any(|g| {
                g.enabled
                    && (g.sets.is_empty() || g.sets.contains(&ws))
                    && (g.full_dps || matches!(g.role.as_str(), "clear_primary" | "boss"))
            })
        })
        .collect();
    if combat.is_empty() {
        combat = active_sets.to_vec();
    }
    combat
}

fn collect_main_roots(
    graph: &PassiveGraph,
    class_start_id: u32,
    grants: &EngineTreeGrants,
) -> Vec<u32> {
    let mut roots = vec![class_start_id];
    for &alt in &grants.alternate_class_start_nodes {
        if graph
            .node(alt)
            .is_some_and(crate::tree::PassiveNode::is_class_start)
            && !roots.contains(&alt)
        {
            roots.push(alt);
        }
    }
    roots
}

fn bfs_reachable<F>(graph: &PassiveGraph, roots: &[u32], can_traverse: F) -> BTreeSet<u32>
where
    F: Fn(u32) -> bool,
{
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    for &root in roots {
        if visited.insert(root) {
            queue.push_back(root);
        }
    }
    while let Some(u) = queue.pop_front() {
        for &v in graph.neighbors(u) {
            if !visited.contains(&v) && can_traverse(v) {
                visited.insert(v);
                queue.push_back(v);
            }
        }
    }
    visited
}

fn ws_used_for_set(budget: &crate::tree::PointBudgetSummary, ws: u8) -> u32 {
    match ws {
        1 => budget.weapon_set_1_used,
        2 => budget.weapon_set_2_used,
        3 => budget.weapon_set_3_used,
        _ => 0,
    }
}

/// Points available to allocate into `ws` right now without violating §6.4 Rule 3.
fn available_ws_points_for_set(budget: &crate::tree::PointBudgetSummary, ws: u8) -> usize {
    let used_ws = ws_used_for_set(budget, ws);
    let per_set_rem = budget.weapon_set_cap.saturating_sub(used_ws);
    let free_up_to_max = budget.max_weapon_set_used.saturating_sub(used_ws);
    let global_rem = budget.total_points_cap.saturating_sub(budget.total_points_used);
    per_set_rem.min(free_up_to_max + global_rem) as usize
}

/// Points available to allocate into `other_ws` AFTER moving `moved_len` nodes from Set 0 to `moved_to_ws`.
fn available_ws_points_after_move(
    budget: &crate::tree::PointBudgetSummary,
    moved_to_ws: u8,
    moved_len: u32,
    other_ws: u8,
) -> usize {
    let new_m = budget.main_set0_used.saturating_sub(moved_len);
    let new_w1 = budget.weapon_set_1_used + if moved_to_ws == 1 { moved_len } else { 0 };
    let new_w2 = budget.weapon_set_2_used + if moved_to_ws == 2 { moved_len } else { 0 };
    let new_w3 = budget.weapon_set_3_used + if moved_to_ws == 3 { moved_len } else { 0 };
    let new_max_w = new_w1.max(new_w2).max(new_w3);
    let new_total = new_m + new_max_w;

    let other_used = match other_ws {
        1 => new_w1,
        2 => new_w2,
        3 => new_w3,
        _ => 0,
    };
    let per_set_rem = budget.weapon_set_cap.saturating_sub(other_used);
    let free_up_to_max = new_max_w.saturating_sub(other_used);
    let global_rem = budget.total_points_cap.saturating_sub(new_total);
    per_set_rem.min(free_up_to_max + global_rem) as usize
}

fn move_nodes_set0_to_ws(spec: &mut BuildSpec, node_ids: &[u32], target_ws: u8) {
    let move_set: BTreeSet<u32> = node_ids.iter().copied().collect();
    spec.tree.nodes.retain(|nid| !move_set.contains(nid));
    let dest = match target_ws {
        1 => &mut spec.tree.weapon_set_1,
        2 => &mut spec.tree.weapon_set_2,
        3 => &mut spec.tree.weapon_set_3,
        _ => return,
    };
    for &nid in node_ids {
        if !dest.contains(&nid) {
            dest.push(nid);
        }
    }
    dest.sort_unstable();
}

fn ws_bundle_add_nodes_and_attrs(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    target_ws: u8,
    bundle: &WsExpansionBundle,
    ws_snap: &WsSnapshot,
) -> (Vec<DeltaNodeAdd>, BTreeMap<u32, AttributeChoice>) {
    let fallback = default_attribute_for_class(graph, &spec.character.class);
    let chosen_attrs = if bundle.generic_attribute_nodes.is_empty() {
        BTreeMap::new()
    } else {
        assign_deficit_attributes(
            &bundle.generic_attribute_nodes,
            (ws_snap.req_str - ws_snap.str_val).max(0.0),
            (ws_snap.req_dex - ws_snap.dex_val).max(0.0),
            (ws_snap.req_int - ws_snap.int_val).max(0.0),
            fallback,
        )
    };
    let add_nodes = bundle
        .node_ids
        .iter()
        .copied()
        .map(|nid| match chosen_attrs.get(&nid) {
            Some(&choice) => DeltaNodeAdd::with_attribute(nid, target_ws, choice.as_str()),
            None => DeltaNodeAdd::new(nid, target_ws),
        })
        .collect();
    (add_nodes, chosen_attrs)
}

fn add_bundle_to_ws(
    spec: &mut BuildSpec,
    graph: &PassiveGraph,
    target_ws: u8,
    bundle: &WsExpansionBundle,
    chosen_attributes: &BTreeMap<u32, AttributeChoice>,
    ws_snap: &WsSnapshot,
) {
    let dest = match target_ws {
        1 => &mut spec.tree.weapon_set_1,
        2 => &mut spec.tree.weapon_set_2,
        3 => &mut spec.tree.weapon_set_3,
        _ => return,
    };
    for &nid in &bundle.node_ids {
        if !dest.contains(&nid) {
            dest.push(nid);
        }
    }
    dest.sort_unstable();

    let fallback = default_attribute_for_class(graph, &spec.character.class);
    let unconfigured: Vec<u32> = bundle
        .generic_attribute_nodes
        .iter()
        .copied()
        .filter(|id| {
            !spec.tree.attributes.str.contains(id)
                && !spec.tree.attributes.dex.contains(id)
                && !spec.tree.attributes.int.contains(id)
        })
        .collect();

    let fallback_map = assign_deficit_attributes(
        &unconfigured,
        (ws_snap.req_str - ws_snap.str_val).max(0.0),
        (ws_snap.req_dex - ws_snap.dex_val).max(0.0),
        (ws_snap.req_int - ws_snap.int_val).max(0.0),
        fallback,
    );

    for attr_nid in unconfigured {
        let choice = chosen_attributes
            .get(&attr_nid)
            .copied()
            .or_else(|| fallback_map.get(&attr_nid).copied())
            .unwrap_or(fallback);
        set_generic_attribute_choice(&mut spec.tree.attributes, attr_nid, choice);
    }
    spec.tree.attributes.str.sort_unstable();
    spec.tree.attributes.dex.sort_unstable();
    spec.tree.attributes.int.sort_unstable();
}

#[allow(clippy::too_many_arguments)]
fn scan_expansion_windows_for_ws<F>(
    sup: &mut PobSupervisor,
    graph: &PassiveGraph,
    keys: &OutputKeyRegistry,
    spec: &BuildSpec,
    grants: &EngineTreeGrants,
    target_ws: u8,
    ws_group: usize,
    excluded_set0: &BTreeSet<u32>,
    remove_nodes: Option<&[u32]>,
    base_ws_snap: &WsSnapshot,
    base_snapshots_for_check: BTreeMap<u8, WsSnapshot>,
    current_snapshots: &BTreeMap<u8, WsSnapshot>,
    combat_sets: &[u8],
    max_len: usize,
    window_size: usize,
    min_dps_gain_pct: f64,
    has_claimed_mana_sustain: bool,
    has_claimed_life_sustain: bool,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    deprioritized_targets: &mut BTreeSet<u32>,
    blocked_targets: Option<&BTreeSet<u32>>,
    record_all_rejects_as_deprioritized: bool,
    mut make_plan: F,
) -> Result<Vec<CandidateMovePlan>>
where
    F: FnMut(WsExpansionBundle, BTreeMap<u32, AttributeChoice>, f64) -> CandidateMovePlan,
{
    if max_len == 0 || window_size == 0 {
        return Ok(Vec::new());
    }
    let mut bundles = enumerate_all_ws_expansion_bundles(
        graph,
        spec,
        grants,
        target_ws,
        excluded_set0,
        max_len,
    );
    if let Some(blocked) = blocked_targets {
        bundles.retain(|b| !blocked.contains(&b.target_node_id));
    }
    if bundles.is_empty() {
        return Ok(Vec::new());
    }
    order_expansion_bundles_for_ws(&mut bundles, Some(deprioritized_targets));

    for window in bundles.chunks(window_size) {
        let mut overrides: Vec<DeltaOverride> = Vec::with_capacity(window.len());
        let mut chosen_attr_list: Vec<BTreeMap<u32, AttributeChoice>> =
            Vec::with_capacity(window.len());
        for b in window {
            let (add_nodes, chosen_attrs) =
                ws_bundle_add_nodes_and_attrs(graph, spec, target_ws, b, base_ws_snap);
            chosen_attr_list.push(chosen_attrs);
            overrides.push(DeltaOverride {
                remove_nodes: remove_nodes.map(ToOwned::to_owned),
                add_nodes: Some(add_nodes),
                weapon_set: Some(target_ws),
                main_socket_group: Some(ws_group),
                use_full_dps: Some(false),
                skip_ehp: Some(false),
                ..Default::default()
            });
        }

        let results = sup.delta(&overrides)?;
        let mut window_valid: Vec<CandidateMovePlan> = Vec::new();
        for ((bundle, chosen_attributes), res) in window
            .iter()
            .cloned()
            .zip(chosen_attr_list)
            .zip(results.iter())
        {
            let cand_snap = WsSnapshot::from_delta(keys, res)?;
            let no_ws_dps_gain = cand_snap.combined_dps <= base_ws_snap.combined_dps + 1e-9;
            let mut next_snaps = base_snapshots_for_check.clone();
            next_snaps.insert(target_ws, cand_snap);
            let swap_check = check_pass5_snapshots(
                &next_snaps,
                current_snapshots,
                has_claimed_mana_sustain,
                has_claimed_life_sustain,
                profile,
                floors,
            );
            let gain_pct = combat_dps_gain_pct(current_snapshots, &next_snaps, combat_sets);
            if swap_check.safe
                && gain_pct >= min_dps_gain_pct
                && no_combat_set_regressed(current_snapshots, &next_snaps, combat_sets, 0.5)
            {
                deprioritized_targets.remove(&bundle.target_node_id);
                let per_point = gain_pct / (bundle.node_ids.len().max(1) as f64);
                window_valid.push(make_plan(bundle, chosen_attributes, per_point));
            } else if record_all_rejects_as_deprioritized || no_ws_dps_gain {
                deprioritized_targets.insert(bundle.target_node_id);
            }
        }

        if !window_valid.is_empty() {
            return Ok(window_valid);
        }
    }

    Ok(Vec::new())
}

fn non_free_node_count(graph: &PassiveGraph, node_ids: &[u32]) -> u32 {
    node_ids
        .iter()
        .filter(|&&nid| {
            graph
                .node(nid)
                .is_some_and(|n| !n.is_free && !n.is_start_node())
        })
        .count() as u32
}

fn projected_total_points_after_plan(
    graph: &PassiveGraph,
    budget: &crate::tree::PointBudgetSummary,
    plan: &CandidateMovePlan,
) -> u32 {
    let mut main = budget.main_set0_used;
    let mut w1 = budget.weapon_set_1_used;
    let mut w2 = budget.weapon_set_2_used;
    let mut w3 = budget.weapon_set_3_used;
    let mut add_to_ws = |ws: u8, n: u32| match ws {
        1 => w1 += n,
        2 => w2 += n,
        3 => w3 += n,
        _ => {}
    };
    match plan {
        CandidateMovePlan::Expand {
            target_ws, bundle, ..
        } => {
            add_to_ws(*target_ws, non_free_node_count(graph, &bundle.node_ids));
        }
        CandidateMovePlan::PureMove {
            target_ws, branch, ..
        } => {
            let moved = non_free_node_count(graph, &branch.node_ids);
            main = main.saturating_sub(moved);
            add_to_ws(*target_ws, moved);
        }
        CandidateMovePlan::PairedSplit {
            moved_to_ws,
            branch,
            added_to_ws,
            bundle,
            ..
        } => {
            let moved = non_free_node_count(graph, &branch.node_ids);
            let added = non_free_node_count(graph, &bundle.node_ids);
            main = main.saturating_sub(moved);
            add_to_ws(*moved_to_ws, moved);
            add_to_ws(*added_to_ws, added);
        }
        CandidateMovePlan::DualSplit {
            ws_a,
            branch_a,
            ws_b,
            branch_b,
            ..
        } => {
            let moved_a = non_free_node_count(graph, &branch_a.node_ids);
            let moved_b = non_free_node_count(graph, &branch_b.node_ids);
            main = main.saturating_sub(moved_a + moved_b);
            add_to_ws(*ws_a, moved_a);
            add_to_ws(*ws_b, moved_b);
        }
    }
    main + w1.max(w2).max(w3)
}

fn check_pass5_snapshots(
    candidate: &BTreeMap<u8, WsSnapshot>,
    baseline: &BTreeMap<u8, WsSnapshot>,
    has_claimed_mana_sustain: bool,
    has_claimed_life_sustain: bool,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
) -> SwapCheckResult {
    let cfg = &profile.resources;

    for (&ws, snap) in candidate {
        if cfg.require_spirit_non_negative && snap.spirit_unreserved < -1e-6 {
            return SwapCheckResult { safe: false };
        }
        if cfg.require_mana_non_negative && snap.mana_unreserved < -1e-6 {
            return SwapCheckResult { safe: false };
        }
        if cfg.require_attributes_met
            && (snap.str_val + 1e-6 < snap.req_str
                || snap.dex_val + 1e-6 < snap.req_dex
                || snap.int_val + 1e-6 < snap.req_int)
        {
            return SwapCheckResult { safe: false };
        }
        if cfg.require_mana_sustain {
            let base_covered = baseline
                .get(&ws)
                .is_none_or(|b| b.mana_sustain_covered(has_claimed_mana_sustain));
            let cand_covered = snap.mana_sustain_covered(has_claimed_mana_sustain);
            if base_covered && !cand_covered {
                return SwapCheckResult { safe: false };
            }
            if !base_covered
                && let Some(b) = baseline.get(&ws)
                && snap.mana_deficit() > b.mana_deficit() + 1e-3
            {
                return SwapCheckResult { safe: false };
            }

            let base_life_covered = baseline
                .get(&ws)
                .is_none_or(|b| b.life_sustain_covered(has_claimed_life_sustain));
            let cand_life_covered = snap.life_sustain_covered(has_claimed_life_sustain);
            if base_life_covered && !cand_life_covered {
                return SwapCheckResult { safe: false };
            }
            if !base_life_covered
                && let Some(b) = baseline.get(&ws)
                && snap.life_cost_deficit() > b.life_cost_deficit() + 1e-3
            {
                return SwapCheckResult { safe: false };
            }
        }

        // Enforce Pass 4 survivability floors across every active weapon set (C12).
        let (cand_res_def, cand_mh_def, cand_rec_def) = snap.pass4_deficits(floors);
        let cand_barrier = cand_res_def + cand_mh_def + cand_rec_def;
        let (base_res_def, base_mh_def, base_rec_def) = baseline
            .get(&ws)
            .map_or((0.0, 0.0, 0.0), |b| b.pass4_deficits(floors));
        let base_barrier = base_res_def + base_mh_def + base_rec_def;
        if (base_barrier <= 1e-6 && cand_barrier > 1e-6)
            || cand_res_def > base_res_def + 1e-6
            || cand_mh_def > base_mh_def + 1e-6
            || cand_rec_def > base_rec_def + 1e-6
        {
            return SwapCheckResult { safe: false };
        }
    }

    let (ehp_drop_pct, phys_drop_pct, elem_drop_pct) = compute_swap_drops(candidate);
    let safe = ehp_drop_pct <= cfg.max_swap_ehp_drop_pct + 1e-6
        && phys_drop_pct <= cfg.max_swap_phys_max_hit_drop_pct + 1e-6
        && elem_drop_pct <= cfg.max_swap_phys_max_hit_drop_pct + 1e-6;

    SwapCheckResult { safe }
}

fn compute_swap_drops(snaps: &BTreeMap<u8, WsSnapshot>) -> (f64, f64, f64) {
    if snaps.len() < 2 {
        return (0.0, 0.0, 0.0);
    }
    let max_ehp = snaps
        .values()
        .map(|s| s.total_ehp)
        .fold(0.0_f64, f64::max);
    let min_ehp = snaps
        .values()
        .map(|s| s.total_ehp)
        .fold(f64::INFINITY, f64::min);
    let ehp_drop = if max_ehp > 0.0 && max_ehp.is_finite() && min_ehp.is_finite() {
        ((max_ehp - min_ehp) / max_ehp) * 100.0
    } else {
        0.0
    };

    let max_phys = snaps
        .values()
        .map(|s| s.phys_max_hit)
        .fold(0.0_f64, f64::max);
    let min_phys = snaps
        .values()
        .map(|s| s.phys_max_hit)
        .fold(f64::INFINITY, f64::min);
    let phys_drop = if max_phys > 0.0 && max_phys.is_finite() && min_phys.is_finite() {
        ((max_phys - min_phys) / max_phys) * 100.0
    } else {
        0.0
    };

    let max_elem = snaps
        .values()
        .map(WsSnapshot::worst_elem_max_hit)
        .fold(0.0_f64, f64::max);
    let min_elem = snaps
        .values()
        .map(WsSnapshot::worst_elem_max_hit)
        .fold(f64::INFINITY, f64::min);
    let elem_drop = if max_elem > 0.0 && max_elem.is_finite() && min_elem.is_finite() {
        ((max_elem - min_elem) / max_elem) * 100.0
    } else {
        0.0
    };

    (ehp_drop, phys_drop, elem_drop)
}

fn combat_dps_gain_pct(
    before: &BTreeMap<u8, WsSnapshot>,
    after: &BTreeMap<u8, WsSnapshot>,
    combat_sets: &[u8],
) -> f64 {
    combat_sets
        .iter()
        .map(|ws| {
            let b = before.get(ws).map_or(0.0, |s| s.combined_dps);
            let a = after.get(ws).map_or(0.0, |s| s.combined_dps);
            if b > 1e-9 {
                ((a - b) / b) * 100.0
            } else if a > 1e-9 {
                100.0
            } else {
                0.0
            }
        })
        .sum()
}

fn no_combat_set_regressed(
    before: &BTreeMap<u8, WsSnapshot>,
    after: &BTreeMap<u8, WsSnapshot>,
    combat_sets: &[u8],
    max_loss_pct: f64,
) -> bool {
    combat_sets.iter().all(|ws| {
        let b = before.get(ws).map_or(0.0, |s| s.combined_dps);
        let a = after.get(ws).map_or(0.0, |s| s.combined_dps);
        if b <= 1e-9 {
            true
        } else {
            let loss_pct = ((b - a) / b) * 100.0;
            loss_pct <= max_loss_pct + 1e-6
        }
    })
}

fn delta_optional_f64(
    keys: &OutputKeyRegistry,
    delta: &DeltaResult,
    key: &str,
) -> Result<Option<f64>> {
    let meta = keys
        .meta(key)
        .ok_or_else(|| anyhow::anyhow!("output key '{key}' is not recorded in output_keys.json"))?;
    if meta.value_type != "number" {
        bail!("output key '{key}' is not numeric (type={})", meta.value_type);
    }
    Ok(delta.get_f64(key))
}

fn delta_require_f64(keys: &OutputKeyRegistry, delta: &DeltaResult, key: &str) -> Result<f64> {
    delta_optional_f64(keys, delta, key)?
        .ok_or_else(|| anyhow::anyhow!("delta output missing verified numeric key '{key}'"))
}

fn delta_require_f64_fallback(
    keys: &OutputKeyRegistry,
    delta: &DeltaResult,
    primary: &str,
    fallback: &str,
) -> Result<f64> {
    if !keys.is_verified(primary) {
        bail!("output key '{primary}' is not recorded in output_keys.json");
    }
    if !keys.is_verified(fallback) {
        bail!("output key '{fallback}' is not recorded in output_keys.json");
    }
    if let Some(v) = delta.get_f64(primary) {
        return Ok(v);
    }
    delta.get_f64(fallback).ok_or_else(|| {
        anyhow::anyhow!("delta output missing verified key '{primary}' and fallback '{fallback}'")
    })
}

fn round_metric(v: f64) -> f64 {
    if v.is_finite() {
        (v * 1000.0).round() / 1000.0
    } else {
        v
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::tree::PointBudgetSummary;

    #[test]
    fn expansion_bundle_ordering_deprioritizes_rejected_targets_without_dropping_them() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let paths = WorkspacePaths::discover(Some(&root)).expect("discover workspace paths");
        let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
        let spec = BuildSpec::from_file(
            &root.join("tests/fixtures/regress/shadow_infiltrator_endgame.toml"),
        )
        .expect("load shadow fixture");
        let grants = EngineTreeGrants::infer_from_tree(&graph, &spec);
        let empty_excl = BTreeSet::new();

        assert!(
            enumerate_ws_expansion_bundles(&graph, &spec, &grants, 1, &empty_excl, 4, 0)
                .is_empty()
        );

        let all_bundles =
            enumerate_all_ws_expansion_bundles(&graph, &spec, &grants, 1, &empty_excl, 4);
        assert!(
            all_bundles.len() > 16,
            "expected >16 reachable expansion bundles for Shadow fixture, got {}",
            all_bundles.len()
        );

        let window0 =
            enumerate_ws_expansion_bundles(&graph, &spec, &grants, 1, &empty_excl, 4, 8);
        assert_eq!(window0.len(), 8);
        assert_eq!(window0, all_bundles[..8]);

        let deprioritized: BTreeSet<u32> = window0.iter().map(|b| b.target_node_id).collect();
        let mut reordered = all_bundles.clone();
        order_expansion_bundles_for_ws(&mut reordered, Some(&deprioritized));

        assert_eq!(reordered.len(), all_bundles.len());
        assert_eq!(reordered[..8], all_bundles[8..16]);
        let tail_start = reordered.len() - 8;
        assert_eq!(reordered[tail_start..], all_bundles[..8]);
    }

    #[test]
    fn projected_total_points_after_plan_tracks_shedding_and_refill_exactly() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let paths = WorkspacePaths::discover(Some(&root)).expect("discover workspace paths");
        let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
        let spec = BuildSpec::from_file(
            &root.join("tests/fixtures/regress/shadow_infiltrator_endgame.toml"),
        )
        .expect("load shadow fixture");
        let grants = EngineTreeGrants::infer_from_tree(&graph, &spec);
        let ws1_branches = enumerate_set0_leaf_branches(&graph, &spec, &grants, 1, 3, true);
        let ws2_branches = enumerate_set0_leaf_branches(&graph, &spec, &grants, 2, 3, true);
        let branch_a = ws1_branches.first().expect("ws1 branch").clone();
        let branch_b = ws2_branches
            .iter()
            .find(|b| b.node_ids.iter().all(|id| !branch_a.node_ids.contains(id)))
            .expect("disjoint ws2 branch")
            .clone();
        let bundle = enumerate_ws_expansion_bundles(
            &graph,
            &spec,
            &grants,
            1,
            &BTreeSet::new(),
            4,
            1,
        )
        .into_iter()
        .next()
        .expect("expansion bundle");

        let a_len = non_free_node_count(&graph, &branch_a.node_ids);
        let b_len = non_free_node_count(&graph, &branch_b.node_ids);
        let exp_len = non_free_node_count(&graph, &bundle.node_ids);

        let balanced_budget = PointBudgetSummary {
            main_set0_used: 112,
            weapon_set_1_used: 3,
            weapon_set_2_used: 3,
            max_weapon_set_used: 3,
            total_points_used: 115,
            total_points_cap: 115,
            ..Default::default()
        };

        let dual_proj = projected_total_points_after_plan(
            &graph,
            &balanced_budget,
            &CandidateMovePlan::DualSplit {
                ws_a: 1,
                branch_a: branch_a.clone(),
                ws_b: 2,
                branch_b: branch_b.clone(),
                priority_score: 0.0,
            },
        );
        assert_eq!(dual_proj, 115 - a_len.min(b_len));

        let expand_proj = projected_total_points_after_plan(
            &graph,
            &balanced_budget,
            &CandidateMovePlan::Expand {
                target_ws: 1,
                bundle: bundle.clone(),
                chosen_attributes: BTreeMap::new(),
                priority_score: 1.0,
            },
        );
        assert_eq!(expand_proj, 115 + exp_len);

        let asymmetric_budget = PointBudgetSummary {
            main_set0_used: 112,
            weapon_set_1_used: 3,
            weapon_set_2_used: 0,
            max_weapon_set_used: 3,
            total_points_used: 115,
            total_points_cap: 115,
            ..Default::default()
        };
        let pure_move_proj = projected_total_points_after_plan(
            &graph,
            &asymmetric_budget,
            &CandidateMovePlan::PureMove {
                target_ws: 2,
                branch: branch_b.clone(),
                priority_score: 1.0,
            },
        );
        assert_eq!(pure_move_proj, (112 - b_len) + 3u32.max(b_len));

        let paired_proj = projected_total_points_after_plan(
            &graph,
            &balanced_budget,
            &CandidateMovePlan::PairedSplit {
                moved_to_ws: 2,
                branch: branch_b,
                added_to_ws: 1,
                bundle,
                chosen_attributes: BTreeMap::new(),
                priority_score: 1.0,
            },
        );
        assert_eq!(paired_proj, (112 - b_len) + (3 + exp_len).max(3 + b_len));
    }
}
