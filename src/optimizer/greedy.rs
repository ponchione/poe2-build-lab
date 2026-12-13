use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use anyhow::{Context, Result, bail};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde::{Deserialize, Serialize};

use crate::buildspec::{
    AttributeOverrides, BuildSpec, ItemSpec, MilestoneContext, buildspec_to_xml,
};
use crate::guardrails::pass4_survivability::compute_continuous_recovery;
use crate::guardrails::pass5_resources::{SustainResource, spec_has_claimed_resource_sustain};
use crate::guardrails::types::is_chaos_inoculation;
use crate::guardrails::{
    BenchmarkJewelTemplate, GuardrailProfile, MilestoneProfile, OutputKeyRegistry,
    StarterGearProfileFile, SurvivabilityFloors, primary_skill_group_for_ws,
};
use crate::pob::{
    AttributeChoice, ConfigValue, DeltaNodeAdd, DeltaOverride, DeltaResult, EvalOutput, MutateOp,
    OutputScalar, PobSupervisor,
};
use crate::tree::{
    AscendancyTreeInfo, EngineTreeGrants, PassiveGraph, PassiveNode, TreeValidationReport,
    VariantRequirement, validate_tree,
};

const SCORE_EPS: f64 = 1e-9;

/// Verified numeric scalar lookup shared by [`EvalOutput`] and [`DeltaResult`], enforcing
/// `tests/fixtures/output_keys.json` verification on every key (§6.6).
pub(crate) fn require_verified_f64(
    keys: &OutputKeyRegistry,
    outputs: &BTreeMap<String, OutputScalar>,
    non_finite: &BTreeMap<String, String>,
    key: &str,
) -> Result<f64> {
    let meta = keys.meta(key).ok_or_else(|| {
        anyhow::anyhow!("output key '{key}' is not recorded in tests/fixtures/output_keys.json")
    })?;
    if meta.value_type != "number" {
        bail!("output key '{key}' has value_type '{}', expected 'number'", meta.value_type);
    }
    lookup_scalar_f64(outputs, non_finite, key).ok_or_else(|| {
        anyhow::anyhow!("required verified PoB2 output key '{key}' is missing from engine output")
    })
}

pub(crate) fn optional_verified_f64(
    keys: &OutputKeyRegistry,
    outputs: &BTreeMap<String, OutputScalar>,
    non_finite: &BTreeMap<String, String>,
    key: &str,
) -> Result<Option<f64>> {
    let meta = keys.meta(key).ok_or_else(|| {
        anyhow::anyhow!("output key '{key}' is not recorded in tests/fixtures/output_keys.json")
    })?;
    if meta.value_type != "number" {
        bail!(
            "output key '{key}' has value_type '{}', expected 'number'",
            meta.value_type
        );
    }
    Ok(lookup_scalar_f64(outputs, non_finite, key))
}

pub(crate) fn require_verified_f64_with_fallback(
    keys: &OutputKeyRegistry,
    outputs: &BTreeMap<String, OutputScalar>,
    non_finite: &BTreeMap<String, String>,
    primary_key: &str,
    fallback_key: &str,
) -> Result<f64> {
    for k in [primary_key, fallback_key] {
        let meta = keys.meta(k).ok_or_else(|| {
            anyhow::anyhow!("output key '{k}' is not recorded in tests/fixtures/output_keys.json")
        })?;
        if meta.value_type != "number" {
            bail!("output key '{k}' has value_type '{}', expected 'number'", meta.value_type);
        }
    }
    if let Some(v) = lookup_scalar_f64(outputs, non_finite, primary_key) {
        return Ok(v);
    }
    lookup_scalar_f64(outputs, non_finite, fallback_key).ok_or_else(|| {
        anyhow::anyhow!(
            "required verified PoB2 output key '{primary_key}' (and fallback '{fallback_key}') missing"
        )
    })
}

fn lookup_scalar_f64(
    outputs: &BTreeMap<String, OutputScalar>,
    non_finite: &BTreeMap<String, String>,
    key: &str,
) -> Option<f64> {
    if let Some(v) = outputs.get(key).and_then(OutputScalar::as_f64) {
        return Some(v);
    }
    match non_finite.get(key).map(String::as_str) {
        Some("inf") => Some(f64::INFINITY),
        Some("-inf") => Some(f64::NEG_INFINITY),
        Some("nan") => Some(f64::NAN),
        _ => None,
    }
}

/// Dimensionless guardrail barrier + boss/clear DPS + defensive summary extracted from PoB2
/// strictly via [`OutputKeyRegistry`] (§6.10 objective).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObjectiveMetrics {
    pub feasible: bool,
    pub barrier_violation: f64,
    pub resist_deficit: f64,
    pub max_hit_deficit: f64,
    pub recovery_deficit: f64,
    pub resource_deficit: f64,
    pub clear_dps_deficit: f64,
    pub boss_full_dps: f64,
    pub clear_primary_dps: f64,
    pub clear_dps_floor: f64,
    pub total_ehp: f64,
    pub phys_max_hit: f64,
    pub min_elem_max_hit: f64,
    pub chaos_max_hit: f64,
    pub life: f64,
    pub energy_shield: f64,
    pub spirit_unreserved: f64,
    pub mana_unreserved: f64,
    pub str_deficit: f64,
    pub dex_deficit: f64,
    pub int_deficit: f64,
}

impl ObjectiveMetrics {
    pub fn total_attr_deficit(&self) -> f64 {
        self.str_deficit + self.dex_deficit + self.int_deficit
    }
}

/// Extract verified minion DPS fallback when player `CombinedDPS` is zero (H18).
pub(crate) fn extract_minion_dps(
    keys: &OutputKeyRegistry,
    minion_outputs: &BTreeMap<String, OutputScalar>,
) -> Result<f64> {
    let empty_nf = BTreeMap::new();
    for key in ["CombinedDPS", "TotalDPS", "TotalDotDPS", "AverageDamage"] {
        if let Some(v) = optional_verified_f64(keys, minion_outputs, &empty_nf, key)?
            && v.is_finite()
            && v > 1e-9
        {
            return Ok(v);
        }
    }
    Ok(0.0)
}

pub(crate) fn eval_combined_or_minion_dps(keys: &OutputKeyRegistry, eval: &EvalOutput) -> Result<f64> {
    let player = optional_verified_f64(keys, &eval.outputs, &eval.non_finite_outputs, "CombinedDPS")?
        .unwrap_or(0.0);
    if player > 1e-9 {
        return Ok(player);
    }
    if let Some(m) = eval.minion_outputs.as_ref() {
        let minion = extract_minion_dps(keys, m)?;
        if minion > 1e-9 {
            return Ok(minion);
        }
    }
    Ok(player)
}

pub(crate) fn delta_combined_or_minion_dps(
    keys: &OutputKeyRegistry,
    delta: &DeltaResult,
) -> Result<f64> {
    let player =
        optional_verified_f64(keys, &delta.outputs, &delta.non_finite_outputs, "CombinedDPS")?
            .unwrap_or(0.0);
    if player > 1e-9 {
        return Ok(player);
    }
    if let Some(m) = delta.minion_outputs.as_ref() {
        let minion = extract_minion_dps(keys, m)?;
        if minion > 1e-9 {
            return Ok(minion);
        }
    }
    Ok(player)
}

