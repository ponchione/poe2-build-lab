use anyhow::Result;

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
        Self::from_readers(
            eval_combined_or_minion_dps(keys, eval)?,
            |k| keys.require_f64(eval, k).map_err(anyhow::Error::from),
            |k| keys.optional_f64(eval, k).map_err(anyhow::Error::from),
            |p, f| {
                keys.require_f64_with_fallback(eval, p, f)
                    .map_err(anyhow::Error::from)
            },
        )
    }

    pub(super) fn from_delta(keys: &OutputKeyRegistry, delta: &DeltaResult) -> Result<Self> {
        Self::from_readers(
            delta_combined_or_minion_dps(keys, delta)?,
            |k| keys.require_delta_f64(delta, k),
            |k| keys.optional_delta_f64(delta, k),
            |p, f| keys.require_delta_f64_with_fallback(delta, p, f),
        )
    }

    fn from_readers(
        combined_dps: f64,
        req: impl Fn(&str) -> Result<f64>,
        opt: impl Fn(&str) -> Result<Option<f64>>,
        req_fb: impl Fn(&str, &str) -> Result<f64>,
    ) -> Result<Self> {
        Ok(Self {
            combined_dps,
            total_ehp: req("TotalEHP")?,
            phys_max_hit: req("PhysicalMaximumHitTaken")?,
            fire_max_hit: req("FireMaximumHitTaken")?,
            cold_max_hit: req("ColdMaximumHitTaken")?,
            light_max_hit: req("LightningMaximumHitTaken")?,
            chaos_max_hit: req("ChaosMaximumHitTaken")?,
            fire_res: req("FireResist")?,
            cold_res: req("ColdResist")?,
            light_res: req("LightningResist")?,
            chaos_res: req("ChaosResist")?,
            fire_overcap: req("FireResistOverCap")?,
            cold_overcap: req("ColdResistOverCap")?,
            light_overcap: req("LightningResistOverCap")?,
            missing_fire: req("MissingFireResist")?,
            missing_cold: req("MissingColdResist")?,
            missing_light: req("MissingLightningResist")?,
            missing_chaos: req("MissingChaosResist")?,
            life: req("Life")?,
            energy_shield: req("EnergyShield")?,
            life_regen_recovery: req("LifeRegenRecovery")?,
            es_regen_recovery: req("EnergyShieldRegenRecovery")?,
            life_leech_rate: opt("LifeLeechRateTotal")?.unwrap_or(0.0),
            es_leech_rate: opt("EnergyShieldLeechRateTotal")?.unwrap_or(0.0),
            life_flask_recovery: opt("LifeFlaskRecovery")?.unwrap_or(0.0),
            spirit_unreserved: req("SpiritUnreserved")?,
            mana_unreserved: req("ManaUnreserved")?,
            str_val: req("Str")?,
            dex_val: req("Dex")?,
            int_val: req("Int")?,
            req_str: req_fb("ReqStr", "ReqStrString")?,
            req_dex: req_fb("ReqDex", "ReqDexString")?,
            req_int: req_fb("ReqInt", "ReqIntString")?,
            mana_per_second_cost: opt("ManaPerSecondCost")?.unwrap_or(0.0),
            mana_regen_recovery: req("ManaRegenRecovery")?,
            mana_leech_rate: opt("ManaLeechRateTotal")?.unwrap_or(0.0),
            life_per_second_cost: opt("LifePerSecondCost")?.unwrap_or(0.0),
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
