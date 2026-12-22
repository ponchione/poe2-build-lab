use std::collections::BTreeMap;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::guardrails::{GuardrailProfile, OutputKeyRegistry, SurvivabilityFloors};
use crate::pob::protocol::lookup_output_f64;
use crate::pob::{EvalOutput, OutputScalar};

use super::greedy::spec_has_claimed_life_sustain;
use super::output_proj::{Pass4DeficitInputs, compute_pass4_deficits, validate_objective_keys};

use crate::guardrails::types::{has_mind_over_matter_spec, is_chaos_inoculation};

pub(crate) const SCORE_EPS: f64 = 1e-9;
pub(crate) const PRUNE_DPS_LOSS_TOL: f64 = 0.005;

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
    #[serde(with = "crate::guardrails::json_f64")]
    pub chaos_max_hit: f64,
    pub life: f64,
    pub energy_shield: f64,
    pub spirit_unreserved: f64,
    pub mana_unreserved: f64,
    pub str_deficit: f64,
    pub dex_deficit: f64,
    pub int_deficit: f64,
}

/// Slice of raw PoB2 outputs (from [`EvalOutput`] or [`DeltaResult`]) scored by the objective.
#[derive(Clone, Copy)]
pub struct ObjectiveOutputs<'a> {
    pub outputs: &'a BTreeMap<String, OutputScalar>,
    pub non_finite: &'a BTreeMap<String, String>,
    pub minion_outputs: Option<&'a BTreeMap<String, OutputScalar>>,
}

/// Pre-computed sustain and validation flags for hot-path objective scoring.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ObjectiveFlags {
    pub(crate) clear_primary_dps_none: Option<f64>,
    pub(crate) has_claimed_mana_sustain: bool,
    pub(crate) has_claimed_life_sustain: bool,
    pub(crate) keys_validated: bool,
}

/// Evaluates the §6.10 feasibility barrier and objective metrics from raw PoB2 output maps
/// (`EvalOutput` or `DeltaResult`), using strictly verified keys from `keys`.
pub fn evaluate_outputs_objective(
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    keys: &OutputKeyRegistry,
    out: ObjectiveOutputs<'_>,
    clear_primary_dps_none: Option<f64>,
    has_claimed_mana_sustain: bool,
) -> Result<ObjectiveMetrics> {
    let has_claimed_life_sustain = spec_has_claimed_life_sustain(spec, profile);
    evaluate_outputs_objective_fast(
        spec,
        profile,
        floors,
        keys,
        out,
        ObjectiveFlags {
            clear_primary_dps_none,
            has_claimed_mana_sustain,
            has_claimed_life_sustain,
            keys_validated: false,
        },
    )
}

