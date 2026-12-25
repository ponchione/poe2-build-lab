use std::collections::BTreeMap;

use anyhow::{Result, bail};

use crate::guardrails::pass4_survivability::{
    RecoveryInputs, compute_continuous_recovery_with_extras,
};
use crate::guardrails::types::is_chaos_inoculation;
use crate::guardrails::{OutputKeyRegistry, SurvivabilityFloors};
use crate::pob::{
    DeltaOverride, DeltaRequestOptions, DeltaResult, EvalRequestOptions, OutputScalar,
};

pub(crate) const OBJECTIVE_OUTPUT_KEYS: &[&str] = &[
    "FullDPS",
    "CombinedDPS",
    "TotalDPS",
    "TotalDotDPS",
    "AverageDamage",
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
    "TotalEHP",
    "Life",
    "LifeUnreserved",
    "EnergyShield",
    "LifeRegenRecovery",
    "EnergyShieldRegenRecovery",
    "EnergyShieldRecharge",
    "LifeRecharge",
    "LifeLeechRateTotal",
    "EnergyShieldLeechRateTotal",
    "LifeRecoupRecoveryAvg",
    "EnergyShieldRecoupRecoveryAvg",
    "LifeOnHitRate",
    "EnergyShieldOnHitRate",
    "ManaOnHitRate",
    "LifeFlaskRecovery",
    "Ward",
    "WardRegenRecovery",
    "SpiritUnreserved",
    "Mana",
    "ManaUnreserved",
    "UnreservedNightguard",
    "sharedMindOverMatter",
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
    "ESPerSecondCost",
    "WardPerSecondCost",
    "EternalLifeWarning",
];

pub(crate) const CLEAR_DPS_OUTPUT_KEYS: &[&str] =
    &["CombinedDPS", "TotalDPS", "TotalDotDPS", "AverageDamage"];

pub(crate) const SUPPORT_OUTPUT_KEYS: &[&str] = &[
    "FullDPS",
    "CombinedDPS",
    "TotalDPS",
    "TotalDotDPS",
    "Spirit",
    "SpiritUnreserved",
    "ManaCost",
    "ManaPerSecondCost",
    "ManaUnreserved",
    "LifeCost",
    "LifePerSecondCost",
    "ESPerSecondCost",
    "Str",
    "Dex",
    "Int",
    "ReqStr",
    "ReqStrString",
    "ReqDex",
    "ReqDexString",
    "ReqInt",
    "ReqIntString",
];

pub(crate) const ANOINT_FULL_OUTPUT_KEYS: &[&str] = &[
    "FullDPS",
    "CombinedDPS",
    "TotalDPS",
    "TotalDotDPS",
    "TotalEHP",
    "Life",
    "EnergyShield",
    "PhysicalMaximumHitTaken",
    "Str",
    "Dex",
    "Int",
    "Spirit",
];

pub(crate) const ANOINT_DPS_ONLY_OUTPUT_KEYS: &[&str] =
    &["FullDPS", "CombinedDPS", "TotalDPS", "TotalDotDPS"];

pub(crate) const SENSITIVITY_OUTPUT_KEYS: &[&str] = &[
    "FullDPS",
    "CombinedDPS",
    "TotalDPS",
    "TotalDotDPS",
    "TotalEHP",
    "Life",
    "EnergyShield",
    "Armour",
    "Evasion",
    "Ward",
    "DeflectChance",
    "PhysicalMaximumHitTaken",
    "FireMaximumHitTaken",
    "ColdMaximumHitTaken",
    "LightningMaximumHitTaken",
    "ChaosMaximumHitTaken",
    "Spirit",
    "Mana",
];

/// Tier A options that return only `output_keys`, without per-skill DPS.
pub(crate) fn projected_delta_opts(
    output_keys: &'static [&'static str],
    include_minion: bool,
    include_req_warnings: bool,
) -> DeltaRequestOptions<'static> {
    DeltaRequestOptions {
        output_keys: Some(output_keys),
        include_skill_dps: Some(false),
        include_minion_outputs: Some(include_minion),
        include_requirement_warnings: Some(include_req_warnings),
    }
}

/// Eval options that return only `output_keys`, without coverage or per-skill DPS.
pub(crate) fn projected_eval_opts(
    output_keys: &'static [&'static str],
    include_minion: bool,
    include_warnings: bool,
) -> EvalRequestOptions<'static> {
    EvalRequestOptions {
        include_coverage: Some(false),
        include_warnings: Some(include_warnings),
        output_keys: Some(output_keys),
        include_skill_dps: Some(false),
        include_minion_outputs: Some(include_minion),
    }
}

pub(crate) fn objective_delta_opts(
    include_minion: bool,
    include_req_warnings: bool,
) -> DeltaRequestOptions<'static> {
    projected_delta_opts(OBJECTIVE_OUTPUT_KEYS, include_minion, include_req_warnings)
}

