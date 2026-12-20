use anyhow::Result;

use crate::guardrails::types::is_chaos_inoculation;
use crate::guardrails::{OutputKeyRegistry, SurvivabilityFloors};
use crate::optimizer::greedy::{delta_combined_or_minion_dps, eval_combined_or_minion_dps};
use crate::optimizer::output_proj::{
    Pass4DeficitInputs, compute_pass4_deficits, objective_delta_opts,
};
use crate::pob::{DeltaRequestOptions, DeltaResult, EvalOutput, OutputScalar};

pub(super) fn ws_delta_options() -> DeltaRequestOptions<'static> {
    objective_delta_opts(true, false)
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
    pub(super) es_recharge: f64,
    pub(super) life_leech_rate: f64,
    pub(super) es_leech_rate: f64,
    pub(super) life_recoup_avg: f64,
    pub(super) es_recoup_avg: f64,
    pub(super) life_on_hit: f64,
    pub(super) es_on_hit: f64,
    pub(super) mana_on_hit: f64,
    pub(super) life_flask_recovery: f64,
    pub(super) ward: f64,
    pub(super) ward_regen: f64,
    pub(super) spirit_unreserved: f64,
    pub(super) mana: f64,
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
    pub(super) es_per_second_cost: f64,
    pub(super) ward_per_second_cost: f64,
    pub(super) eternal_life_warning: bool,
    pub(super) shared_mom: Option<f64>,
}

impl WsSnapshot {
    pub(super) fn from_eval(keys: &OutputKeyRegistry, eval: &EvalOutput) -> Result<Self> {
        let eternal_life_warning = matches!(
            eval.outputs.get("EternalLifeWarning"),
            Some(OutputScalar::Bool(true))
        );
        Self::from_readers(
            eval_combined_or_minion_dps(keys, eval)?,
            eternal_life_warning,
            |k| keys.require_f64(eval, k).map_err(anyhow::Error::from),
            |k| keys.optional_f64(eval, k).map_err(anyhow::Error::from),
            |p, f| {
                keys.require_f64_with_fallback(eval, p, f)
                    .map_err(anyhow::Error::from)
            },
        )
    }

    pub(super) fn from_delta(keys: &OutputKeyRegistry, delta: &DeltaResult) -> Result<Self> {
        let eternal_life_warning = matches!(
            delta.outputs.get("EternalLifeWarning"),
            Some(OutputScalar::Bool(true))
        );
        Self::from_readers(
            delta_combined_or_minion_dps(keys, delta)?,
            eternal_life_warning,
            |k| keys.require_delta_f64(delta, k),
            |k| keys.optional_delta_f64(delta, k),
            |p, f| keys.require_delta_f64_with_fallback(delta, p, f),
        )
    }