/// Evaluates the §6.10 feasibility barrier and objective metrics from raw PoB2 output maps
/// (`EvalOutput` or `DeltaResult`), using strictly verified keys from `keys`.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_outputs_objective(
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    keys: &OutputKeyRegistry,
    outputs: &BTreeMap<String, OutputScalar>,
    non_finite: &BTreeMap<String, String>,
    minion_outputs: Option<&BTreeMap<String, OutputScalar>>,
    clear_primary_dps_none: Option<f64>,
    has_claimed_mana_sustain: bool,
) -> Result<ObjectiveMetrics> {
    let full_dps = optional_verified_f64(keys, outputs, non_finite, "FullDPS")?.unwrap_or(0.0);
    let player_combined_dps =
        optional_verified_f64(keys, outputs, non_finite, "CombinedDPS")?.unwrap_or(0.0);
    let combined_dps = if player_combined_dps > 1e-9 {
        player_combined_dps
    } else if let Some(m) = minion_outputs {
        extract_minion_dps(keys, m)?
    } else {
        player_combined_dps
    };
    let boss_full_dps = if full_dps > 1e-9 {
        full_dps
    } else {
        combined_dps
    };

    let phys_max_hit = require_verified_f64(keys, outputs, non_finite, "PhysicalMaximumHitTaken")?;
    let fire_max_hit = require_verified_f64(keys, outputs, non_finite, "FireMaximumHitTaken")?;
    let cold_max_hit = require_verified_f64(keys, outputs, non_finite, "ColdMaximumHitTaken")?;
    let light_max_hit =
        require_verified_f64(keys, outputs, non_finite, "LightningMaximumHitTaken")?;
    let chaos_max_hit = require_verified_f64(keys, outputs, non_finite, "ChaosMaximumHitTaken")?;
    let min_elem_max_hit = fire_max_hit.min(cold_max_hit).min(light_max_hit);

    let fire_res = require_verified_f64(keys, outputs, non_finite, "FireResist")?;
    let cold_res = require_verified_f64(keys, outputs, non_finite, "ColdResist")?;
    let light_res = require_verified_f64(keys, outputs, non_finite, "LightningResist")?;
    let chaos_res = require_verified_f64(keys, outputs, non_finite, "ChaosResist")?;

    let fire_overcap = require_verified_f64(keys, outputs, non_finite, "FireResistOverCap")?;
    let cold_overcap = require_verified_f64(keys, outputs, non_finite, "ColdResistOverCap")?;
    let light_overcap = require_verified_f64(keys, outputs, non_finite, "LightningResistOverCap")?;

    let missing_fire = require_verified_f64(keys, outputs, non_finite, "MissingFireResist")?;
    let missing_cold = require_verified_f64(keys, outputs, non_finite, "MissingColdResist")?;
    let missing_light = require_verified_f64(keys, outputs, non_finite, "MissingLightningResist")?;
    let missing_chaos = require_verified_f64(keys, outputs, non_finite, "MissingChaosResist")?;

    let total_ehp = require_verified_f64(keys, outputs, non_finite, "TotalEHP")?;
    let life = require_verified_f64(keys, outputs, non_finite, "Life")?;
    let energy_shield = require_verified_f64(keys, outputs, non_finite, "EnergyShield")?;

    let life_regen =
        optional_verified_f64(keys, outputs, non_finite, "LifeRegenRecovery")?.unwrap_or(0.0);
    let es_regen = optional_verified_f64(keys, outputs, non_finite, "EnergyShieldRegenRecovery")?
        .unwrap_or(0.0);
    // PoB2 `CalcDefence.lua:1762-1818` omits `EnergyShieldRecharge` when keystones like Eternal
    // Youth set `EnergyShieldRechargeAppliesToLife = true` and `NoEnergyShieldRecharge = true`.
    let es_recharge =
        optional_verified_f64(keys, outputs, non_finite, "EnergyShieldRecharge")?.unwrap_or(0.0);
    let life_leech =
        optional_verified_f64(keys, outputs, non_finite, "LifeLeechRateTotal")?.unwrap_or(0.0);
    let es_leech = optional_verified_f64(keys, outputs, non_finite, "EnergyShieldLeechRateTotal")?
        .unwrap_or(0.0);
    let life_flask_recovery =
        optional_verified_f64(keys, outputs, non_finite, "LifeFlaskRecovery")?.unwrap_or(0.0);

    let spirit_unreserved = require_verified_f64(keys, outputs, non_finite, "SpiritUnreserved")?;
    let mana = optional_verified_f64(keys, outputs, non_finite, "Mana")?.unwrap_or(0.0);
    let mana_unreserved =
        optional_verified_f64(keys, outputs, non_finite, "ManaUnreserved")?.unwrap_or(0.0);

    let str_val = require_verified_f64(keys, outputs, non_finite, "Str")?;
    let dex_val = require_verified_f64(keys, outputs, non_finite, "Dex")?;
    let int_val = require_verified_f64(keys, outputs, non_finite, "Int")?;
    let req_str =
        require_verified_f64_with_fallback(keys, outputs, non_finite, "ReqStr", "ReqStrString")?;
    let req_dex =
        require_verified_f64_with_fallback(keys, outputs, non_finite, "ReqDex", "ReqDexString")?;
    let req_int =
        require_verified_f64_with_fallback(keys, outputs, non_finite, "ReqInt", "ReqIntString")?;

    let mana_cost =
        optional_verified_f64(keys, outputs, non_finite, "ManaPerSecondCost")?.unwrap_or(0.0);
    let mana_regen =
        optional_verified_f64(keys, outputs, non_finite, "ManaRegenRecovery")?.unwrap_or(0.0);
    let mana_leech =
        optional_verified_f64(keys, outputs, non_finite, "ManaLeechRateTotal")?.unwrap_or(0.0);
    let life_per_second_cost =
        optional_verified_f64(keys, outputs, non_finite, "LifePerSecondCost")?.unwrap_or(0.0);

    let ci = is_chaos_inoculation(life, chaos_max_hit, chaos_res, missing_chaos);

    // 1. Resistance & overcap deficit (Pass 4)
    let mut resist_deficit = 0.0;
    for (res, missing, overcap) in [
        (fire_res, missing_fire, fire_overcap),
        (cold_res, missing_cold, cold_overcap),
        (light_res, missing_light, light_overcap),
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
            if missing_chaos > 1e-6 {
                resist_deficit += missing_chaos / 75.0;
            }
        } else if chaos_res + 1e-6 < floors.chaos_resist_min {
            resist_deficit += (floors.chaos_resist_min - chaos_res) / 75.0;
        }
    }

    // 2. Max-hit deficits (Pass 4)
    let mut max_hit_deficit = 0.0;
    if floors.phys_max_hit > 0.0 && phys_max_hit + 1e-6 < floors.phys_max_hit {
        max_hit_deficit += (floors.phys_max_hit - phys_max_hit) / floors.phys_max_hit;
    }
    for elem_mh in [fire_max_hit, cold_max_hit, light_max_hit] {
        if floors.elem_max_hit > 0.0 && elem_mh + 1e-6 < floors.elem_max_hit {
            max_hit_deficit += (floors.elem_max_hit - elem_mh) / floors.elem_max_hit;
        }
    }
    if !ci
        && !chaos_max_hit.is_infinite()
        && floors.chaos_max_hit > 0.0
        && chaos_max_hit + 1e-6 < floors.chaos_max_hit
    {
        max_hit_deficit += (floors.chaos_max_hit - chaos_max_hit) / floors.chaos_max_hit;
    }

    // 3. Recovery deficits (Pass 4 M12 shared continuous-recovery math)
    let rec = compute_continuous_recovery(
        floors,
        ci,
        life,
        energy_shield,
        life_regen,
        es_regen,
        es_recharge,
        life_leech,
        es_leech,
        life_flask_recovery,
    );
    let mut recovery_deficit = 0.0;
    if rec.has_life_degen {
        recovery_deficit += (-life_regen) / rec.primary_pool.max(100.0);
    }
    if rec.has_es_degen {
        recovery_deficit += (-es_regen) / rec.primary_pool.max(100.0);
    }
    if rec.missing_recovery_floor {
        recovery_deficit += (floors.min_recovery_pct_of_pool - rec.recovery_pct_of_pool)
            / floors.min_recovery_pct_of_pool;
    }
    if !rec.has_recovery_plan {
        recovery_deficit += if rec.missing_recovery_floor { 0.5 } else { 1.0 };
    }

    // 4. Resource & attribute deficits (Pass 5)
    let res_cfg = &profile.resources;
    let has_claimed_life_sustain = spec_has_claimed_life_sustain(spec, profile);
    let mut resource_deficit = 0.0;
    if res_cfg.require_spirit_non_negative && spirit_unreserved < -1e-6 {
        resource_deficit += (-spirit_unreserved) / 100.0;
    }
    if res_cfg.require_mana_non_negative && mana_unreserved < -1e-6 {
        resource_deficit += (-mana_unreserved) / mana.max(100.0);
    }
    let str_deficit = (req_str - str_val).max(0.0);
    let dex_deficit = (req_dex - dex_val).max(0.0);
    let int_deficit = (req_int - int_val).max(0.0);
    if res_cfg.require_attributes_met {
        let attr_def = str_deficit + dex_deficit + int_deficit;
        if attr_def > 1e-6 {
            resource_deficit += attr_def / 100.0;
        }
    }
    if res_cfg.require_mana_sustain && !has_claimed_mana_sustain && mana_cost > 1e-6 {
        let mana_recovery = mana_regen + mana_leech;
        if mana_recovery + 1e-6 < mana_cost {
            resource_deficit += (mana_cost - mana_recovery) / mana_cost;
        }
    }
    if ci && life_per_second_cost > 1e-6 {
        // Chaos Inoculation sets Life = 1 and cannot pay Life costs even with life sustain claims.
        resource_deficit += 10.0 + life_per_second_cost;
    } else if res_cfg.require_mana_sustain && !has_claimed_life_sustain && life_per_second_cost > 1e-6
    {
        let life_recovery = life_regen + life_leech;
        if life_recovery + 1e-6 < life_per_second_cost {
            resource_deficit += (life_per_second_cost - life_recovery) / life_per_second_cost;
        }
    }

    // 5. Clear-primary DPS floor with `enemyIsBoss = "None"` (§6.10)
    let clear_dps_floor = spec.objective.clear_dps_floor.max(0.0);
    let clear_primary_dps = clear_primary_dps_none.unwrap_or(combined_dps);
    let clear_dps_deficit =
        if clear_dps_floor > 0.0 && clear_primary_dps + 1e-6 < clear_dps_floor {
            (clear_dps_floor - clear_primary_dps) / clear_dps_floor
        } else {
            0.0
        };

    let barrier_violation =
        resist_deficit + max_hit_deficit + recovery_deficit + resource_deficit + clear_dps_deficit;

    Ok(ObjectiveMetrics {
        feasible: barrier_violation <= SCORE_EPS,
        barrier_violation,
        resist_deficit,
        max_hit_deficit,
        recovery_deficit,
        resource_deficit,
        clear_dps_deficit,
        boss_full_dps,
        clear_primary_dps,
        clear_dps_floor,
        total_ehp,
        phys_max_hit,
        min_elem_max_hit,
        chaos_max_hit,
        life,
        energy_shield,
        spirit_unreserved,
        mana_unreserved,
        str_deficit,
        dex_deficit,
        int_deficit,
    })
}

pub fn evaluate_eval_objective(
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    keys: &OutputKeyRegistry,
    eval: &EvalOutput,
    clear_primary_dps_none: Option<f64>,
    has_claimed_mana_sustain: bool,
) -> Result<ObjectiveMetrics> {
    evaluate_outputs_objective(
        spec,
        profile,
        floors,
        keys,
        &eval.outputs,
        &eval.non_finite_outputs,
        eval.minion_outputs.as_ref(),
        clear_primary_dps_none,
        has_claimed_mana_sustain,
    )
}

pub fn evaluate_delta_objective(
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    keys: &OutputKeyRegistry,
    delta: &DeltaResult,
    clear_primary_dps_none: Option<f64>,
    has_claimed_mana_sustain: bool,
) -> Result<ObjectiveMetrics> {
    evaluate_outputs_objective(
        spec,
        profile,
        floors,
        keys,
        &delta.outputs,
        &delta.non_finite_outputs,
        delta.minion_outputs.as_ref(),
        clear_primary_dps_none,
        has_claimed_mana_sustain,
    )
}

/// Builds a transient scoring clone of `spec` whose `includeInFullDPS` (`full_dps`) flags include
/// strictly the enabled `role == "boss"` groups (falling back to existing `full_dps` groups or the
/// primary enabled combat group when the build declares no `role == "boss"` group).
///
/// Because PoB2 `calcs.calcFullDPS` sums each `includeInFullDPS` group on its own bound weapon set
/// without affecting defenses or resources, loading this view lets every Tier A `delta` read the
/// exact boss `FullDPS` directly from PoB2 (§6.10).
pub fn boss_scoring_spec(spec: &BuildSpec) -> BuildSpec {
    let mut scoring = spec.clone();
    let has_boss_role = scoring
        .skills
        .iter()
        .any(|g| g.enabled && g.role.eq_ignore_ascii_case("boss"));

    if has_boss_role {
        for g in &mut scoring.skills {
            g.full_dps = g.enabled && g.role.eq_ignore_ascii_case("boss");
        }
    } else if !scoring.skills.iter().any(|g| g.enabled && g.full_dps)
        && let Some(first_enabled) = scoring.skills.iter_mut().find(|g| g.enabled)
    {
        first_enabled.full_dps = true;
    }

    scoring
}

/// Finds the 1-based socket group index and active weapon set for the build's `clear_primary`
/// skill group, if present and enabled.
pub fn find_clear_primary_group(spec: &BuildSpec) -> Option<(usize, u8)> {
    spec.skills
        .iter()
        .enumerate()
        .find(|(_, g)| g.enabled && g.role.eq_ignore_ascii_case("clear_primary"))
        .map(|(idx, g)| {
            let ws = g
                .sets
                .first()
                .copied()
                .unwrap_or(spec.character.weapon_set)
                .clamp(1, 3);
            (idx + 1, ws)
        })
}

/// Checks whether `spec` declares a headline-uptime mana sustain source (mirroring Pass 5, H17).
pub(crate) fn spec_has_claimed_mana_sustain(spec: &BuildSpec, profile: &GuardrailProfile) -> bool {
    spec_has_claimed_resource_sustain(spec, profile, SustainResource::Mana, None).unwrap_or(false)
}

/// Checks whether `spec` declares a headline-uptime life sustain source (mirroring Pass 5).
pub(crate) fn spec_has_claimed_life_sustain(spec: &BuildSpec, profile: &GuardrailProfile) -> bool {
    spec_has_claimed_resource_sustain(spec, profile, SustainResource::Life, None).unwrap_or(false)
}

