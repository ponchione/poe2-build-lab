use anyhow::{Result, bail};

use crate::guardrails::types::is_chaos_inoculation;
use crate::guardrails::{OutputKeyRegistry, SurvivabilityFloors};
use crate::optimizer::greedy::{delta_combined_or_minion_dps, eval_combined_or_minion_dps};
use crate::pob::{DeltaRequestOptions, DeltaResult, EvalOutput};

pub(super) const WS_SNAPSHOT_OUTPUT_KEYS: &[&str] = &[
    "CombinedDPS",
    "TotalDPS",
    "TotalDotDPS",
    "AverageDamage",
    "TotalEHP",
    "PhysicalMaximumHitTaken",
    "FireMaximumHitTaken",
    "ColdMaximumHitTaken",
    "LightningMaximumHitTaken",
    "ChaosMaximumHitTaken",
    "FireResist",
    "ColdResist",
    "LightningResist",
    "ChaosResist",
    "FireResistOverCap",
    "ColdResistOverCap",
    "LightningResistOverCap",
    "MissingFireResist",
    "MissingColdResist",
    "MissingLightningResist",
    "MissingChaosResist",
    "Life",
    "EnergyShield",
    "LifeRegenRecovery",
    "EnergyShieldRegenRecovery",
    "LifeLeechRateTotal",
    "EnergyShieldLeechRateTotal",
    "LifeFlaskRecovery",
    "SpiritUnreserved",
    "ManaUnreserved",
    "Str",
    "Dex",
    "Int",
    "ReqStr",
    "ReqStrString",
    "ReqDex",
    "ReqDexString",
    "ReqInt",
    "ReqIntString",
    "ManaPerSecondCost",
    "ManaRegenRecovery",
    "ManaLeechRateTotal",
    "LifePerSecondCost",
];

pub(super) fn ws_delta_options() -> DeltaRequestOptions<'static> {
    DeltaRequestOptions {
        output_keys: Some(WS_SNAPSHOT_OUTPUT_KEYS),
        include_skill_dps: Some(false),
        include_minion_outputs: Some(true),
        include_requirement_warnings: Some(false),
    }
}

/// Compact verified metric snapshot for one weapon set (from either `EvalOutput` or `DeltaResult`).
#[derive(Debug, Clone)]
pub(super) struct WsSnapshot {
    pub(super) combined_dps: f64,
    pub(super) total_ehp: f64,
    pub(super) phys_max_hit: f64,
    pub(super) fire_max_hit: f64,
    pub(super) cold_max_hit: f64,
    pub(super) light_max_hit: f64,
    pub(super) chaos_max_hit: f64,
    pub(super) fire_res: f64,
    pub(super) cold_res: f64,
    pub(super) light_res: f64,
    pub(super) chaos_res: f64,
    pub(super) fire_overcap: f64,
    pub(super) cold_overcap: f64,
    pub(super) light_overcap: f64,
    pub(super) missing_fire: f64,
    pub(super) missing_cold: f64,
    pub(super) missing_light: f64,
    pub(super) missing_chaos: f64,
    pub(super) life: f64,
    pub(super) energy_shield: f64,
    pub(super) life_regen_recovery: f64,
    pub(super) es_regen_recovery: f64,
    pub(super) life_leech_rate: f64,
    pub(super) es_leech_rate: f64,
    pub(super) life_flask_recovery: f64,
    pub(super) spirit_unreserved: f64,
    pub(super) mana_unreserved: f64,
    pub(super) str_val: f64,
    pub(super) dex_val: f64,
    pub(super) int_val: f64,
    pub(super) req_str: f64,
    pub(super) req_dex: f64,
    pub(super) req_int: f64,
    pub(super) mana_per_second_cost: f64,
    pub(super) mana_regen_recovery: f64,
    pub(super) mana_leech_rate: f64,
    pub(super) life_per_second_cost: f64,
}

impl WsSnapshot {
    pub(super) fn from_eval(keys: &OutputKeyRegistry, eval: &EvalOutput) -> Result<Self> {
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
            life_leech_rate: keys
                .optional_f64(eval, "LifeLeechRateTotal")?
                .unwrap_or(0.0),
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
            mana_leech_rate: keys
                .optional_f64(eval, "ManaLeechRateTotal")?
                .unwrap_or(0.0),
            life_per_second_cost: keys.optional_f64(eval, "LifePerSecondCost")?.unwrap_or(0.0),
        })
    }

    pub(super) fn from_delta(keys: &OutputKeyRegistry, delta: &DeltaResult) -> Result<Self> {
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

    pub(super) fn worst_elem_max_hit(&self) -> f64 {
        self.fire_max_hit
            .min(self.cold_max_hit)
            .min(self.light_max_hit)
    }

    pub(super) fn mana_recovery(&self) -> f64 {
        self.mana_regen_recovery + self.mana_leech_rate
    }

    pub(super) fn mana_sustain_covered(&self, has_claimed_mana_sustain: bool) -> bool {
        self.mana_per_second_cost <= 1e-6
            || self.mana_recovery() + 1e-6 >= self.mana_per_second_cost
            || has_claimed_mana_sustain
    }

    pub(super) fn mana_deficit(&self) -> f64 {
        (self.mana_per_second_cost - self.mana_recovery()).max(0.0)
    }

    pub(super) fn life_recovery(&self) -> f64 {
        self.life_regen_recovery + self.life_leech_rate
    }

    pub(super) fn is_ci(&self) -> bool {
        is_chaos_inoculation(
            self.life,
            self.chaos_max_hit,
            self.chaos_res,
            self.missing_chaos,
        )
    }

    pub(super) fn life_sustain_covered(&self, has_claimed_life_sustain: bool) -> bool {
        let ci_life_cost_fatal = self.is_ci() && self.life_per_second_cost > 1e-6;
        !ci_life_cost_fatal
            && (self.life_per_second_cost <= 1e-6
                || self.life_recovery() + 1e-6 >= self.life_per_second_cost
                || has_claimed_life_sustain)
    }

    pub(super) fn life_cost_deficit(&self) -> f64 {
        (self.life_per_second_cost - self.life_recovery()).max(0.0)
    }

    /// Pass 4 resist, max-hit, and recovery floor deficits matching `pass4_survivability.rs`
    /// so Stage 5 cannot drop resist caps or defensive floors on any active weapon set (C12).
    pub(super) fn pass4_deficits(&self, floors: &SurvivabilityFloors) -> (f64, f64, f64) {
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

fn delta_optional_f64(
    keys: &OutputKeyRegistry,
    delta: &DeltaResult,
    key: &str,
) -> Result<Option<f64>> {
    let meta = keys
        .meta(key)
        .ok_or_else(|| anyhow::anyhow!("output key '{key}' is not recorded in output_keys.json"))?;
    if meta.value_type != "number" {
        bail!(
            "output key '{key}' is not numeric (type={})",
            meta.value_type
        );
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
