use anyhow::{Result, bail};

use crate::guardrails::OutputKeyRegistry;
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

pub(crate) fn validate_numeric_output_keys(keys: &OutputKeyRegistry, names: &[&str]) -> Result<()> {
    for &key in names {
        let meta = keys.meta(key).ok_or_else(|| {
            anyhow::anyhow!("output key '{key}' is not recorded in tests/fixtures/output_keys.json")
        })?;
        if meta.value_type != "number" {
            bail!(
                "output key '{key}' has non-numeric type '{}' in tests/fixtures/output_keys.json",
                meta.value_type
            );
        }
    }
    Ok(())
}

pub(crate) fn validate_objective_keys(keys: &OutputKeyRegistry) -> Result<()> {
    for &key in OBJECTIVE_OUTPUT_KEYS {
        if key == "EternalLifeWarning" {
            continue;
        }
        validate_numeric_output_keys(keys, &[key])?;
    }
    Ok(())
}