/// Measures the exact `CombinedDPS` (falling back to `minion_outputs` for minion skills, H18) of
/// `clear_primary` with `enemyIsBoss = "None"` (§6.10) on the currently loaded worker state, then
/// restores `enemyIsBoss` back to `milestone`.
pub fn measure_clear_primary_none_dps(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    milestone: &MilestoneContext,
    keys: &OutputKeyRegistry,
) -> Result<Option<(f64, f64)>> {
    let Some((clear_group, clear_ws)) = find_clear_primary_group(spec) else {
        return Ok(None);
    };

    // Measure current boss-context clear DPS first to compute exact scaling ratio for Tier A checks.
    let clear_boss_eval = sup
        .eval(Some(clear_ws), Some(clear_group))
        .context("failed to evaluate clear_primary in boss context")?;
    let clear_boss_dps = eval_combined_or_minion_dps(keys, &clear_boss_eval)?;

    if milestone.enemy_is_boss.eq_ignore_ascii_case("None") {
        return Ok(Some((clear_boss_dps, clear_boss_dps)));
    }

    sup.mutate(MutateOp::SetConfig {
        name: "enemyIsBoss".to_string(),
        value: Some(ConfigValue::String("None".to_string())),
    })
    .context("failed to set enemyIsBoss='None' for clear_primary DPS evaluation")?;

    let clear_none_eval_res = sup.eval(Some(clear_ws), Some(clear_group));

    // Always restore milestone enemyIsBoss even if eval failed.
    let restore_res = sup.mutate(MutateOp::SetConfig {
        name: "enemyIsBoss".to_string(),
        value: Some(ConfigValue::String(milestone.enemy_is_boss.clone())),
    });

    let clear_none_eval =
        clear_none_eval_res.context("failed to evaluate clear_primary with enemyIsBoss='None'")?;
    restore_res.context("failed to restore milestone enemyIsBoss after clear_primary eval")?;

    let clear_none_dps = eval_combined_or_minion_dps(keys, &clear_none_eval)?;
    Ok(Some((clear_none_dps, clear_boss_dps)))
}

/// Deterministic default generic attribute choice based on class base attributes.
pub(crate) fn default_attribute_for_class(
    graph: &PassiveGraph,
    class_name: &str,
) -> AttributeChoice {
    let Some(cls) = graph.class(class_name) else {
        return AttributeChoice::Strength;
    };
    if cls.base_int >= cls.base_str && cls.base_int >= cls.base_dex {
        AttributeChoice::Intelligence
    } else if cls.base_dex >= cls.base_str {
        AttributeChoice::Dexterity
    } else {
        AttributeChoice::Strength
    }
}

/// Ensures every allocated `isGenericAttribute` node in `spec` has a single deterministic choice
/// and removes any stale attribute entries for unallocated nodes.
pub(crate) fn normalize_generic_attributes(graph: &PassiveGraph, spec: &mut BuildSpec) {
    let mut alloc: BTreeSet<u32> = BTreeSet::new();
    alloc.extend(spec.tree.nodes.iter().copied());
    alloc.extend(spec.tree.weapon_set_1.iter().copied());
    alloc.extend(spec.tree.weapon_set_2.iter().copied());
    alloc.extend(spec.tree.weapon_set_3.iter().copied());

    let mut str_set: BTreeSet<u32> = spec
        .tree
        .attributes
        .str
        .iter()
        .copied()
        .filter(|id| {
            alloc.contains(id) && graph.node(*id).is_some_and(|n| n.is_generic_attribute)
        })
        .collect();
    let mut dex_set: BTreeSet<u32> = spec
        .tree
        .attributes
        .dex
        .iter()
        .copied()
        .filter(|id| {
            alloc.contains(id)
                && !str_set.contains(id)
                && graph.node(*id).is_some_and(|n| n.is_generic_attribute)
        })
        .collect();
    let mut int_set: BTreeSet<u32> = spec
        .tree
        .attributes
        .int
        .iter()
        .copied()
        .filter(|id| {
            alloc.contains(id)
                && !str_set.contains(id)
                && !dex_set.contains(id)
                && graph.node(*id).is_some_and(|n| n.is_generic_attribute)
        })
        .collect();

    let default_attr = default_attribute_for_class(graph, &spec.character.class);
    for &nid in &alloc {
        if graph.node(nid).is_some_and(|n| n.is_generic_attribute)
            && !str_set.contains(&nid)
            && !dex_set.contains(&nid)
            && !int_set.contains(&nid)
        {
            match default_attr {
                AttributeChoice::Strength => {
                    str_set.insert(nid);
                }
                AttributeChoice::Dexterity => {
                    dex_set.insert(nid);
                }
                AttributeChoice::Intelligence => {
                    int_set.insert(nid);
                }
            }
        }
    }

    spec.tree.attributes = AttributeOverrides {
        str: str_set.into_iter().collect(),
        dex: dex_set.into_iter().collect(),
        int: int_set.into_iter().collect(),
    };
}

pub(crate) fn finite_delta(cand: f64, base: f64) -> f64 {
    if cand.is_nan() || base.is_nan() || (cand.is_infinite() && base.is_infinite()) {
        0.0
    } else if cand.is_infinite() {
        1e12
    } else if base.is_infinite() {
        -1e12
    } else {
        cand - base
    }
}

/// Kind of terminal passive targeted by a greedy fill path bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateTargetKind {
    Notable,
    Keystone,
    JewelSocket,
    SmallPassive,
}

/// A candidate path bundle from the current Weapon Set 0 tree to a target notable, keystone,
/// jewel socket, or leftover small passive (§6.10 step 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathBundle {
    pub target_node_id: u32,
    pub target_name: String,
    pub target_kind: CandidateTargetKind,
    /// Newly added passive node IDs (sorted ascending, including `target_node_id`).
    pub nodes: Vec<u32>,
    /// Unallocated generic attribute travel nodes (`isGenericAttribute`) included in `nodes`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generic_attribute_nodes: Vec<u32>,
    /// Passive point cost of adding this bundle (excludes `isFree` and start nodes).
    pub point_cost: u32,
    /// When this bundle targets or traverses an empty jewel socket, records that socket's node ID
    /// so Tier A scoring jointly slots the fixed benchmark rare jewel from `starter_gear.toml`.
    pub benchmark_socket_id: Option<u32>,
}

/// Engine-evaluated candidate path bundle with per-point scores.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoredBundle {
    pub bundle: PathBundle,
    pub metrics: ObjectiveMetrics,
    pub priority_tier: u8,
    pub barrier_reduction_per_point: f64,
    pub dps_gain_per_point: f64,
    pub ehp_gain_per_point: f64,
    pub joint_benchmark_jewel: Option<String>,
    /// Generic attribute choices applied when evaluating and committing this bundle (H19).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub chosen_attributes: BTreeMap<u32, AttributeChoice>,
}

/// Configuration for [`greedy_fill`].
#[derive(Debug, Clone, PartialEq)]
pub struct GreedyFillConfig {
    /// Deterministic RNG seed (used when `exploration_noise > 0.0`, recorded on output).
    pub seed: u64,
    /// Optional relative perturbation in `[0.0, 0.25]` drawn from `StdRng::seed_from_u64(seed)`
    /// for multi-start exploration; `0.0` (default) is pure deterministic greedy with strict
    /// node-ID tie-breaking.
    pub exploration_noise: f64,
    /// Maximum hop-cost per path bundle (automatically expands up to remaining budget if 0
    /// notables/keystones/sockets lie within `max_bundle_cost`).
    pub max_bundle_cost: u32,
    /// Optional cap on candidates scored per iteration (ordered deterministically by distance,
    /// jewel sockets prioritized, then node ID). `None` scores every candidate within radius.
    pub max_candidates_per_step: Option<usize>,
    /// Optional cap on Weapon Set 0 main-tree passive points (clamped to the milestone's legal
    /// cap). Useful for equal-point benchmarks and staged prefix fills.
    pub max_main_points: Option<u32>,
    /// Include reachable Keystones as candidate targets (default `true`).
    pub allow_keystones: bool,
    /// When no notable/keystone/socket fits in remaining points, spend leftover points on the
    /// best adjacent 1-hop small passives (default `true`).
    pub fill_remaining_small_nodes: bool,
    /// Enforce §6.4 Rule 3 `strict_ws_pool` when computing Set-0 budget (default `false`, aligned with F4).
    pub strict_ws_pool: bool,
    /// Optional explicit benchmark rare jewel base/key from `profiles/starter_gear.toml`
    /// (`"ruby"`, `"emerald"`, `"sapphire"`). When `None`, probes all benchmark jewels once in
    /// PoB2 and locks the highest-gain benchmark jewel for the run.
    pub benchmark_jewel: Option<String>,
    /// Additional non-traversable passive node IDs.
    pub blocked_nodes: BTreeSet<u32>,
}

impl Default for GreedyFillConfig {
    fn default() -> Self {
        Self {
            seed: 0,
            exploration_noise: 0.0,
            max_bundle_cost: 10,
            max_candidates_per_step: None,
            max_main_points: None,
            allow_keystones: true,
            fill_remaining_small_nodes: true,
            strict_ws_pool: false,
            benchmark_jewel: None,
            blocked_nodes: BTreeSet::new(),
        }
    }
}

/// Trace entry for one committed greedy fill step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GreedyStepRecord {
    pub step: usize,
    pub target_node_id: u32,
    pub target_name: String,
    pub target_kind: CandidateTargetKind,
    pub added_nodes: Vec<u32>,
    pub point_cost: u32,
    pub benchmark_socket_id: Option<u32>,
    pub priority_tier: u8,
    pub barrier_reduction_per_point: f64,
    pub dps_gain_per_point: f64,
    pub ehp_gain_per_point: f64,
    pub cumulative_main_points: u32,
    pub metrics: ObjectiveMetrics,
}

/// Result of Step 3 greedy path-bundle fill (§6.10 step 3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GreedyFillResult {
    /// Final optimized, 100% legal, Tier-C-verified `BuildSpec`.
    pub spec: BuildSpec,
    pub seed: u64,
    pub benchmark_jewel_used: String,
    pub benchmark_jewel_sockets: Vec<u32>,
    pub initial_points_used: u32,
    pub final_points_used: u32,
    pub point_budget_cap: u32,
    pub initial_metrics: ObjectiveMetrics,
    pub final_metrics: ObjectiveMetrics,
    pub steps: Vec<GreedyStepRecord>,
    pub allocation_order: Vec<u32>,
    pub tier_a_evaluations: usize,
    pub tier_c_verifications: usize,
    pub tree_validation: TreeValidationReport,
}