    fn from_readers(
        combined_dps: f64,
        eternal_life_warning: bool,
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
            es_recharge: opt("EnergyShieldRecharge")?.unwrap_or(0.0),
            life_leech_rate: opt("LifeLeechRateTotal")?.unwrap_or(0.0),
            es_leech_rate: opt("EnergyShieldLeechRateTotal")?.unwrap_or(0.0),
            life_recoup_avg: opt("LifeRecoupRecoveryAvg")?.unwrap_or(0.0),
            es_recoup_avg: opt("EnergyShieldRecoupRecoveryAvg")?.unwrap_or(0.0),
            life_on_hit: opt("LifeOnHitRate")?.unwrap_or(0.0),
            es_on_hit: opt("EnergyShieldOnHitRate")?.unwrap_or(0.0),
            mana_on_hit: opt("ManaOnHitRate")?.unwrap_or(0.0),
            life_flask_recovery: opt("LifeFlaskRecovery")?.unwrap_or(0.0),
            ward: opt("Ward")?.unwrap_or(0.0),
            ward_regen: opt("WardRegenRecovery")?.unwrap_or(0.0),
            spirit_unreserved: req("SpiritUnreserved")?,
            mana: opt("Mana")?.unwrap_or(0.0),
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
            es_per_second_cost: opt("ESPerSecondCost")?.unwrap_or(0.0),
            ward_per_second_cost: opt("WardPerSecondCost")?.unwrap_or(0.0),
            eternal_life_warning,
            shared_mom: opt("sharedMindOverMatter")?,
        })
    }

    pub(super) fn worst_elem_max_hit(&self) -> f64 {
        self.fire_max_hit
            .min(self.cold_max_hit)
            .min(self.light_max_hit)
    }

    pub(super) fn mana_recovery(&self) -> f64 {
        self.mana_regen_recovery + self.mana_leech_rate + self.mana_on_hit.max(0.0)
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
        self.life_regen_recovery + self.life_leech_rate + self.life_on_hit.max(0.0)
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
        let fatal = self.eternal_life_warning || (self.is_ci() && self.life_per_second_cost > 1e-6);
        !fatal
            && (self.life_per_second_cost <= 1e-6
                || self.life_recovery() + 1e-6 >= self.life_per_second_cost
                || has_claimed_life_sustain)
    }

    pub(super) fn life_cost_deficit(&self) -> f64 {
        (self.life_per_second_cost - self.life_recovery()).max(0.0)
    }

    pub(super) fn es_and_ward_cost_covered(&self) -> bool {
        let es_ok = self.es_per_second_cost <= 1e-6
            || (self.energy_shield > 1e-6
                && self.es_regen_recovery + self.es_leech_rate + self.es_on_hit.max(0.0) + 1e-6
                    >= self.es_per_second_cost);
        let ward_ok = self.ward_per_second_cost <= 1e-6
            || (self.ward > 1e-6 && self.ward_regen + 1e-6 >= self.ward_per_second_cost);
        es_ok && ward_ok
    }

    /// Pass 4 resist, max-hit, and recovery floor deficits matching `pass4_survivability.rs`
    /// so Stage 5 cannot drop resist caps or defensive floors on any active weapon set (C12).
    pub(super) fn pass4_deficits(
        &self,
        floors: &SurvivabilityFloors,
        has_mom: bool,
    ) -> (f64, f64, f64) {
        let effective_mom = self.shared_mom.map_or(has_mom, |v| v > 0.0);
        compute_pass4_deficits(
            &Pass4DeficitInputs {
                ci: self.is_ci(),
                fire_res: self.fire_res,
                cold_res: self.cold_res,
                light_res: self.light_res,
                chaos_res: self.chaos_res,
                fire_overcap: self.fire_overcap,
                cold_overcap: self.cold_overcap,
                light_overcap: self.light_overcap,
                missing_fire: self.missing_fire,
                missing_cold: self.missing_cold,
                missing_light: self.missing_light,
                missing_chaos: self.missing_chaos,
                phys_max_hit: self.phys_max_hit,
                fire_max_hit: self.fire_max_hit,
                cold_max_hit: self.cold_max_hit,
                light_max_hit: self.light_max_hit,
                chaos_max_hit: self.chaos_max_hit,
                life: self.life,
                energy_shield: self.energy_shield,
                life_regen: self.life_regen_recovery,
                es_regen: self.es_regen_recovery,
                es_recharge: self.es_recharge,
                life_leech: self.life_leech_rate,
                es_leech: self.es_leech_rate,
                life_recoup: self.life_recoup_avg,
                es_recoup: self.es_recoup_avg,
                life_on_hit: self.life_on_hit,
                es_on_hit: self.es_on_hit,
                life_flask: self.life_flask_recovery,
                ward: self.ward,
                ward_regen: self.ward_regen,
                mom_mana: if effective_mom {
                    self.mana.max(0.0)
                } else {
                    0.0
                },
                mom_recovery: if effective_mom {
                    self.mana_recovery().max(0.0)
                } else {
                    0.0
                },
            },
            floors,
            false,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorkspacePaths;
    use crate::guardrails::GuardrailsFile;

    #[test]
    fn snapshot_shared_mom_and_es_ward_cost_parity() {
        let paths = WorkspacePaths::discover(None).expect("workspace");
        let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("guardrails");
        let floors = guardrails
            .get("balanced")
            .unwrap()
            .survivability_for_milestone("endgame")
            .unwrap();
        let mut snap = WsSnapshot::from_readers(
            1000.0,
            false,
            |k| match k {
                "Life" => Ok(2000.0),
                "EnergyShield" => Ok(0.0),
                "LifeRegenRecovery" => Ok(100.0),
                "EnergyShieldRegenRecovery" => Ok(0.0),
                "ManaRegenRecovery" => Ok(500.0),
                "PhysicalMaximumHitTaken" => Ok(8000.0),
                "ChaosMaximumHitTaken" => Ok(9000.0),
                "FireResist" | "ColdResist" | "LightningResist" | "ChaosResist" => Ok(75.0),
                "MissingFireResist"
                | "MissingColdResist"
                | "MissingLightningResist"
                | "MissingChaosResist"
                | "FireResistOverCap"
                | "ColdResistOverCap"
                | "LightningResistOverCap" => Ok(0.0),
                _ => Ok(25000.0),
            },
            |k| Ok((k == "Mana").then_some(1000.0)),
            |_, _| Ok(50.0),
        )
        .unwrap();
        let (_, _, rec_no_mom) = snap.pass4_deficits(floors, false);
        snap.shared_mom = Some(50.0);
        let (_, _, rec_shared_mom) = snap.pass4_deficits(floors, false);
        assert!(rec_no_mom > 0.0 && rec_shared_mom == 0.0);

        snap.energy_shield = 500.0;
        snap.es_recharge = 500.0;
        snap.es_per_second_cost = 50.0;
        assert!(!snap.es_and_ward_cost_covered());
        snap.es_regen_recovery = 60.0;
        assert!(snap.es_and_ward_cost_covered());
        snap.energy_shield = 0.0;
        assert!(!snap.es_and_ward_cost_covered());
    }
}
