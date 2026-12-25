use anyhow::Result;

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
    pub(super) pass4: Pass4DeficitInputs,
    pub(super) mana_on_hit: f64,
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
            pass4: Pass4DeficitInputs::read(&req, |k| Ok(opt(k)?.unwrap_or(0.0)), &req)?,
            mana_on_hit: opt("ManaOnHitRate")?.unwrap_or(0.0),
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

    pub(super) fn life_sustain_covered(&self, has_claimed_life_sustain: bool) -> bool {
        let fatal =
            self.eternal_life_warning || (self.pass4.is_ci() && self.life_per_second_cost > 1e-6);
        !fatal
            && (self.life_per_second_cost <= 1e-6
                || self.pass4.life_recovery() + 1e-6 >= self.life_per_second_cost
                || has_claimed_life_sustain)
    }

    pub(super) fn life_cost_deficit(&self) -> f64 {
        (self.life_per_second_cost - self.pass4.life_recovery()).max(0.0)
    }

    pub(super) fn es_and_ward_cost_covered(&self) -> bool {
        let es_ok = self.es_per_second_cost <= 1e-6
            || (self.pass4.energy_shield > 1e-6
                && self.pass4.es_recovery() + 1e-6 >= self.es_per_second_cost);
        let ward_ok = self.ward_per_second_cost <= 1e-6
            || (self.pass4.ward > 1e-6
                && self.pass4.ward_regen + 1e-6 >= self.ward_per_second_cost);
        es_ok && ward_ok
    }

    /// Pass 4 resist, max-hit, and recovery floor deficits matching `pass4_survivability.rs`
    /// so Stage 5 cannot drop resist caps or defensive floors on any active weapon set (C12).
    pub(super) fn pass4_deficits(
        &self,
        floors: &SurvivabilityFloors,
        has_mom: bool,
    ) -> (f64, f64, f64) {
        let mut inputs = self.pass4;
        if self.shared_mom.map_or(has_mom, |v| v > 0.0) {
            inputs.mom_mana = self.mana.max(0.0);
            inputs.mom_recovery = self.mana_recovery().max(0.0);
        }
        compute_pass4_deficits(&inputs, floors, false)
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

        snap.pass4.energy_shield = 500.0;
        snap.pass4.es_recharge = 500.0;
        snap.es_per_second_cost = 50.0;
        assert!(!snap.es_and_ward_cost_covered());
        snap.pass4.es_regen = 60.0;
        assert!(snap.es_and_ward_cost_covered());
        snap.pass4.energy_shield = 0.0;
        assert!(!snap.es_and_ward_cost_covered());
    }
}