/// Enumerates all legal Weapon Set 0 candidate path bundles (notables, keystones, and jewel
/// sockets) reachable from the spec's current Set-0 tree within `max_cost` points.
pub fn enumerate_candidate_bundles(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    engine_grants: &EngineTreeGrants,
    max_cost: u32,
    remaining_budget: u32,
    allow_keystones: bool,
    blocked_nodes: &BTreeSet<u32>,
) -> Vec<PathBundle> {
    let effective_limit = max_cost.min(remaining_budget);
    if effective_limit == 0 {
        return Vec::new();
    }

    let Some(ctx) = build_frontier_context(graph, spec, engine_grants, blocked_nodes) else {
        return Vec::new();
    };

    let bfs = bfs_from_frontier(graph, &ctx, effective_limit, allow_keystones);
    let mut bundles: Vec<PathBundle> = Vec::new();

    let mut visited_ids: Vec<u32> = bfs.dist.keys().copied().collect();
    visited_ids.sort_unstable();

    for nid in visited_ids {
        let d = bfs.dist[&nid];
        if d == 0 {
            continue;
        }
        let Some(node) = graph.resolve_node(
            nid,
            Some(&ctx.class_name),
            ctx.asc_info.map(|a| a.id.as_str()),
        ) else {
            continue;
        };

        let kind = if node.is_jewel_socket {
            CandidateTargetKind::JewelSocket
        } else if node.is_keystone {
            if !allow_keystones {
                continue;
            }
            CandidateTargetKind::Keystone
        } else if node.is_notable {
            CandidateTargetKind::Notable
        } else {
            continue;
        };

        let path_nodes = reconstruct_bundle_nodes(&bfs, nid);
        let point_cost = bundle_point_cost(graph, &path_nodes);
        if point_cost == 0 || point_cost > remaining_budget {
            continue;
        }

        let benchmark_socket_id =
            find_empty_jewel_socket_in_bundle(graph, spec, nid, &path_nodes);
        let generic_attribute_nodes: Vec<u32> = path_nodes
            .iter()
            .copied()
            .filter(|&id| graph.node(id).is_some_and(|n| n.is_generic_attribute))
            .collect();

        bundles.push(PathBundle {
            target_node_id: nid,
            target_name: node.name.clone(),
            target_kind: kind,
            nodes: path_nodes,
            generic_attribute_nodes,
            point_cost,
            benchmark_socket_id,
        });
    }

    bundles.sort_by_key(|b| b.target_node_id);
    bundles
}

/// Enumerates 1-hop small passive nodes adjacent to the current Set-0 tree (used when no notable,
/// keystone, or jewel socket fits within remaining points).
fn enumerate_adjacent_small_bundles(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    engine_grants: &EngineTreeGrants,
    remaining_budget: u32,
    blocked_nodes: &BTreeSet<u32>,
) -> Vec<PathBundle> {
    if remaining_budget == 0 {
        return Vec::new();
    }
    let Some(ctx) = build_frontier_context(graph, spec, engine_grants, blocked_nodes) else {
        return Vec::new();
    };

    let mut neighbor_ids: BTreeSet<u32> = BTreeSet::new();
    for &src in ctx.main_roots.iter().chain(ctx.alloc_main_set0.iter()) {
        for &nbr in graph.neighbors(src) {
            if !ctx.alloc_main_set0.contains(&nbr)
                && !ctx.main_roots.contains(&nbr)
                && ctx.is_traversable_for_set0(graph, nbr, false)
            {
                neighbor_ids.insert(nbr);
            }
        }
    }

    let mut bundles = Vec::new();
    for nid in neighbor_ids {
        let Some(node) = graph.resolve_node(
            nid,
            Some(&ctx.class_name),
            ctx.asc_info.map(|a| a.id.as_str()),
        ) else {
            continue;
        };
        if node.is_notable || node.is_keystone || node.is_jewel_socket {
            continue;
        }
        let nodes = vec![nid];
        let point_cost = bundle_point_cost(graph, &nodes);
        if point_cost == 0 || point_cost > remaining_budget {
            continue;
        }
        let generic_attribute_nodes = if node.is_generic_attribute {
            vec![nid]
        } else {
            Vec::new()
        };
        bundles.push(PathBundle {
            target_node_id: nid,
            target_name: node.name.clone(),
            target_kind: CandidateTargetKind::SmallPassive,
            nodes,
            generic_attribute_nodes,
            point_cost,
            benchmark_socket_id: None,
        });
    }
    bundles
}

fn fallback_attribute_for_class_name(
    graph: Option<&PassiveGraph>,
    class_name: &str,
) -> AttributeChoice {
    if let Some(g) = graph {
        return default_attribute_for_class(g, class_name);
    }
    match class_name.to_ascii_lowercase().as_str() {
        "witch" | "sorceress" | "druid" => AttributeChoice::Intelligence,
        "ranger" | "huntress" | "monk" | "shadow" => AttributeChoice::Dexterity,
        _ => AttributeChoice::Strength,
    }
}

/// Assigns Str/Dex/Int to each generic attribute travel node in `generic_nodes` by greedily
/// satisfying `base_metrics` attribute deficits (assuming +5 per travel node) and falling back
/// to `fallback` once deficits are satisfied (H19).
pub(crate) fn assign_deficit_attributes(
    generic_nodes: &[u32],
    str_deficit: f64,
    dex_deficit: f64,
    int_deficit: f64,
    fallback: AttributeChoice,
) -> BTreeMap<u32, AttributeChoice> {
    let mut out = BTreeMap::new();
    let mut rem_str = str_deficit.max(0.0);
    let mut rem_dex = dex_deficit.max(0.0);
    let mut rem_int = int_deficit.max(0.0);

    for &nid in generic_nodes {
        let choice = if rem_str > 1e-6 || rem_dex > 1e-6 || rem_int > 1e-6 {
            if rem_str >= rem_dex && rem_str >= rem_int {
                rem_str = (rem_str - 5.0).max(0.0);
                AttributeChoice::Strength
            } else if rem_dex >= rem_int {
                rem_dex = (rem_dex - 5.0).max(0.0);
                AttributeChoice::Dexterity
            } else {
                rem_int = (rem_int - 5.0).max(0.0);
                AttributeChoice::Intelligence
            }
        } else {
            fallback
        };
        out.insert(nid, choice);
    }
    out
}

fn bundle_add_nodes_and_attrs(
    bundle: &PathBundle,
    base_metrics: &ObjectiveMetrics,
    fallback: AttributeChoice,
) -> (Vec<DeltaNodeAdd>, BTreeMap<u32, AttributeChoice>) {
    let chosen_attrs = assign_deficit_attributes(
        &bundle.generic_attribute_nodes,
        base_metrics.str_deficit,
        base_metrics.dex_deficit,
        base_metrics.int_deficit,
        fallback,
    );
    let add_nodes = bundle
        .nodes
        .iter()
        .copied()
        .map(|nid| match chosen_attrs.get(&nid) {
            Some(&choice) => DeltaNodeAdd::with_attribute(nid, 0, choice.as_str()),
            None => DeltaNodeAdd::global(nid),
        })
        .collect();
    (add_nodes, chosen_attrs)
}

/// Scores a slice of candidate [`PathBundle`]s against the currently loaded boss-scoring build
/// state in `sup` using batched Tier A `delta` calls.
///
/// Whenever a bundle has `benchmark_socket_id = Some(socket_id)`, the Tier A override jointly
/// passes `add_nodes` AND `rep_slot_name = "Jewel <socket_id>"` / `rep_item_raw = benchmark.raw`
/// so empty jewel sockets (including Jewel-behind-Notable sockets) receive full credit (§6.10).
#[allow(clippy::too_many_arguments)]
pub fn score_candidate_bundles(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    keys: &OutputKeyRegistry,
    base_metrics: &ObjectiveMetrics,
    bundles: &[PathBundle],
    benchmark_jewel: Option<&BenchmarkJewelTemplate>,
    clear_scaling_ratio: Option<f64>,
    need_clear_delta: bool,
) -> Result<(Vec<ScoredBundle>, usize)> {
    score_candidate_bundles_with_context(
        sup,
        spec,
        profile,
        floors,
        keys,
        base_metrics,
        bundles,
        benchmark_jewel,
        clear_scaling_ratio,
        need_clear_delta,
        None,
        None,
    )
}

/// Context-aware Tier A candidate scorer that passes deficit-targeted attributes on generic
/// attribute travel nodes (H19) and evaluates `clear_primary` with true `enemyIsBoss = "None"`
/// (M13, H18) when `milestone_ctx` is provided.
#[allow(clippy::too_many_arguments)]
pub(crate) fn score_candidate_bundles_with_context(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    keys: &OutputKeyRegistry,
    base_metrics: &ObjectiveMetrics,
    bundles: &[PathBundle],
    benchmark_jewel: Option<&BenchmarkJewelTemplate>,
    clear_scaling_ratio: Option<f64>,
    need_clear_delta: bool,
    graph: Option<&PassiveGraph>,
    milestone_ctx: Option<&MilestoneContext>,
) -> Result<(Vec<ScoredBundle>, usize)> {
    if bundles.is_empty() {
        return Ok((Vec::new(), 0));
    }

    let primary_ws = spec.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(spec, primary_ws);
    let clear_info = find_clear_primary_group(spec);
    let has_claimed_mana = spec_has_claimed_mana_sustain(spec, profile);
    let fallback_attr = fallback_attribute_for_class_name(graph, &spec.character.class);

    let mut main_overrides: Vec<DeltaOverride> = Vec::with_capacity(bundles.len());
    let mut clear_overrides: Vec<DeltaOverride> = Vec::new();
    let mut clear_bundle_map: Vec<Option<usize>> = Vec::with_capacity(bundles.len());
    let mut chosen_attrs_per_bundle: Vec<BTreeMap<u32, AttributeChoice>> =
        Vec::with_capacity(bundles.len());

    let use_true_none_clear = milestone_ctx
        .is_some_and(|ctx| !ctx.enemy_is_boss.eq_ignore_ascii_case("None"));

    for bundle in bundles {
        let (add_nodes, chosen_attrs) =
            bundle_add_nodes_and_attrs(bundle, base_metrics, fallback_attr);
        chosen_attrs_per_bundle.push(chosen_attrs);

        let (rep_slot_name, rep_item_raw) = match (bundle.benchmark_socket_id, benchmark_jewel) {
            (Some(socket_id), Some(jewel)) => (
                Some(format!("Jewel {socket_id}")),
                Some(jewel.raw.trim().to_string()),
            ),
            _ => (None, None),
        };

        main_overrides.push(DeltaOverride {
            add_nodes: Some(add_nodes.clone()),
            rep_slot_name: rep_slot_name.clone(),
            rep_item_raw: rep_item_raw.clone(),
            weapon_set: Some(primary_ws),
            main_socket_group: Some(primary_group),
            use_full_dps: Some(true),
            ..Default::default()
        });

        let should_eval_clear = clear_info.is_some()
            && spec.objective.clear_dps_floor > 0.0
            && (need_clear_delta || bundle.target_kind == CandidateTargetKind::Keystone);

        if should_eval_clear && let Some((clear_group, clear_ws)) = clear_info {
            let c_idx = clear_overrides.len();
            clear_overrides.push(DeltaOverride {
                add_nodes: Some(add_nodes),
                rep_slot_name,
                rep_item_raw,
                weapon_set: Some(clear_ws),
                main_socket_group: Some(clear_group),
                use_full_dps: Some(false),
                skip_ehp: Some(true),
                ..Default::default()
            });
            clear_bundle_map.push(Some(c_idx));
        } else {
            clear_bundle_map.push(None);
        }
    }

    let mut total_evals = main_overrides.len();
    let main_results = sup
        .delta(&main_overrides)
        .context("Tier A delta batch failed during greedy candidate scoring")?;
    if main_results.len() != main_overrides.len() {
        bail!(
            "PoB2 worker returned {} main delta results for {} overrides",
            main_results.len(),
            main_overrides.len()
        );
    }

    let clear_results: Vec<DeltaResult> = if clear_overrides.is_empty() {
        Vec::new()
    } else if use_true_none_clear {
        let orig_boss = milestone_ctx
            .expect("milestone_ctx present when use_true_none_clear")
            .enemy_is_boss
            .clone();
        sup.mutate(MutateOp::SetConfig {
            name: "enemyIsBoss".to_string(),
            value: Some(ConfigValue::String("None".to_string())),
        })
        .context("failed to set enemyIsBoss='None' for Tier A clear_primary batch")?;

        let batch_res = sup.delta(&clear_overrides);
        let restore_res = sup.mutate(MutateOp::SetConfig {
            name: "enemyIsBoss".to_string(),
            value: Some(ConfigValue::String(orig_boss)),
        });

        let clear_res =
            batch_res.context("Tier A clear_primary delta batch failed under enemyIsBoss='None'")?;
        restore_res.context("failed to restore milestone enemyIsBoss after Tier A clear batch")?;
        total_evals += clear_overrides.len();
        clear_res
    } else {
        total_evals += clear_overrides.len();
        sup.delta(&clear_overrides)
            .context("Tier A clear_primary delta batch failed")?
    };

    if clear_results.len() != clear_overrides.len() {
        bail!(
            "PoB2 worker returned {} clear delta results for {} overrides",
            clear_results.len(),
            clear_overrides.len()
        );
    }

    let mut scored: Vec<ScoredBundle> = Vec::with_capacity(bundles.len());
    for (idx, ((bundle, clear_idx_opt), chosen_attrs)) in bundles
        .iter()
        .zip(clear_bundle_map.iter())
        .zip(chosen_attrs_per_bundle)
        .enumerate()
    {
        let main_res = &main_results[idx];
        let clear_dps_none = if let Some(c_idx) = *clear_idx_opt {
            let raw_clear = delta_combined_or_minion_dps(keys, &clear_results[c_idx])?;
            if use_true_none_clear || milestone_ctx.is_some() {
                Some(raw_clear)
            } else {
                Some(raw_clear * clear_scaling_ratio.unwrap_or(1.0))
            }
        } else if spec.objective.clear_dps_floor > 0.0 {
            Some(base_metrics.clear_primary_dps)
        } else {
            None
        };

        let metrics = evaluate_delta_objective(
            spec,
            profile,
            floors,
            keys,
            main_res,
            clear_dps_none,
            has_claimed_mana,
        )?;

        let cost = bundle.point_cost.max(1) as f64;
        let barrier_reduction_per_point =
            (base_metrics.barrier_violation - metrics.barrier_violation) / cost;
        let dps_gain_per_point =
            finite_delta(metrics.boss_full_dps, base_metrics.boss_full_dps) / cost;
        let ehp_gain_per_point = finite_delta(metrics.total_ehp, base_metrics.total_ehp) / cost;

        let priority_tier = classify_candidate_tier(
            base_metrics,
            &metrics,
            barrier_reduction_per_point,
            dps_gain_per_point,
            ehp_gain_per_point,
        );

        let joint_benchmark_jewel = match (bundle.benchmark_socket_id, benchmark_jewel) {
            (Some(_), Some(j)) => Some(j.base_name.clone()),
            _ => None,
        };

        scored.push(ScoredBundle {
            bundle: bundle.clone(),
            metrics,
            priority_tier,
            barrier_reduction_per_point,
            dps_gain_per_point,
            ehp_gain_per_point,
            joint_benchmark_jewel,
            chosen_attributes: chosen_attrs,
        });
    }

    Ok((scored, total_evals))
}