pub(crate) fn evaluate_outputs_objective_fast(
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    keys: &OutputKeyRegistry,
    out: ObjectiveOutputs<'_>,
    flags: ObjectiveFlags,
) -> Result<ObjectiveMetrics> {
    if !flags.keys_validated {
        validate_objective_keys(keys)?;
    }
    let req = |k: &str| -> Result<f64> {
        lookup_output_f64(out.outputs, out.non_finite, k).ok_or_else(|| {
            anyhow::anyhow!("required verified PoB2 output key '{k}' is missing from engine output")
        })
    };
    let opt_raw = |k: &str| lookup_output_f64(out.outputs, out.non_finite, k);
    let opt = |k: &str| -> f64 { opt_raw(k).unwrap_or(0.0) };
    let req_fb = |p: &str, f: &str| -> Result<f64> {
        lookup_output_f64(out.outputs, out.non_finite, p)
            .or_else(|| lookup_output_f64(out.outputs, out.non_finite, f))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "required verified PoB2 output key '{p}' (and fallback '{f}') missing"
                )
            })
    };

    let full_dps = opt("FullDPS");
    let player_combined_dps = opt("CombinedDPS");
    let combined_dps = if player_combined_dps > 1e-9 {
        player_combined_dps
    } else if let Some(m) = out.minion_outputs {
        ["CombinedDPS", "TotalDPS", "TotalDotDPS", "AverageDamage"]
            .into_iter()
            .find_map(|k| {
                m.get(k)
                    .and_then(OutputScalar::as_f64)
                    .filter(|v| v.is_finite() && *v > 1e-9)
            })
            .unwrap_or(0.0)
    } else {
        player_combined_dps
    };
    let boss_full_dps = if full_dps > 1e-9 {
        full_dps
    } else {
        combined_dps
    };

    let phys_max_hit = req("PhysicalMaximumHitTaken")?;
    let fire_max_hit = req("FireMaximumHitTaken")?;
    let cold_max_hit = req("ColdMaximumHitTaken")?;
    let light_max_hit = req("LightningMaximumHitTaken")?;
    let chaos_max_hit = req("ChaosMaximumHitTaken")?;
    let min_elem_max_hit = fire_max_hit.min(cold_max_hit).min(light_max_hit);

    let fire_res = req("FireResist")?;
    let cold_res = req("ColdResist")?;
    let light_res = req("LightningResist")?;
    let chaos_res = req("ChaosResist")?;

    let fire_overcap = req("FireResistOverCap")?;
    let cold_overcap = req("ColdResistOverCap")?;
    let light_overcap = req("LightningResistOverCap")?;

    let missing_fire = req("MissingFireResist")?;
    let missing_cold = req("MissingColdResist")?;
    let missing_light = req("MissingLightningResist")?;
    let missing_chaos = req("MissingChaosResist")?;

    let total_ehp = req("TotalEHP")?;
    let life = req("Life")?;
    let life_unreserved = opt_raw("LifeUnreserved").unwrap_or(life);
    let energy_shield = req("EnergyShield")?;

    let life_regen = opt("LifeRegenRecovery");
    let es_regen = opt("EnergyShieldRegenRecovery");
    let life_leech = opt("LifeLeechRateTotal");
    let es_leech = opt("EnergyShieldLeechRateTotal");
    let life_on_hit = opt("LifeOnHitRate");
    let es_on_hit = opt("EnergyShieldOnHitRate");
    let mana_on_hit = opt("ManaOnHitRate");
    let ward = opt("Ward");
    let ward_regen = opt("WardRegenRecovery");

    let spirit_unreserved = req("SpiritUnreserved")?;
    let mana = opt("Mana");
    let mana_unreserved = opt("ManaUnreserved");
    let unreserved_nightguard = opt_raw("UnreservedNightguard");

    let str_val = req("Str")?;
    let dex_val = req("Dex")?;
    let int_val = req("Int")?;
    let req_str = req_fb("ReqStr", "ReqStrString")?;
    let req_dex = req_fb("ReqDex", "ReqDexString")?;
    let req_int = req_fb("ReqInt", "ReqIntString")?;

    let mana_cost = opt("ManaPerSecondCost");
    let mana_regen = opt("ManaRegenRecovery");
    let mana_leech = opt("ManaLeechRateTotal");
    let life_per_second_cost = opt("LifePerSecondCost");
    let es_per_second_cost = opt("ESPerSecondCost");
    let ward_per_second_cost = opt("WardPerSecondCost");
    let eternal_life_warning = matches!(
        out.outputs.get("EternalLifeWarning"),
        Some(OutputScalar::Bool(true))
    );

    let ci = is_chaos_inoculation(life, chaos_max_hit, chaos_res, missing_chaos);
    let has_mom = opt_raw("sharedMindOverMatter")
        .map_or_else(|| has_mind_over_matter_spec(spec), |v| v > 0.0);
    let (mom_mana, mom_recovery) = if has_mom {
        (
            mana.max(0.0),
            (mana_regen + mana_leech + mana_on_hit).max(0.0),
        )
    } else {
        (0.0, 0.0)
    };

    let (resist_deficit, max_hit_deficit, recovery_deficit) = compute_pass4_deficits(
        &Pass4DeficitInputs {
            ci,
            fire_res,
            cold_res,
            light_res,
            chaos_res,
            fire_overcap,
            cold_overcap,
            light_overcap,
            missing_fire,
            missing_cold,
            missing_light,
            missing_chaos,
            phys_max_hit,
            fire_max_hit,
            cold_max_hit,
            light_max_hit,
            chaos_max_hit,
            life,
            energy_shield,
            life_regen,
            es_regen,
            es_recharge: opt("EnergyShieldRecharge"),
            life_leech,
            es_leech,
            life_recoup: opt("LifeRecoupRecoveryAvg"),
            es_recoup: opt("EnergyShieldRecoupRecoveryAvg"),
            life_on_hit,
            es_on_hit,
            life_flask: opt("LifeFlaskRecovery"),
            ward,
            ward_regen,
            mom_mana,
            mom_recovery,
        },
        floors,
        true,
    );

    let res_cfg = &profile.resources;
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
    if res_cfg.require_mana_sustain && !flags.has_claimed_mana_sustain && mana_cost > 1e-6 {
        let mana_recovery = mana_regen + mana_leech + mana_on_hit.max(0.0);
        if mana_recovery + 1e-6 < mana_cost {
            resource_deficit += (mana_cost - mana_recovery) / mana_cost;
        }
    }
    if !ci && life > 1.0 + 1e-6 && life_unreserved <= 1e-6 {
        resource_deficit += 1.0 + (-life_unreserved).max(0.0) / life.max(100.0);
    }
    if let Some(ng) = unreserved_nightguard
        && ng < -1e-6
    {
        resource_deficit += (-ng) / 100.0;
    }
    if eternal_life_warning {
        resource_deficit += 10.0;
    }
    if ci && life_per_second_cost > 1e-6 {
        resource_deficit += 10.0 + life_per_second_cost;
    } else if res_cfg.require_mana_sustain
        && !flags.has_claimed_life_sustain
        && life_per_second_cost > 1e-6
    {
        let life_recovery = life_regen + life_leech + life_on_hit.max(0.0);
        if life_recovery + 1e-6 < life_per_second_cost {
            resource_deficit += (life_per_second_cost - life_recovery) / life_per_second_cost;
        }
    }
    if res_cfg.require_mana_sustain {
        let es_rec = es_regen + es_leech + es_on_hit.max(0.0);
        for (pool, rec, cost) in [
            (energy_shield, es_rec, es_per_second_cost),
            (ward, ward_regen, ward_per_second_cost),
        ] {
            if cost > 1e-6 {
                resource_deficit += if pool <= 1e-6 {
                    1.0 + ((cost - rec).max(0.0) / cost)
                } else if rec + 1e-6 < cost {
                    (cost - rec) / cost
                } else {
                    0.0
                };
            }
        }
    }

    let clear_dps_floor = spec.objective.clear_dps_floor.max(0.0);
    let clear_primary_dps = flags.clear_primary_dps_none.unwrap_or(combined_dps);
    let clear_dps_deficit = if clear_dps_floor > 0.0 && clear_primary_dps + 1e-6 < clear_dps_floor {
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

impl<'a> ObjectiveOutputs<'a> {
    pub(crate) fn from_eval(eval: &'a EvalOutput) -> Self {
        Self {
            outputs: &eval.outputs,
            non_finite: &eval.non_finite_outputs,
            minion_outputs: eval.minion_outputs.as_ref(),
        }
    }

    pub(crate) fn from_delta(delta: &'a crate::pob::DeltaResult) -> Self {
        Self {
            outputs: &delta.outputs,
            non_finite: &delta.non_finite_outputs,
            minion_outputs: delta.minion_outputs.as_ref(),
        }
    }
}

impl ObjectiveMetrics {
    /// Per-term barrier changes (`after - self`), keeping magnitudes above 0.0005 rounded to 3 decimals.
    pub fn barrier_term_changes(&self, after: &ObjectiveMetrics) -> BTreeMap<String, f64> {
        let mut out = BTreeMap::new();
        for (name, before_v, after_v) in [
            ("resist", self.resist_deficit, after.resist_deficit),
            ("max_hit", self.max_hit_deficit, after.max_hit_deficit),
            ("recovery", self.recovery_deficit, after.recovery_deficit),
            ("resource", self.resource_deficit, after.resource_deficit),
            ("clear", self.clear_dps_deficit, after.clear_dps_deficit),
        ] {
            let diff = after_v - before_v;
            if diff.is_finite() && diff.abs() > 0.0005 {
                let rounded = (diff * 1000.0).round() / 1000.0;
                out.insert(name.to_string(), if rounded == 0.0 { 0.0 } else { rounded });
            }
        }
        out
    }

    /// Total Str, Dex, and Int missing for equipped items and gems.
    pub(crate) fn attribute_shortfall(&self) -> f64 {
        self.str_deficit + self.dex_deficit + self.int_deficit
    }

    /// Attribute shortfall changes (`after - self`), keeping magnitudes >= 1 rounded to whole numbers.
    pub fn attribute_shortfall_changes(&self, after: &ObjectiveMetrics) -> BTreeMap<String, f64> {
        let mut out = BTreeMap::new();
        for (name, before_v, after_v) in [
            ("str", self.str_deficit, after.str_deficit),
            ("dex", self.dex_deficit, after.dex_deficit),
            ("int", self.int_deficit, after.int_deficit),
        ] {
            let diff = after_v - before_v;
            if diff.is_finite() && diff.abs() >= 1.0 {
                let rounded = diff.round();
                out.insert(name.to_string(), if rounded == 0.0 { 0.0 } else { rounded });
            }
        }
        out
    }
}
