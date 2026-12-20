use anyhow::Result;

use crate::guardrails::pass4_survivability::{
    RecoveryInputs, compute_continuous_recovery_with_extras,
};
use crate::guardrails::{OutputKeyRegistry, SurvivabilityFloors};
use crate::pob::{DeltaRequestOptions, EvalRequestOptions};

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

pub(crate) fn objective_delta_opts(
    include_minion: bool,
    include_req_warnings: bool,
) -> DeltaRequestOptions<'static> {
    DeltaRequestOptions {
        output_keys: Some(OBJECTIVE_OUTPUT_KEYS),
        include_skill_dps: Some(false),
        include_minion_outputs: Some(include_minion),
        include_requirement_warnings: Some(include_req_warnings),
    }
}

pub(crate) fn objective_eval_opts(
    include_warnings: bool,
    include_minion: bool,
) -> EvalRequestOptions<'static> {
    EvalRequestOptions {
        include_coverage: Some(false),
        include_warnings: Some(include_warnings),
        output_keys: Some(OBJECTIVE_OUTPUT_KEYS),
        include_skill_dps: Some(false),
        include_minion_outputs: Some(include_minion),
    }
}

pub(crate) fn clear_dps_delta_opts(include_minion: bool) -> DeltaRequestOptions<'static> {
    DeltaRequestOptions {
        output_keys: Some(CLEAR_DPS_OUTPUT_KEYS),
        include_skill_dps: Some(false),
        include_minion_outputs: Some(include_minion),
        include_requirement_warnings: Some(false),
    }
}

pub(crate) fn clear_dps_eval_opts(include_minion: bool) -> EvalRequestOptions<'static> {
    EvalRequestOptions {
        include_coverage: Some(false),
        include_warnings: Some(false),
        output_keys: Some(CLEAR_DPS_OUTPUT_KEYS),
        include_skill_dps: Some(false),
        include_minion_outputs: Some(include_minion),
    }
}

pub(crate) fn validate_objective_keys(keys: &OutputKeyRegistry) -> Result<()> {
    for &key in OBJECTIVE_OUTPUT_KEYS {
        if key != "EternalLifeWarning" {
            keys.verify_numeric_key(key)?;
        }
    }
    Ok(())
}

pub(crate) struct Pass4DeficitInputs {
    pub(crate) ci: bool,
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

pub(crate) fn compute_pass4_deficits(
    inp: &Pass4DeficitInputs,
    floors: &SurvivabilityFloors,
    half_no_plan_on_missing_floor: bool,
) -> (f64, f64, f64) {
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
    if !inp.ci {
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
    if !inp.ci
        && !inp.chaos_max_hit.is_infinite()
        && floors.chaos_max_hit > 0.0
        && inp.chaos_max_hit + 1e-6 < floors.chaos_max_hit
    {
        max_hit_deficit += (floors.chaos_max_hit - inp.chaos_max_hit) / floors.chaos_max_hit;
    }

    let extra_pool = inp.ward.max(0.0) + inp.mom_mana;
    let extra_recovery = if inp.ci {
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
            chaos_inoculation: inp.ci,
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