/// Runs Step 3 greedy path-bundle fill (§6.10 step 3) from a legal starting `BuildSpec` (typically
/// the Step 2 Steiner backbone).
///
/// - Enumerates candidate path bundles targeting notables, keystones, and jewel sockets within the
///   remaining Weapon Set 0 passive point budget.
/// - Jointly evaluates empty jewel sockets with a fixed benchmark rare jewel from
///   `profiles/starter_gear.toml` via Tier A `repSlotName`/`repItem` so Jewel-behind-Notable
///   sockets do not score zero.
/// - Maximizes feasibility first via guardrail barrier, then Boss `FullDPS` gain per point subject
///   to `clear_primary` meeting `objective.clear_dps_floor` with `enemyIsBoss = "None"`.
/// - Deterministic tie-breaking on node ID; re-verifies final incumbent via Tier C `load_xml` and
///   §6.4 `validate_tree`.
#[allow(clippy::too_many_arguments)]
pub fn greedy_fill(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    milestone: &MilestoneProfile,
    guardrail_profile: &GuardrailProfile,
    starter_profiles: &StarterGearProfileFile,
    keys: &OutputKeyRegistry,
    sup: &mut PobSupervisor,
    config: &GreedyFillConfig,
) -> Result<GreedyFillResult> {
    if !config.exploration_noise.is_finite()
        || !(0.0..=0.25).contains(&config.exploration_noise)
    {
        bail!(
            "invalid exploration_noise {}: must be a finite value in 0.0..=0.25",
            config.exploration_noise
        );
    }
    let milestone_ctx = milestone.to_milestone_context();
    let floors = guardrail_profile.survivability_for_milestone(&milestone.name)?;

    let mut current_spec = spec.clone();
    normalize_generic_attributes(graph, &mut current_spec);

    // Precondition: starting spec MUST be 100% legal (§6.4).
    let mut engine_grants =
        EngineTreeGrants::infer_from_tree_with_strict(graph, &current_spec, config.strict_ws_pool);
    let initial_validation =
        validate_tree(graph, &current_spec, &milestone_ctx, &engine_grants);
    if !initial_validation.legal {
        let msgs: Vec<String> = initial_validation
            .violations
            .iter()
            .map(|v| format!("[Rule {} {}] {}", v.rule, v.code.as_str(), v.message))
            .collect();
        bail!(
            "greedy_fill precondition failed: starting tree is illegal: {}",
            msgs.join("; ")
        );
    }

    let initial_points_used = initial_validation.budget.main_set0_used;
    let initial_budget_cap = compute_set0_budget_cap(&initial_validation, config.max_main_points);

    let mut tier_a_evaluations = 0usize;
    let mut tier_c_verifications = 0usize;
    let has_claimed_mana = spec_has_claimed_mana_sustain(&current_spec, guardrail_profile);

    // Load initial boss-scoring view (Tier C).
    let (mut base_metrics, mut clear_scaling_ratio) = load_and_eval_boss_view(
        sup,
        &current_spec,
        &milestone_ctx,
        guardrail_profile,
        floors,
        keys,
        has_claimed_mana,
        &mut tier_c_verifications,
    )?;
    let initial_metrics = base_metrics.clone();

    // Select fixed benchmark rare jewel from `profiles/starter_gear.toml`.
    let (bench_jewel, probe_evals) = select_fixed_benchmark_jewel(
        graph,
        &current_spec,
        &engine_grants,
        guardrail_profile,
        floors,
        starter_profiles,
        keys,
        sup,
        &base_metrics,
        config,
    )?;
    tier_a_evaluations += probe_evals;

    let mut rng = StdRng::seed_from_u64(config.seed);
    let mut steps: Vec<GreedyStepRecord> = Vec::new();
    let mut allocation_order: Vec<u32> = Vec::new();
    let mut benchmark_jewel_sockets: Vec<u32> = Vec::new();
    let mut current_validation = initial_validation;
    let mut zero_score_targets: BTreeSet<u32> = BTreeSet::new();

    loop {
        let budget_cap = compute_set0_budget_cap(&current_validation, config.max_main_points);
        let used = current_validation.budget.main_set0_used;
        let remaining = budget_cap.saturating_sub(used);
        if remaining == 0 {
            break;
        }

        let need_clear_delta = current_spec.objective.clear_dps_floor > 0.0
            && base_metrics.clear_primary_dps < current_spec.objective.clear_dps_floor * 1.25;

        // Enumerate target path bundles within `max_bundle_cost`; if empty or all candidates in
        // `max_bundle_cost` score zero, expand to `remaining` before falling back to 1-hop smalls
        // (H20).
        let primary_candidates = enumerate_candidate_bundles(
            graph,
            &current_spec,
            &engine_grants,
            config.max_bundle_cost,
            remaining,
            config.allow_keystones,
            &config.blocked_nodes,
        );

        let mut tried_targets: BTreeSet<u32> = BTreeSet::new();
        let mut chosen = score_candidates_in_chunks(
            sup,
            graph,
            &current_spec,
            &milestone_ctx,
            guardrail_profile,
            floors,
            keys,
            &base_metrics,
            primary_candidates,
            Some(&bench_jewel),
            clear_scaling_ratio,
            need_clear_delta,
            config.max_candidates_per_step,
            config.exploration_noise,
            &mut rng,
            &mut zero_score_targets,
            &mut tried_targets,
            &mut tier_a_evaluations,
        )?;

        if chosen.is_none() && config.max_bundle_cost < remaining {
            let expanded_candidates: Vec<PathBundle> = enumerate_candidate_bundles(
                graph,
                &current_spec,
                &engine_grants,
                remaining,
                remaining,
                config.allow_keystones,
                &config.blocked_nodes,
            )
            .into_iter()
            .filter(|b| !tried_targets.contains(&b.target_node_id))
            .collect();

            if !expanded_candidates.is_empty() {
                chosen = score_candidates_in_chunks(
                    sup,
                    graph,
                    &current_spec,
                    &milestone_ctx,
                    guardrail_profile,
                    floors,
                    keys,
                    &base_metrics,
                    expanded_candidates,
                    Some(&bench_jewel),
                    clear_scaling_ratio,
                    need_clear_delta,
                    config.max_candidates_per_step,
                    config.exploration_noise,
                    &mut rng,
                    &mut zero_score_targets,
                    &mut tried_targets,
                    &mut tier_a_evaluations,
                )?;
            }
        }

        // If no notable/keystone/socket bundle improved the build, try adjacent 1-hop small
        // passives (in chunks as well) before stopping.
        if chosen.is_none() && config.fill_remaining_small_nodes {
            let small_cands = enumerate_adjacent_small_bundles(
                graph,
                &current_spec,
                &engine_grants,
                remaining,
                &config.blocked_nodes,
            );
            if !small_cands.is_empty() {
                chosen = score_candidates_in_chunks(
                    sup,
                    graph,
                    &current_spec,
                    &milestone_ctx,
                    guardrail_profile,
                    floors,
                    keys,
                    &base_metrics,
                    small_cands,
                    Some(&bench_jewel),
                    clear_scaling_ratio,
                    need_clear_delta,
                    config.max_candidates_per_step,
                    config.exploration_noise,
                    &mut rng,
                    &mut zero_score_targets,
                    &mut tried_targets,
                    &mut tier_a_evaluations,
                )?;
            }
        }

        // Guard M13: when `clear_primary` wasn't evaluated in Stage A (far above floor,
        // non-keystone bundle), verify the winner with 1 true `enemyIsBoss = "None"` delta so
        // drawback nodes can never drop `clear_primary_dps` below `clear_dps_floor`.
        if let Some(ref w) = chosen
            && current_spec.objective.clear_dps_floor > 0.0
            && !need_clear_delta
            && w.bundle.target_kind != CandidateTargetKind::Keystone
            && let Some((clear_group, clear_ws)) = find_clear_primary_group(&current_spec)
        {
            let clear_res = eval_single_bundle_clear_none(
                sup,
                graph,
                &current_spec,
                &milestone_ctx,
                keys,
                &w.bundle,
                &w.chosen_attributes,
                Some(&bench_jewel),
                clear_group,
                clear_ws,
            )?;
            tier_a_evaluations += 1;
            if let Some(true_clear) = clear_res
                && true_clear + 1e-6 < current_spec.objective.clear_dps_floor
                && base_metrics.clear_primary_dps + 1e-6 >= current_spec.objective.clear_dps_floor
            {
                let mut retry_candidates = enumerate_candidate_bundles(
                    graph,
                    &current_spec,
                    &engine_grants,
                    config.max_bundle_cost.max(w.bundle.point_cost),
                    remaining,
                    config.allow_keystones,
                    &config.blocked_nodes,
                );
                retry_candidates.retain(|b| b.target_node_id != w.bundle.target_node_id);
                let mut retry_tried = BTreeSet::new();
                retry_tried.insert(w.bundle.target_node_id);
                zero_score_targets.insert(w.bundle.target_node_id);
                chosen = score_candidates_in_chunks(
                    sup,
                    graph,
                    &current_spec,
                    &milestone_ctx,
                    guardrail_profile,
                    floors,
                    keys,
                    &base_metrics,
                    retry_candidates,
                    Some(&bench_jewel),
                    clear_scaling_ratio,
                    true,
                    config.max_candidates_per_step,
                    config.exploration_noise,
                    &mut rng,
                    &mut zero_score_targets,
                    &mut retry_tried,
                    &mut tier_a_evaluations,
                )?;
            }
        }

        let Some(winner) = chosen else {
            break;
        };

        // Commit winning path bundle in BFS order from the current tree so `allocation_order`
        // prefixes remain connected (M15).
        let ordered_bundle = order_bundle_nodes_bfs(
            graph,
            &current_spec,
            &engine_grants,
            &winner.bundle.nodes,
        );
        let mut node_set: BTreeSet<u32> = current_spec.tree.nodes.iter().copied().collect();
        for nid in ordered_bundle {
            if node_set.insert(nid) {
                allocation_order.push(nid);
            }
        }
        current_spec.tree.nodes = node_set.into_iter().collect();

        // Persist Tier A chosen generic attributes BEFORE `normalize_generic_attributes` (H19)
        // so Tier C matches Tier A deficit relief.
        for (&nid, &choice) in &winner.chosen_attributes {
            set_generic_attribute_choice(&mut current_spec.tree.attributes, nid, choice);
        }
        normalize_generic_attributes(graph, &mut current_spec);

        // If the winning bundle targeted/traversed an empty jewel socket, slot the fixed
        // benchmark rare jewel so subsequent iterations and Tier C verification match Tier A!
        if let Some(socket_id) = winner.bundle.benchmark_socket_id
            && !current_spec.tree.jewels.contains_key(&socket_id)
        {
            slot_benchmark_jewel(&mut current_spec, socket_id, &bench_jewel);
            benchmark_jewel_sockets.push(socket_id);
        }

        engine_grants = EngineTreeGrants::infer_from_tree_with_strict(
            graph,
            &current_spec,
            config.strict_ws_pool,
        );
        current_validation = validate_tree(graph, &current_spec, &milestone_ctx, &engine_grants);
        if !current_validation.legal {
            let msgs: Vec<String> = current_validation
                .violations
                .iter()
                .map(|v| format!("[Rule {} {}] {}", v.rule, v.code.as_str(), v.message))
                .collect();
            bail!(
                "internal invariant violated: committing bundle target {} produced illegal tree: {}",
                winner.bundle.target_node_id,
                msgs.join("; ")
            );
        }

        // Reload updated boss-scoring state (Tier C) so next Tier A batch has zero state drift.
        let (new_metrics, new_clear_ratio) = load_and_eval_boss_view(
            sup,
            &current_spec,
            &milestone_ctx,
            guardrail_profile,
            floors,
            keys,
            has_claimed_mana,
            &mut tier_c_verifications,
        )?;
        base_metrics = new_metrics;
        clear_scaling_ratio = new_clear_ratio;

        steps.push(GreedyStepRecord {
            step: steps.len() + 1,
            target_node_id: winner.bundle.target_node_id,
            target_name: winner.bundle.target_name.clone(),
            target_kind: winner.bundle.target_kind,
            added_nodes: winner.bundle.nodes.clone(),
            point_cost: winner.bundle.point_cost,
            benchmark_socket_id: winner.bundle.benchmark_socket_id,
            priority_tier: winner.priority_tier,
            barrier_reduction_per_point: winner.barrier_reduction_per_point,
            dps_gain_per_point: winner.dps_gain_per_point,
            ehp_gain_per_point: winner.ehp_gain_per_point,
            cumulative_main_points: current_validation.budget.main_set0_used,
            metrics: base_metrics.clone(),
        });
    }

    // Final mandatory Tier C verification on the unmodified `current_spec` (with original
    // `skills[*].full_dps` flags intact!) plus exact §6.4 legality check (§6.2, M5.1).
    let final_xml = buildspec_to_xml(&current_spec, &milestone_ctx)
        .context("failed to render final greedy_fill BuildSpec to XML")?;
    let final_load = sup
        .load_xml(&final_xml)
        .context("final Tier C verification load failed (APPLIED_STATE_MISMATCH)")?;
    tier_c_verifications += 1;

    for warn in &final_load.applied_state.warnings {
        let lower = warn.to_ascii_lowercase();
        if lower.contains("passive")
            && (lower.contains("exceed") || lower.contains("too many") || lower.contains("point"))
        {
            bail!("final Tier C verification reported PoB2 passive point warning: {warn}");
        }
    }

    // Also compute final objective metrics cleanly against boss_scoring_spec if boss groups differ.
    let (final_metrics, _) = load_and_eval_boss_view(
        sup,
        &current_spec,
        &milestone_ctx,
        guardrail_profile,
        floors,
        keys,
        has_claimed_mana,
        &mut tier_c_verifications,
    )?;

    let final_points_used = current_validation.budget.main_set0_used;
    let final_budget_cap =
        compute_set0_budget_cap(&current_validation, config.max_main_points).max(initial_budget_cap);

    Ok(GreedyFillResult {
        spec: current_spec,
        seed: config.seed,
        benchmark_jewel_used: bench_jewel.base_name,
        benchmark_jewel_sockets,
        initial_points_used,
        final_points_used,
        point_budget_cap: final_budget_cap,
        initial_metrics,
        final_metrics,
        steps,
        allocation_order,
        tier_a_evaluations,
        tier_c_verifications,
        tree_validation: current_validation,
    })
}