pub(crate) fn objective_eval_opts(
    include_warnings: bool,
    include_minion: bool,
) -> EvalRequestOptions<'static> {
    projected_eval_opts(OBJECTIVE_OUTPUT_KEYS, include_minion, include_warnings)
}

pub(crate) fn clear_dps_delta_opts(include_minion: bool) -> DeltaRequestOptions<'static> {
    projected_delta_opts(CLEAR_DPS_OUTPUT_KEYS, include_minion, false)
}

pub(crate) fn clear_dps_eval_opts(include_minion: bool) -> EvalRequestOptions<'static> {
    projected_eval_opts(CLEAR_DPS_OUTPUT_KEYS, include_minion, false)
}

/// Fails when the worker did not return one result per override. `what` names the overrides.
pub(crate) fn check_result_count(
    results: &[DeltaResult],
    overrides: &[DeltaOverride],
    what: &str,
) -> Result<()> {
    if results.len() != overrides.len() {
        bail!(
            "PoB2 worker returned {} results for {} {what}",
            results.len(),
            overrides.len()
        );
    }
    Ok(())
}

/// The player's `(CombinedDPS, TotalDPS, TotalDotDPS)`, or the minion's when the player has none.
pub(crate) fn player_or_minion_dps(
    keys: &OutputKeyRegistry,
    minion_outputs: Option<&BTreeMap<String, OutputScalar>>,
    opt: impl Fn(&str) -> Result<Option<f64>>,
) -> Result<(f64, f64, f64)> {
    let player = |k| Ok::<_, anyhow::Error>(opt(k)?.unwrap_or(0.0));
    let (combined, total, dot) = (
        player("CombinedDPS")?,
        player("TotalDPS")?,
        player("TotalDotDPS")?,
    );
    let Some(outputs) = minion_outputs
        .filter(|_| combined.abs() <= 1e-9 && total.abs() <= 1e-9 && dot.abs() <= 1e-9)
    else {
        return Ok((combined, total, dot));
    };
    let minion = |k: &str| -> Result<Option<f64>> {
        keys.verify_numeric_key(k)?;
        Ok(outputs.get(k).and_then(OutputScalar::as_f64))
    };
    let total = minion("TotalDPS")?.unwrap_or(0.0);
    let dot = minion("TotalDotDPS")?.unwrap_or(0.0);
    Ok((minion("CombinedDPS")?.unwrap_or(total + dot), total, dot))
}

