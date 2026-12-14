use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::db::IndexDb;
use crate::pob::EvalOutput;
use crate::tree::PassiveGraph;

use super::output_keys::OutputKeyRegistry;
use super::pass4_ailments::{EngineAilmentStats, verify_ailment_answer};
use super::profiles::SurvivabilityFloors;
use super::types::{
    AuditFinding, FindingSeverity, detect_staged_channel_dps_from_eval, is_chaos_inoculation,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResistCheck {
    pub damage_type: String,
    pub resist: f64,
    pub cap: f64,
    pub missing_resist: f64,
    pub overcap: f64,
    pub capped: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaxHitCheck {
    pub damage_type: String,
    #[serde(with = "super::json_f64")]
    pub max_hit: f64,
    pub enemy_damage: f64,
    #[serde(with = "super::json_f64")]
    pub max_hit_to_enemy_damage_ratio: f64,
    pub floor: f64,
    pub passed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecoverySummary {
    pub primary_pool: f64,
    pub life: f64,
    pub energy_shield: f64,
    pub chaos_inoculation: bool,
    pub life_regen_recovery: f64,
    pub es_regen_recovery: f64,
    pub net_regen: f64,
    pub life_leech_rate: f64,
    pub es_leech_rate: f64,
    pub es_recharge: f64,
    #[serde(default)]
    pub life_recharge: f64,
    pub life_flask_recovery: f64,
    pub total_recovery_per_sec: f64,
    pub recovery_pct_of_pool: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AilmentAnswerCheck {
    pub ailment: String,
    pub answered: bool,
    pub source: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pass4SurvivabilityReport {
    pub passed: bool,
    pub total_ehp: f64,
    pub armour: f64,
    pub evasion: f64,
    pub chaos_inoculation: bool,
    pub resists: Vec<ResistCheck>,
    pub max_hits: Vec<MaxHitCheck>,
    pub recovery: RecoverySummary,
    #[serde(default)]
    pub ailment_answers: Vec<AilmentAnswerCheck>,
    #[serde(default)]
    pub findings: Vec<AuditFinding>,
}

/// Shared continuous-recovery evaluation matching Pass 4 M12 semantics so `run_pass4_survivability`
/// and `greedy.rs` never diverge on delayed `es_recharge` or separate Life/ES net regen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ContinuousRecoveryEval {
    pub primary_pool: f64,
    pub net_regen: f64,
    pub leech_total: f64,
    pub es_recharge_val: f64,
    pub total_recovery_per_sec: f64,
    pub recovery_pct_of_pool: f64,
    pub has_life_degen: bool,
    pub has_es_degen: bool,
    pub has_recovery_plan: bool,
    pub missing_recovery_floor: bool,
}

pub(crate) struct RecoveryInputs {
    pub(crate) chaos_inoculation: bool,
    pub(crate) life: f64,
    pub(crate) energy_shield: f64,
    pub(crate) life_regen_recovery: f64,
    pub(crate) es_regen_recovery: f64,
    pub(crate) es_recharge: f64,
    pub(crate) life_leech_rate: f64,
    pub(crate) es_leech_rate: f64,
    pub(crate) life_flask_recovery: f64,
    pub(crate) extra_pool: f64,
    pub(crate) extra_recovery: f64,
}

pub(crate) fn compute_continuous_recovery_with_extras(
    floors: &SurvivabilityFloors,
    inp: &RecoveryInputs,
) -> ContinuousRecoveryEval {
    let base_pool = if inp.chaos_inoculation {
        inp.energy_shield
    } else {
        inp.life + inp.energy_shield
    };
    let primary_pool = base_pool + inp.extra_pool.max(0.0);
    let net_regen = inp.life_regen_recovery + inp.es_regen_recovery;
    let leech_total = inp.life_leech_rate + inp.es_leech_rate;
    let es_recharge_val = if inp.energy_shield > 0.0 {
        inp.es_recharge
    } else {
        0.0
    };
    let extra_rec = inp.extra_recovery.max(0.0);
    let total_recovery_per_sec = net_regen + leech_total + extra_rec;
    let recovery_pct_of_pool = if primary_pool > 0.0 {
        (total_recovery_per_sec / primary_pool) * 100.0
    } else {
        0.0
    };

    let has_life_degen = floors.require_net_positive_regen && inp.life_regen_recovery < -1e-6;
    let has_es_degen = floors.require_net_positive_regen
        && inp.energy_shield > 0.0
        && inp.es_regen_recovery < -1e-6;

    let has_continuous_regen =
        inp.life_regen_recovery > 0.0 || (inp.energy_shield > 0.0 && inp.es_regen_recovery > 0.0);
    let has_life_flask = !inp.chaos_inoculation && inp.life_flask_recovery > 0.0;
    let has_recovery_plan = !floors.require_recovery_plan
        || has_continuous_regen
        || leech_total > 0.0
        || extra_rec > 0.0
        || has_life_flask;

    let missing_recovery_floor = floors.min_recovery_pct_of_pool > 0.0
        && recovery_pct_of_pool + 1e-6 < floors.min_recovery_pct_of_pool;

    ContinuousRecoveryEval {
        primary_pool,
        net_regen,
        leech_total,
        es_recharge_val,
        total_recovery_per_sec,
        recovery_pct_of_pool,
        has_life_degen,
        has_es_degen,
        has_recovery_plan,
        missing_recovery_floor,
    }
}

/// Pass 4 — Survivability floors (§6.6).
///
/// Reads strictly verified keys from `tests/fixtures/output_keys.json` (failing loudly on any
/// missing key), checks resists (`Missing<Type>Resist == 0`), overcaps, Chaos Inoculation,
/// per-type max hits, `MaximumHitTaken / EnemyDamage` ratios, recovery floors, and declared
/// ailment answers backed by real items/passives/engine stats.
pub fn run_pass4_survivability(
    spec: &BuildSpec,
    floors: &SurvivabilityFloors,
    keys: &OutputKeyRegistry,
    eval: &EvalOutput,
    graph: &PassiveGraph,
    db: &IndexDb,
) -> Result<Pass4SurvivabilityReport> {
    let mut findings: Vec<AuditFinding> = Vec::new();

    let phys_max_hit = keys.require_f64(eval, "PhysicalMaximumHitTaken")?;
    let fire_max_hit = keys.require_f64(eval, "FireMaximumHitTaken")?;
    let cold_max_hit = keys.require_f64(eval, "ColdMaximumHitTaken")?;
    let light_max_hit = keys.require_f64(eval, "LightningMaximumHitTaken")?;
    let chaos_max_hit = keys.require_f64(eval, "ChaosMaximumHitTaken")?;

    let phys_enemy_dmg = keys.require_f64(eval, "PhysicalEnemyDamage")?;
    let fire_enemy_dmg = keys.require_f64(eval, "FireEnemyDamage")?;
    let cold_enemy_dmg = keys.require_f64(eval, "ColdEnemyDamage")?;
    let light_enemy_dmg = keys.require_f64(eval, "LightningEnemyDamage")?;
    let chaos_enemy_dmg = keys.require_f64(eval, "ChaosEnemyDamage")?;

    let fire_res = keys.require_f64(eval, "FireResist")?;
    let cold_res = keys.require_f64(eval, "ColdResist")?;
    let light_res = keys.require_f64(eval, "LightningResist")?;
    let chaos_res = keys.require_f64(eval, "ChaosResist")?;

    let fire_overcap = keys.require_f64(eval, "FireResistOverCap")?;
    let cold_overcap = keys.require_f64(eval, "ColdResistOverCap")?;
    let light_overcap = keys.require_f64(eval, "LightningResistOverCap")?;
    let chaos_overcap = keys.require_f64(eval, "ChaosResistOverCap")?;

    let missing_fire = keys.require_f64(eval, "MissingFireResist")?;
    let missing_cold = keys.require_f64(eval, "MissingColdResist")?;
    let missing_light = keys.require_f64(eval, "MissingLightningResist")?;
    let missing_chaos = keys.require_f64(eval, "MissingChaosResist")?;

    let total_ehp = keys.require_f64(eval, "TotalEHP")?;
    let life = keys.require_f64(eval, "Life")?;
    let energy_shield = keys.require_f64(eval, "EnergyShield")?;
    let armour = keys.require_f64(eval, "Armour")?;
    let evasion = keys.require_f64(eval, "Evasion")?;

    let life_regen_recovery = keys.require_f64(eval, "LifeRegenRecovery")?;
    let es_regen_recovery = keys.require_f64(eval, "EnergyShieldRegenRecovery")?;
    let es_recharge = keys
        .optional_f64(eval, "EnergyShieldRecharge")?
        .unwrap_or(0.0);
    let life_recharge = keys.optional_f64(eval, "LifeRecharge")?.unwrap_or(0.0);
    let life_leech_rate = keys
        .optional_f64(eval, "LifeLeechRateTotal")?
        .unwrap_or(0.0);
    let es_leech_rate = keys
        .optional_f64(eval, "EnergyShieldLeechRateTotal")?
        .unwrap_or(0.0);
    let life_flask_recovery = keys.optional_f64(eval, "LifeFlaskRecovery")?.unwrap_or(0.0);
    let life_recoup_avg = keys
        .optional_f64(eval, "LifeRecoupRecoveryAvg")?
        .unwrap_or(0.0);
    let es_recoup_avg = keys
        .optional_f64(eval, "EnergyShieldRecoupRecoveryAvg")?
        .unwrap_or(0.0);
    let life_on_hit = keys.optional_f64(eval, "LifeOnHitRate")?.unwrap_or(0.0);
    let es_on_hit = keys
        .optional_f64(eval, "EnergyShieldOnHitRate")?
        .unwrap_or(0.0);
    let ward = keys.optional_f64(eval, "Ward")?.unwrap_or(0.0);
    let ward_regen = keys.optional_f64(eval, "WardRegenRecovery")?.unwrap_or(0.0);
    let has_mom = spec.tree.nodes.contains(&45918);
    let mom_mana = if has_mom {
        keys.optional_f64(eval, "Mana")?.unwrap_or(0.0)
    } else {
        0.0
    };
    let mom_recovery = if has_mom {
        let mr = keys.optional_f64(eval, "ManaRegenRecovery")?.unwrap_or(0.0);
        let ml = keys
            .optional_f64(eval, "ManaLeechRateTotal")?
            .unwrap_or(0.0);
        let moh = keys.optional_f64(eval, "ManaOnHitRate")?.unwrap_or(0.0);
        (mr + ml + moh).max(0.0)
    } else {
        0.0
    };

    let stun_avoid = keys.require_f64(eval, "StunAvoidChance")?;
    let stun_threshold = keys.require_f64(eval, "StunThreshold")?;
    let ailment_threshold = keys.require_f64(eval, "AilmentThreshold")?;
    let freeze_avoid = keys.require_f64(eval, "FreezeAvoidChance")?;
    let bleed_avoid = keys.require_f64(eval, "BleedAvoidChance")?;
    let poison_avoid = keys.require_f64(eval, "PoisonAvoidChance")?;
    let shock_avoid = keys.optional_f64(eval, "ShockAvoidChance")?.unwrap_or(0.0);
    let ignite_avoid = keys.optional_f64(eval, "IgniteAvoidChance")?.unwrap_or(0.0);
    let chill_avoid = keys.optional_f64(eval, "ChillAvoidChance")?.unwrap_or(0.0);
    let curse_avoid = keys.optional_f64(eval, "CurseAvoidChance")?.unwrap_or(0.0);

    let chaos_inoculation = is_chaos_inoculation(life, chaos_max_hit, chaos_res, missing_chaos);

    let resists = vec![
        ResistCheck {
            damage_type: "Fire".to_string(),
            resist: fire_res,
            cap: fire_res + missing_fire,
            missing_resist: missing_fire,
            overcap: fire_overcap,
            capped: missing_fire <= 1e-6,
        },
        ResistCheck {
            damage_type: "Cold".to_string(),
            resist: cold_res,
            cap: cold_res + missing_cold,
            missing_resist: missing_cold,
            overcap: cold_overcap,
            capped: missing_cold <= 1e-6,
        },
        ResistCheck {
            damage_type: "Lightning".to_string(),
            resist: light_res,
            cap: light_res + missing_light,
            missing_resist: missing_light,
            overcap: light_overcap,
            capped: missing_light <= 1e-6,
        },
        ResistCheck {
            damage_type: "Chaos".to_string(),
            resist: chaos_res,
            cap: chaos_res + missing_chaos,
            missing_resist: missing_chaos,
            overcap: chaos_overcap,
            capped: chaos_inoculation || missing_chaos <= 1e-6,
        },
    ];

    for rc in &resists[..3] {
        if floors.elem_capped {
            if !rc.capped {
                findings.push(AuditFinding::error(
                    4,
                    "UNCAPPED_ELEMENTAL_RESIST",
                    format!(
                        "{} Resistance is {:.0}% (missing {:.0}% to engine cap {:.0}%)",
                        rc.damage_type, rc.resist, rc.missing_resist, rc.cap
                    ),
                ));
            }
        } else if rc.resist + 1e-6 < floors.elem_resist_min {
            findings.push(AuditFinding::error(
                4,
                "BELOW_ELEMENTAL_RESIST_FLOOR",
                format!(
                    "{} Resistance is {:.0}%, below milestone floor {:.0}%",
                    rc.damage_type, rc.resist, floors.elem_resist_min
                ),
            ));
        }

        if floors.elem_overcap_min > 0.0 && rc.overcap + 1e-6 < floors.elem_overcap_min {
            findings.push(AuditFinding::error(
                4,
                "BELOW_ELEMENTAL_OVERCAP_FLOOR",
                format!(
                    "{} Resistance overcap is +{:.0}%, below required +{:.0}%",
                    rc.damage_type, rc.overcap, floors.elem_overcap_min
                ),
            ));
        }
    }

    let chaos_rc = &resists[3];
    if floors.chaos_capped_or_ci {
        if !chaos_inoculation && !chaos_rc.capped {
            findings.push(AuditFinding::error(
                4,
                "UNCAPPED_CHAOS_RESIST",
                format!(
                    "Chaos Resistance is {:.0}% (missing {:.0}% to engine cap {:.0}%) without Chaos Inoculation",
                    chaos_rc.resist, chaos_rc.missing_resist, chaos_rc.cap
                ),
            ));
        }
    } else if !chaos_inoculation && chaos_rc.resist + 1e-6 < floors.chaos_resist_min {
        findings.push(AuditFinding::error(
            4,
            "BELOW_CHAOS_RESIST_FLOOR",
            format!(
                "Chaos Resistance is {:.0}%, below milestone floor {:.0}%",
                chaos_rc.resist, floors.chaos_resist_min
            ),
        ));
    }

    let max_hits = vec![
        build_max_hit_check(
            "Physical",
            phys_max_hit,
            phys_enemy_dmg,
            floors.phys_max_hit,
        ),
        build_max_hit_check("Fire", fire_max_hit, fire_enemy_dmg, floors.elem_max_hit),
        build_max_hit_check("Cold", cold_max_hit, cold_enemy_dmg, floors.elem_max_hit),
        build_max_hit_check(
            "Lightning",
            light_max_hit,
            light_enemy_dmg,
            floors.elem_max_hit,
        ),
        build_max_hit_check(
            "Chaos",
            chaos_max_hit,
            chaos_enemy_dmg,
            floors.chaos_max_hit,
        ),
    ];

    for mh in &max_hits {
        if !mh.passed {
            let code = match mh.damage_type.as_str() {
                "Physical" => "BELOW_PHYS_MAX_HIT_FLOOR",
                "Chaos" => "BELOW_CHAOS_MAX_HIT_FLOOR",
                _ => "BELOW_ELEM_MAX_HIT_FLOOR",
            };
            findings.push(AuditFinding::error(
                4,
                code,
                format!(
                    "{} Max Hit is {:.0} ({:.2}x EnemyDamage {:.0}), below floor {:.0}",
                    mh.damage_type,
                    mh.max_hit,
                    mh.max_hit_to_enemy_damage_ratio,
                    mh.enemy_damage,
                    mh.floor
                ),
            ));
        }
    }

    let extra_pool = ward.max(0.0) + mom_mana.max(0.0);
    let extra_recovery = if chaos_inoculation {
        0.0
    } else {
        life_recoup_avg.max(0.0) + life_on_hit.max(0.0)
    } + if energy_shield > 0.0 {
        es_recoup_avg.max(0.0) + es_on_hit.max(0.0)
    } else {
        0.0
    } + if ward > 0.0 { ward_regen.max(0.0) } else { 0.0 }
        + mom_recovery;
    let rec = compute_continuous_recovery_with_extras(
        floors,
        &RecoveryInputs {
            chaos_inoculation,
            life,
            energy_shield,
            life_regen_recovery,
            es_regen_recovery,
            es_recharge,
            life_leech_rate,
            es_leech_rate,
            life_flask_recovery,
            extra_pool,
            extra_recovery,
        },
    );

    if rec.has_life_degen {
        findings.push(AuditFinding::error(
            4,
            "NEGATIVE_NET_REGEN",
            format!(
                "net Life regeneration is negative ({life_regen_recovery:.1}/s; ES={es_regen_recovery:.1}/s) — Life degen cannot be masked by ES regen"
            ),
        ));
    }
    if rec.has_es_degen {
        findings.push(AuditFinding::error(
            4,
            "NEGATIVE_NET_REGEN",
            format!(
                "net Energy Shield regeneration is negative ({es_regen_recovery:.1}/s; Life={life_regen_recovery:.1}/s)"
            ),
        ));
    }

    if !rec.has_recovery_plan {
        findings.push(AuditFinding::error(
            4,
            "MISSING_RECOVERY_PLAN",
            format!(
                "build has no continuous positive Life/ES regeneration, leech, or usable Life Flask recovery plan (delayed es_recharge={:.1}/s, life_recharge={life_recharge:.1}/s excluded)",
                rec.es_recharge_val
            ),
        ));
    }

    if rec.missing_recovery_floor {
        findings.push(AuditFinding::error(
            4,
            "BELOW_RECOVERY_FLOOR",
            format!(
                "continuous recovery is {:.1}/s ({:.1}% of {:.0} pool), below floor {:.1}%/s (regen={:.1}, leech={:.1}; delayed es_recharge={:.1}, life_recharge={:.1} excluded)",
                rec.total_recovery_per_sec,
                rec.recovery_pct_of_pool,
                rec.primary_pool,
                floors.min_recovery_pct_of_pool,
                rec.net_regen,
                rec.leech_total,
                rec.es_recharge_val,
                life_recharge
            ),
        ));
    }

    let recovery = RecoverySummary {
        primary_pool: rec.primary_pool,
        life,
        energy_shield,
        chaos_inoculation,
        life_regen_recovery,
        es_regen_recovery,
        net_regen: rec.net_regen,
        life_leech_rate,
        es_leech_rate,
        es_recharge: rec.es_recharge_val,
        life_recharge,
        life_flask_recovery,
        total_recovery_per_sec: rec.total_recovery_per_sec,
        recovery_pct_of_pool: rec.recovery_pct_of_pool,
    };

    let engine_ailment_ctx = EngineAilmentStats {
        chaos_inoculation,
        life,
        energy_shield,
        stun_avoid,
        stun_threshold,
        ailment_threshold,
        freeze_avoid,
        bleed_avoid,
        poison_avoid,
        shock_avoid,
        ignite_avoid,
        chill_avoid,
        curse_avoid,
    };

    let mut ailment_answers: Vec<AilmentAnswerCheck> = Vec::new();
    for req_ailment in &floors.required_ailments {
        let check = verify_ailment_answer(req_ailment, spec, &engine_ailment_ctx, graph, db)?;
        if !check.answered {
            let code = if check.source == "missing" {
                "MISSING_AILMENT_ANSWER"
            } else {
                "UNVERIFIED_AILMENT_ANSWER"
            };
            findings.push(AuditFinding::error(4, code, check.detail.clone()));
        }
        ailment_answers.push(check);
    }

    if let Some(diag) = detect_staged_channel_dps_from_eval(eval) {
        findings.push(AuditFinding::warning(
            2,
            "STAGED_CHANNEL_DPS_INFLATED",
            diag.warning_message(),
        ));
    }

    let passed = findings
        .iter()
        .all(|f| f.severity != FindingSeverity::Error);

    Ok(Pass4SurvivabilityReport {
        passed,
        total_ehp,
        armour,
        evasion,
        chaos_inoculation,
        resists,
        max_hits,
        recovery,
        ailment_answers,
        findings,
    })
}

fn build_max_hit_check(
    damage_type: &str,
    max_hit: f64,
    enemy_damage: f64,
    floor: f64,
) -> MaxHitCheck {
    let ratio = if enemy_damage > 0.0 {
        if max_hit.is_infinite() {
            f64::INFINITY
        } else {
            max_hit / enemy_damage
        }
    } else {
        0.0
    };
    MaxHitCheck {
        damage_type: damage_type.to_string(),
        max_hit,
        enemy_damage,
        max_hit_to_enemy_damage_ratio: ratio,
        floor,
        passed: max_hit + 1e-6 >= floor,
    }
}