fn compute_set0_budget_cap(
    validation: &TreeValidationReport,
    custom_max_main: Option<u32>,
) -> u32 {
    let b = &validation.budget;
    let legal_cap = if b.strict_ws_pool {
        b.total_points_cap
            .saturating_sub(b.max_weapon_set_used)
            .min(b.strict_main_set0_cap)
    } else {
        b.total_points_cap.saturating_sub(b.max_weapon_set_used)
    };
    match custom_max_main {
        Some(custom) => legal_cap.min(custom),
        None => legal_cap,
    }
}

#[allow(clippy::too_many_arguments)]
fn score_candidates_in_chunks(
    sup: &mut PobSupervisor,
    graph: &PassiveGraph,
    spec: &BuildSpec,
    milestone_ctx: &MilestoneContext,
    guardrail_profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    keys: &OutputKeyRegistry,
    base_metrics: &ObjectiveMetrics,
    mut candidates: Vec<PathBundle>,
    bench_jewel: Option<&BenchmarkJewelTemplate>,
    clear_scaling_ratio: Option<f64>,
    need_clear_delta: bool,
    max_candidates_per_step: Option<usize>,
    exploration_noise: f64,
    rng: &mut StdRng,
    zero_score_targets: &mut BTreeSet<u32>,
    tried_targets: &mut BTreeSet<u32>,
    tier_a_evaluations: &mut usize,
) -> Result<Option<ScoredBundle>> {
    if candidates.is_empty() {
        return Ok(None);
    }

    // Order fresh candidates before previously zero-scoring ones, then shortest point cost,
    // jewel sockets first, deterministic node ID (H20).
    candidates.sort_by(|a, b| {
        zero_score_targets
            .contains(&a.target_node_id)
            .cmp(&zero_score_targets.contains(&b.target_node_id))
            .then_with(|| a.point_cost.cmp(&b.point_cost))
            .then_with(|| {
                (b.target_kind == CandidateTargetKind::JewelSocket)
                    .cmp(&(a.target_kind == CandidateTargetKind::JewelSocket))
            })
            .then_with(|| a.target_node_id.cmp(&b.target_node_id))
    });

    let chunk_size = max_candidates_per_step
        .map(|c| c.max(1))
        .unwrap_or(candidates.len())
        .max(1);

    for raw_chunk in candidates.chunks(chunk_size) {
        let mut chunk: Vec<PathBundle> = raw_chunk.to_vec();
        chunk.sort_by_key(|b| b.target_node_id);
        for b in &chunk {
            tried_targets.insert(b.target_node_id);
        }

        let (scored, evals) = score_candidate_bundles_with_context(
            sup,
            spec,
            guardrail_profile,
            floors,
            keys,
            base_metrics,
            &chunk,
            bench_jewel,
            clear_scaling_ratio,
            need_clear_delta,
            Some(graph),
            Some(milestone_ctx),
        )?;
        *tier_a_evaluations += evals;

        for s in &scored {
            if s.priority_tier == 0 {
                zero_score_targets.insert(s.bundle.target_node_id);
            } else {
                zero_score_targets.remove(&s.bundle.target_node_id);
            }
        }

        if let Some(winner) = pick_best_scored_bundle(&scored, exploration_noise, rng) {
            return Ok(Some(winner.clone()));
        }
    }

    Ok(None)
}