pub(crate) fn validate_objective_keys(keys: &OutputKeyRegistry) -> Result<()> {
    for &key in OBJECTIVE_OUTPUT_KEYS {
        if key != "EternalLifeWarning" {
            keys.verify_numeric_key(key)?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Pass4DeficitInputs {
    pub(crate) fire_res: f64,
    pub(crate) cold_res: f64,
    pub(crate) light_res: f64,
    pub(crate) chaos_res: f64,
    pub(crate) fire_overcap: f64,
    pub(crate) cold_overcap: f64,
    pub(crate) light_overcap: f64,
    pub(crate) missing_fire: f64,
    pub(crate) missing_cold: f64,
    pub(crate) missing_light: f64,
    pub(crate) missing_chaos: f64,
    pub(crate) phys_max_hit: f64,
    pub(crate) fire_max_hit: f64,
    pub(crate) cold_max_hit: f64,
    pub(crate) light_max_hit: f64,
    pub(crate) chaos_max_hit: f64,
    pub(crate) life: f64,
    pub(crate) energy_shield: f64,
    pub(crate) life_regen: f64,
    pub(crate) es_regen: f64,
    pub(crate) es_recharge: f64,
    pub(crate) life_leech: f64,
    pub(crate) es_leech: f64,
    pub(crate) life_recoup: f64,
    pub(crate) es_recoup: f64,
    pub(crate) life_on_hit: f64,
    pub(crate) es_on_hit: f64,
    pub(crate) life_flask: f64,
    pub(crate) ward: f64,
    pub(crate) ward_regen: f64,
    pub(crate) mom_mana: f64,
    pub(crate) mom_recovery: f64,
}

impl Pass4DeficitInputs {
    /// Reads everything except the Mind over Matter terms, which start at zero. `req` fails on a
    /// missing key, `opt` reads it as zero, and `regen` reads the two regeneration keys.
    pub(crate) fn read(
        req: impl Fn(&str) -> Result<f64>,
        opt: impl Fn(&str) -> Result<f64>,
        regen: impl Fn(&str) -> Result<f64>,
    ) -> Result<Self> {
        Ok(Self {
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
            life_regen: regen("LifeRegenRecovery")?,
            es_regen: regen("EnergyShieldRegenRecovery")?,
            es_recharge: opt("EnergyShieldRecharge")?,
            life_leech: opt("LifeLeechRateTotal")?,
            es_leech: opt("EnergyShieldLeechRateTotal")?,
            life_recoup: opt("LifeRecoupRecoveryAvg")?,
            es_recoup: opt("EnergyShieldRecoupRecoveryAvg")?,
            life_on_hit: opt("LifeOnHitRate")?,
            es_on_hit: opt("EnergyShieldOnHitRate")?,
            life_flask: opt("LifeFlaskRecovery")?,
            ward: opt("Ward")?,
            ward_regen: opt("WardRegenRecovery")?,
            mom_mana: 0.0,
            mom_recovery: 0.0,
        })
    }

    pub(crate) fn is_ci(&self) -> bool {
        is_chaos_inoculation(
            self.life,
            self.chaos_max_hit,
            self.chaos_res,
            self.missing_chaos,
        )
    }

    pub(crate) fn min_elem_max_hit(&self) -> f64 {
        self.fire_max_hit
            .min(self.cold_max_hit)
            .min(self.light_max_hit)
    }

    pub(crate) fn life_recovery(&self) -> f64 {
        self.life_regen + self.life_leech + self.life_on_hit.max(0.0)
    }

    pub(crate) fn es_recovery(&self) -> f64 {
        self.es_regen + self.es_leech + self.es_on_hit.max(0.0)
    }
}

pub(crate) fn compute_pass4_deficits(
    inp: &Pass4DeficitInputs,
    floors: &SurvivabilityFloors,
    half_no_plan_on_missing_floor: bool,
) -> (f64, f64, f64) {
    let ci = inp.is_ci();
    let mut resist_deficit = 0.0;
    for (res, missing, overcap) in [
        (inp.fire_res, inp.missing_fire, inp.fire_overcap),
        (inp.cold_res, inp.missing_cold, inp.cold_overcap),
        (inp.light_res, inp.missing_light, inp.light_overcap),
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
            if inp.missing_chaos > 1e-6 {
                resist_deficit += inp.missing_chaos / 75.0;
            }
        } else if inp.chaos_res + 1e-6 < floors.chaos_resist_min {
            resist_deficit += (floors.chaos_resist_min - inp.chaos_res) / 75.0;
        }
    }

    let mut max_hit_deficit = 0.0;
    if floors.phys_max_hit > 0.0 && inp.phys_max_hit + 1e-6 < floors.phys_max_hit {
        max_hit_deficit += (floors.phys_max_hit - inp.phys_max_hit) / floors.phys_max_hit;
    }
    for elem_mh in [inp.fire_max_hit, inp.cold_max_hit, inp.light_max_hit] {
        if floors.elem_max_hit > 0.0 && elem_mh + 1e-6 < floors.elem_max_hit {
            max_hit_deficit += (floors.elem_max_hit - elem_mh) / floors.elem_max_hit;
        }
    }
    if !ci
        && !inp.chaos_max_hit.is_infinite()
        && floors.chaos_max_hit > 0.0
        && inp.chaos_max_hit + 1e-6 < floors.chaos_max_hit
    {
        max_hit_deficit += (floors.chaos_max_hit - inp.chaos_max_hit) / floors.chaos_max_hit;
    }

    let extra_pool = inp.ward.max(0.0) + inp.mom_mana;
    let extra_recovery = if ci {
        0.0
    } else {
        inp.life_recoup.max(0.0) + inp.life_on_hit.max(0.0)
    } + if inp.energy_shield > 0.0 {
        inp.es_recoup.max(0.0) + inp.es_on_hit.max(0.0)
    } else {
        0.0
    } + if inp.ward > 0.0 {
        inp.ward_regen.max(0.0)
    } else {
        0.0
    } + inp.mom_recovery;
    let rec = compute_continuous_recovery_with_extras(
        floors,
        &RecoveryInputs {
            chaos_inoculation: ci,
            life: inp.life,
            energy_shield: inp.energy_shield,
            life_regen_recovery: inp.life_regen,
            es_regen_recovery: inp.es_regen,
            es_recharge: inp.es_recharge,
            life_leech_rate: inp.life_leech,
            es_leech_rate: inp.es_leech,
            life_flask_recovery: inp.life_flask,
            extra_pool,
            extra_recovery,
        },
    );
    let mut recovery_deficit = 0.0;
    if rec.has_life_degen {
        recovery_deficit += (-inp.life_regen) / rec.primary_pool.max(100.0);
    }
    if rec.has_es_degen {
        recovery_deficit += (-inp.es_regen) / rec.primary_pool.max(100.0);
    }
    if rec.missing_recovery_floor {
        recovery_deficit += (floors.min_recovery_pct_of_pool - rec.recovery_pct_of_pool)
            / floors.min_recovery_pct_of_pool;
    }
    if !rec.has_recovery_plan {
        recovery_deficit += if half_no_plan_on_missing_floor && rec.missing_recovery_floor {
            0.5
        } else {
            1.0
        };
    }
    (resist_deficit, max_hit_deficit, recovery_deficit)
}