#[allow(clippy::too_many_arguments)]
fn eval_single_bundle_clear_none(
    sup: &mut PobSupervisor,
    graph: &PassiveGraph,
    spec: &BuildSpec,
    milestone_ctx: &MilestoneContext,
    keys: &OutputKeyRegistry,
    bundle: &PathBundle,
    chosen_attributes: &BTreeMap<u32, AttributeChoice>,
    bench_jewel: Option<&BenchmarkJewelTemplate>,
    clear_group: usize,
    clear_ws: u8,
) -> Result<Option<f64>> {
    let fallback = default_attribute_for_class(graph, &spec.character.class);
    let add_nodes: Vec<DeltaNodeAdd> = bundle
        .nodes
        .iter()
        .copied()
        .map(|nid| {
            if graph.node(nid).is_some_and(|n| n.is_generic_attribute) {
                let attr = chosen_attributes.get(&nid).copied().unwrap_or(fallback);
                DeltaNodeAdd::with_attribute(nid, 0, attr.as_str())
            } else {
                DeltaNodeAdd::global(nid)
            }
        })
        .collect();
    let (rep_slot_name, rep_item_raw) = match (bundle.benchmark_socket_id, bench_jewel) {
        (Some(socket_id), Some(jewel)) => (
            Some(format!("Jewel {socket_id}")),
            Some(jewel.raw.trim().to_string()),
        ),
        _ => (None, None),
    };

    let restore_needed = !milestone_ctx.enemy_is_boss.eq_ignore_ascii_case("None");
    if restore_needed {
        sup.mutate(MutateOp::SetConfig {
            name: "enemyIsBoss".to_string(),
            value: Some(ConfigValue::String("None".to_string())),
        })
        .context("failed to set enemyIsBoss='None' for winner clear check")?;
    }

    let delta_res = sup.delta(&[DeltaOverride {
        add_nodes: Some(add_nodes),
        rep_slot_name,
        rep_item_raw,
        weapon_set: Some(clear_ws),
        main_socket_group: Some(clear_group),
        use_full_dps: Some(false),
        skip_ehp: Some(true),
        ..Default::default()
    }]);

    let restore_res = if restore_needed {
        sup.mutate(MutateOp::SetConfig {
            name: "enemyIsBoss".to_string(),
            value: Some(ConfigValue::String(milestone_ctx.enemy_is_boss.clone())),
        })
        .map(|_| ())
    } else {
        Ok(())
    };

    let results = delta_res.context("failed single clear_primary delta guard check")?;
    restore_res.context("failed to restore enemyIsBoss after winner clear guard check")?;
    let Some(first) = results.first() else {
        return Ok(None);
    };
    Ok(Some(delta_combined_or_minion_dps(keys, first)?))
}

pub(crate) fn set_generic_attribute_choice(
    attrs: &mut AttributeOverrides,
    nid: u32,
    choice: AttributeChoice,
) {
    attrs.str.retain(|&id| id != nid);
    attrs.dex.retain(|&id| id != nid);
    attrs.int.retain(|&id| id != nid);
    match choice {
        AttributeChoice::Strength => attrs.str.push(nid),
        AttributeChoice::Dexterity => attrs.dex.push(nid),
        AttributeChoice::Intelligence => attrs.int.push(nid),
    }
}

pub(crate) fn order_bundle_nodes_bfs(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    engine_grants: &EngineTreeGrants,
    bundle_nodes: &[u32],
) -> Vec<u32> {
    if bundle_nodes.len() <= 1 {
        return bundle_nodes.to_vec();
    }
    let mut remaining: BTreeSet<u32> = bundle_nodes.iter().copied().collect();
    let mut seeds: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&id| {
            graph
                .node(id)
                .is_some_and(|n| n.ascendancy_id.is_none() && !n.is_blighted)
        })
        .collect();
    if let Some(cls) = graph.class(&spec.character.class) {
        seeds.insert(cls.start_node_id);
    }
    for &alt in &engine_grants.alternate_class_start_nodes {
        if graph.node(alt).is_some_and(PassiveNode::is_class_start) {
            seeds.insert(alt);
        }
    }

    let mut queue: VecDeque<u32> = seeds.into_iter().collect();
    let mut ordered: Vec<u32> = Vec::with_capacity(remaining.len());

    while let Some(u) = queue.pop_front() {
        let mut nbrs: Vec<u32> = graph.neighbors(u).to_vec();
        nbrs.sort_unstable();
        for v in nbrs {
            if remaining.remove(&v) {
                ordered.push(v);
                queue.push_back(v);
            }
        }
    }
    for leftover in remaining {
        ordered.push(leftover);
    }
    ordered
}

#[allow(clippy::too_many_arguments)]
fn load_and_eval_boss_view(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    milestone_ctx: &MilestoneContext,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    keys: &OutputKeyRegistry,
    has_claimed_mana: bool,
    tier_c_counter: &mut usize,
) -> Result<(ObjectiveMetrics, Option<f64>)> {
    let boss_spec = boss_scoring_spec(spec);
    let xml = buildspec_to_xml(&boss_spec, milestone_ctx)
        .context("failed to render boss-scoring BuildSpec XML")?;
    sup.load_xml(&xml)
        .context("failed to load boss-scoring BuildSpec XML into PoB2")?;
    *tier_c_counter += 1;

    let primary_ws = boss_spec.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(&boss_spec, primary_ws);
    let eval_out = sup
        .eval(Some(primary_ws), Some(primary_group))
        .context("failed to evaluate boss-scoring view in PoB2")?;

    let (clear_none_dps, clear_ratio) = if spec.objective.clear_dps_floor > 0.0 {
        match measure_clear_primary_none_dps(sup, &boss_spec, milestone_ctx, keys)? {
            Some((none_dps, boss_dps)) => {
                let ratio = if boss_dps > 1e-9 {
                    Some(none_dps / boss_dps)
                } else {
                    Some(1.0)
                };
                (Some(none_dps), ratio)
            }
            None => (None, None),
        }
    } else {
        (None, None)
    };

    let metrics = evaluate_eval_objective(
        &boss_spec,
        profile,
        floors,
        keys,
        &eval_out,
        clear_none_dps,
        has_claimed_mana,
    )?;

    Ok((metrics, clear_ratio))
}

#[allow(clippy::too_many_arguments)]
fn select_fixed_benchmark_jewel(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    engine_grants: &EngineTreeGrants,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    starter_profiles: &StarterGearProfileFile,
    keys: &OutputKeyRegistry,
    sup: &mut PobSupervisor,
    base_metrics: &ObjectiveMetrics,
    config: &GreedyFillConfig,
) -> Result<(BenchmarkJewelTemplate, usize)> {
    if let Some(ref explicit) = config.benchmark_jewel {
        let j = starter_profiles
            .benchmark_jewel_for_base(explicit)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "profiles/starter_gear.toml has no benchmark jewel matching '{explicit}'"
                )
            })?;
        return Ok((j.clone(), 0));
    }

    if starter_profiles.benchmark_jewels.is_empty() {
        bail!("profiles/starter_gear.toml defines no benchmark_jewels");
    }

    // Find the nearest unallocated main-tree jewel socket to probe all fixed benchmark jewels
    // (`emerald`, `ruby`, `sapphire`) directly in PoB2 (3 Tier A deltas total).
    let probe_socket = find_nearest_unallocated_jewel_socket(
        graph,
        spec,
        engine_grants,
        &config.blocked_nodes,
    );

    if let Some(socket_id) = probe_socket {
        let primary_ws = spec.character.weapon_set.clamp(1, 3);
        let primary_group = primary_skill_group_for_ws(spec, primary_ws);
        let has_claimed_mana = spec_has_claimed_mana_sustain(spec, profile);

        let jewel_list: Vec<(&String, &BenchmarkJewelTemplate)> =
            starter_profiles.benchmark_jewels.iter().collect();

        let overrides: Vec<DeltaOverride> = jewel_list
            .iter()
            .map(|(_, j)| DeltaOverride {
                add_nodes: Some(vec![DeltaNodeAdd::global(socket_id)]),
                rep_slot_name: Some(format!("Jewel {socket_id}")),
                rep_item_raw: Some(j.raw.trim().to_string()),
                weapon_set: Some(primary_ws),
                main_socket_group: Some(primary_group),
                use_full_dps: Some(true),
                ..Default::default()
            })
            .collect();

        let probe_count = overrides.len();
        let results = sup
            .delta(&overrides)
            .context("failed to probe benchmark rare jewels from starter_gear.toml")?;

        let mut best_idx = 0usize;
        let mut best_key: Option<(u8, f64, f64, f64)> = None;

        for (idx, delta_res) in results.iter().enumerate() {
            let m = evaluate_delta_objective(
                spec,
                profile,
                floors,
                keys,
                delta_res,
                if spec.objective.clear_dps_floor > 0.0 {
                    Some(base_metrics.clear_primary_dps)
                } else {
                    None
                },
                has_claimed_mana,
            )?;
            let br = base_metrics.barrier_violation - m.barrier_violation;
            let dps = finite_delta(m.boss_full_dps, base_metrics.boss_full_dps);
            let ehp = finite_delta(m.total_ehp, base_metrics.total_ehp);
            let tier = classify_candidate_tier(base_metrics, &m, br, dps, ehp);
            let cand_key = (tier, br, dps, ehp);

            let better = match best_key {
                None => true,
                Some(prev) => compare_probe_keys(cand_key, prev) == Ordering::Greater,
            };
            if better {
                best_key = Some(cand_key);
                best_idx = idx;
            }
        }

        // If all 3 benchmark jewels produced zero gain, fall back to class primary attribute.
        if best_key.is_some_and(|(tier, _, _, _)| tier > 0) {
            return Ok((jewel_list[best_idx].1.clone(), probe_count));
        }
        return Ok((
            fallback_benchmark_jewel_for_class(graph, &spec.character.class, starter_profiles)?,
            probe_count,
        ));
    }

    Ok((
        fallback_benchmark_jewel_for_class(graph, &spec.character.class, starter_profiles)?,
        0,
    ))
}

fn compare_probe_keys(a: (u8, f64, f64, f64), b: (u8, f64, f64, f64)) -> Ordering {
    a.0.cmp(&b.0)
        .then_with(|| cmp_f64_desc_safe(a.1, b.1))
        .then_with(|| cmp_f64_desc_safe(a.2, b.2))
        .then_with(|| cmp_f64_desc_safe(a.3, b.3))
}

fn fallback_benchmark_jewel_for_class(
    graph: &PassiveGraph,
    class_name: &str,
    starter_profiles: &StarterGearProfileFile,
) -> Result<BenchmarkJewelTemplate> {
    let key = match default_attribute_for_class(graph, class_name) {
        AttributeChoice::Strength => "ruby",
        AttributeChoice::Dexterity => "emerald",
        AttributeChoice::Intelligence => "sapphire",
    };
    starter_profiles
        .benchmark_jewel_for_base(key)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("starter_gear.toml missing benchmark jewel '{key}'"))
}

fn find_nearest_unallocated_jewel_socket(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    engine_grants: &EngineTreeGrants,
    blocked_nodes: &BTreeSet<u32>,
) -> Option<u32> {
    let ctx = build_frontier_context(graph, spec, engine_grants, blocked_nodes)?;
    let bfs = bfs_from_frontier(graph, &ctx, 40, false);

    let mut best: Option<(u32, u32)> = None;
    for (&nid, &d) in &bfs.dist {
        if d > 0
            && !spec.tree.jewels.contains_key(&nid)
            && graph.node(nid).is_some_and(|n| n.is_jewel_socket)
        {
            match best {
                None => best = Some((d, nid)),
                Some((bd, bnid)) if (d, nid) < (bd, bnid) => best = Some((d, nid)),
                _ => {}
            }
        }
    }
    best.map(|(_, nid)| nid)
}

fn slot_benchmark_jewel(
    spec: &mut BuildSpec,
    socket_id: u32,
    bench_jewel: &BenchmarkJewelTemplate,
) {
    let base_key = format!("benchmark-jewel-{socket_id}");
    let mut item_key = base_key.clone();
    let mut suffix = 2u32;
    while spec.items.iter().any(|it| it.key == item_key) {
        item_key = format!("{base_key}-{suffix}");
        suffix += 1;
    }

    spec.items.push(ItemSpec {
        key: item_key.clone(),
        slot: None,
        raw: bench_jewel.raw.trim().to_string(),
        active: false,
        note: Some(format!(
            "Fixed benchmark rare jewel ({}) from profiles/starter_gear.toml",
            bench_jewel.base_name
        )),
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
    });
    spec.tree.jewels.insert(socket_id, item_key);
}

fn classify_candidate_tier(
    base: &ObjectiveMetrics,
    cand: &ObjectiveMetrics,
    barrier_red_pp: f64,
    dps_gain_pp: f64,
    ehp_gain_pp: f64,
) -> u8 {
    if base.feasible {
        if !cand.feasible {
            return 0;
        }
        if dps_gain_pp > SCORE_EPS {
            4
        } else if dps_gain_pp >= -SCORE_EPS && ehp_gain_pp > SCORE_EPS {
            2
        } else {
            0
        }
    } else if cand.feasible {
        5
    } else if barrier_red_pp > SCORE_EPS {
        4
    } else if cand.barrier_violation <= base.barrier_violation + SCORE_EPS {
        if dps_gain_pp > SCORE_EPS {
            3
        } else if dps_gain_pp >= -SCORE_EPS && ehp_gain_pp > SCORE_EPS {
            1
        } else {
            0
        }
    } else {
        0
    }
}

fn pick_best_scored_bundle<'a>(
    scored: &'a [ScoredBundle],
    exploration_noise: f64,
    rng: &mut StdRng,
) -> Option<&'a ScoredBundle> {
    let noise = exploration_noise.clamp(0.0, 0.25);

    let mut best: Option<(&'a ScoredBundle, u8, f64, f64, f64)> = None;
    for cand in scored {
        if cand.priority_tier == 0 {
            continue;
        }
        let perturb = |v: f64, r: &mut StdRng| -> f64 {
            if noise > 0.0 {
                v + v.abs() * r.random_range(-noise..=noise)
            } else {
                v
            }
        };

        let (primary, secondary, tertiary) = match cand.priority_tier {
            5 => (
                perturb(cand.dps_gain_per_point, rng),
                cand.barrier_reduction_per_point,
                cand.ehp_gain_per_point,
            ),
            4 if cand.barrier_reduction_per_point > SCORE_EPS => (
                perturb(cand.barrier_reduction_per_point, rng),
                cand.dps_gain_per_point,
                cand.ehp_gain_per_point,
            ),
            4 | 3 => (
                perturb(cand.dps_gain_per_point, rng),
                cand.ehp_gain_per_point,
                cand.barrier_reduction_per_point,
            ),
            _ => (
                perturb(cand.ehp_gain_per_point, rng),
                cand.dps_gain_per_point,
                cand.barrier_reduction_per_point,
            ),
        };

        let is_better = match best {
            None => true,
            Some((prev, prev_tier, p1, p2, p3)) => {
                match cand.priority_tier.cmp(&prev_tier) {
                    Ordering::Greater => true,
                    Ordering::Less => false,
                    Ordering::Equal => match cmp_f64_with_eps(primary, p1, SCORE_EPS) {
                        Ordering::Greater => true,
                        Ordering::Less => false,
                        Ordering::Equal => match cmp_f64_with_eps(secondary, p2, SCORE_EPS) {
                            Ordering::Greater => true,
                            Ordering::Less => false,
                            Ordering::Equal => match cmp_f64_with_eps(tertiary, p3, SCORE_EPS) {
                                Ordering::Greater => true,
                                Ordering::Less => false,
                                // §6.10 step 3: strict deterministic tie-break on lowest node ID.
                                Ordering::Equal => {
                                    cand.bundle.target_node_id < prev.bundle.target_node_id
                                }
                            },
                        },
                    },
                }
            }
        };

        if is_better {
            best = Some((cand, cand.priority_tier, primary, secondary, tertiary));
        }
    }

    best.map(|(b, _, _, _, _)| b)
}

fn cmp_f64_desc_safe(a: f64, b: f64) -> Ordering {
    let fa = if a.is_nan() { f64::NEG_INFINITY } else { a };
    let fb = if b.is_nan() { f64::NEG_INFINITY } else { b };
    fa.total_cmp(&fb)
}

fn cmp_f64_with_eps(a: f64, b: f64, eps: f64) -> Ordering {
    let fa = if a.is_nan() { f64::NEG_INFINITY } else { a };
    let fb = if b.is_nan() { f64::NEG_INFINITY } else { b };
    if (fa - fb).abs() <= eps {
        Ordering::Equal
    } else if fa > fb {
        Ordering::Greater
    } else {
        Ordering::Less
    }
}

struct FrontierContext<'a> {
    class_name: String,
    asc_info: Option<&'a AscendancyTreeInfo>,
    main_roots: BTreeSet<u32>,
    alloc_main_set0: BTreeSet<u32>,
    ws_non_zero: BTreeSet<u32>,
    all_allocated_and_roots: BTreeSet<u32>,
    variants: &'a BTreeMap<u32, u32>,
    blocked_nodes: &'a BTreeSet<u32>,
}

impl<'a> FrontierContext<'a> {
    fn is_traversable_for_set0(
        &self,
        graph: &PassiveGraph,
        nid: u32,
        allow_keystones: bool,
    ) -> bool {
        let Some(node) = graph.node(nid) else {
            return false;
        };
        if node.ascendancy_id.is_some()
            || node.is_unallocatable()
            || node.is_blighted
            || node.is_start_node()
            || node.is_multiple_choice_variant
            || node.is_multiple_choice_option
            || self.ws_non_zero.contains(&nid)
            || self.blocked_nodes.contains(&nid)
        {
            return false;
        }
        if node.is_keystone && !allow_keystones {
            return false;
        }
        if let Some(ref req_asc) = node.unlock_constraint_ascendancy
            && self
                .asc_info
                .is_none_or(|a| a.id != *req_asc && a.base_ascendancy_id != *req_asc)
        {
            return false;
        }
        if let Some(VariantRequirement {
            parent_node_id,
            effect_id,
        }) = node.variant_requirement
            && (!self.all_allocated_and_roots.contains(&parent_node_id)
                || self.variants.get(&parent_node_id).copied() != Some(effect_id))
        {
            return false;
        }
        node.unlock_constraint_nodes
            .iter()
            .all(|req| self.all_allocated_and_roots.contains(req))
    }
}

fn build_frontier_context<'a>(
    graph: &'a PassiveGraph,
    spec: &'a BuildSpec,
    engine_grants: &EngineTreeGrants,
    blocked_nodes: &'a BTreeSet<u32>,
) -> Option<FrontierContext<'a>> {
    let class_info = graph.class(&spec.character.class)?;
    let asc_info = if spec.character.ascendancy.is_empty() {
        None
    } else {
        graph
            .ascendancy(&spec.character.ascendancy)
            .filter(|a| a.class_name == class_info.name)
    };

    let mut main_roots: BTreeSet<u32> = BTreeSet::new();
    main_roots.insert(class_info.start_node_id);
    for &alt in &engine_grants.alternate_class_start_nodes {
        if graph.node(alt).is_some_and(PassiveNode::is_class_start) {
            main_roots.insert(alt);
        }
    }

    let ws_non_zero: BTreeSet<u32> = spec
        .tree
        .weapon_set_1
        .iter()
        .chain(spec.tree.weapon_set_2.iter())
        .chain(spec.tree.weapon_set_3.iter())
        .copied()
        .collect();

    let alloc_main_set0: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&id| {
            !ws_non_zero.contains(&id)
                && graph.node(id).is_some_and(|n| {
                    n.ascendancy_id.is_none() && !n.is_start_node() && !n.is_blighted
                })
        })
        .collect();

    let mut all_allocated_and_roots: BTreeSet<u32> = BTreeSet::new();
    all_allocated_and_roots.extend(main_roots.iter().copied());
    if let Some(asc) = asc_info {
        all_allocated_and_roots.insert(asc.start_node_id);
    }
    all_allocated_and_roots.extend(spec.tree.nodes.iter().copied());
    all_allocated_and_roots.extend(ws_non_zero.iter().copied());

    Some(FrontierContext {
        class_name: class_info.name.clone(),
        asc_info,
        main_roots,
        alloc_main_set0,
        ws_non_zero,
        all_allocated_and_roots,
        variants: &spec.tree.variants,
        blocked_nodes,
    })
}

struct FrontierBfs {
    dist: HashMap<u32, u32>,
    parent: HashMap<u32, u32>,
}

fn bfs_from_frontier(
    graph: &PassiveGraph,
    ctx: &FrontierContext<'_>,
    max_depth: u32,
    allow_keystones: bool,
) -> FrontierBfs {
    let mut dist: HashMap<u32, u32> = HashMap::new();
    let mut parent: HashMap<u32, u32> = HashMap::new();
    let mut queue: VecDeque<u32> = VecDeque::new();

    let mut seeds: BTreeSet<u32> = BTreeSet::new();
    seeds.extend(ctx.main_roots.iter().copied());
    seeds.extend(ctx.alloc_main_set0.iter().copied());

    for s in seeds {
        dist.insert(s, 0);
        queue.push_back(s);
    }

    while let Some(u) = queue.pop_front() {
        let du = dist[&u];
        if du >= max_depth {
            continue;
        }
        // Never traverse through an unallocated keystone to reach nodes beyond it.
        if du > 0 && graph.node(u).is_some_and(|n| n.is_keystone) {
            continue;
        }
        for &v in graph.neighbors(u) {
            if dist.contains_key(&v) {
                continue;
            }
            if !ctx.is_traversable_for_set0(graph, v, allow_keystones) {
                continue;
            }
            dist.insert(v, du + 1);
            parent.insert(v, u);
            if !graph.node(v).is_some_and(|n| n.is_keystone) {
                queue.push_back(v);
            }
        }
    }

    FrontierBfs { dist, parent }
}

fn reconstruct_bundle_nodes(bfs: &FrontierBfs, target: u32) -> Vec<u32> {
    let mut nodes: Vec<u32> = Vec::new();
    let mut curr = target;
    while bfs.dist.get(&curr).copied().unwrap_or(0) > 0 {
        nodes.push(curr);
        match bfs.parent.get(&curr) {
            Some(&prev) => curr = prev,
            None => break,
        }
    }
    nodes.sort_unstable();
    nodes.dedup();
    nodes
}

fn bundle_point_cost(graph: &PassiveGraph, nodes: &[u32]) -> u32 {
    nodes
        .iter()
        .filter(|&&nid| graph.node(nid).is_some_and(|n| !n.is_free && !n.is_start_node()))
        .count() as u32
}

fn find_empty_jewel_socket_in_bundle(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    target_node_id: u32,
    bundle_nodes: &[u32],
) -> Option<u32> {
    if graph
        .node(target_node_id)
        .is_some_and(|n| n.is_jewel_socket)
        && !spec.tree.jewels.contains_key(&target_node_id)
    {
        return Some(target_node_id);
    }
    bundle_nodes.iter().copied().find(|&nid| {
        graph.node(nid).is_some_and(|n| n.is_jewel_socket)
            && !spec.tree.jewels.contains_key(&nid)
    })
}
