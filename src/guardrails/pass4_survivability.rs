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
    AuditFinding, FindingSeverity, detect_staged_channel_dps_from_eval, has_mind_over_matter_spec,
    is_chaos_inoculation,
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
    let eff_life_regen = if inp.chaos_inoculation {
        inp.life_regen_recovery.min(0.0)
    } else {
        inp.life_regen_recovery
    };
    let eff_life_leech = if inp.chaos_inoculation {
        0.0
    } else {
        inp.life_leech_rate
    };
    let net_regen = eff_life_regen + inp.es_regen_recovery;
    let leech_total = eff_life_leech + inp.es_leech_rate;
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

    let has_continuous_regen = (!inp.chaos_inoculation && inp.life_regen_recovery > 0.0)
        || (inp.energy_shield > 0.0 && inp.es_regen_recovery > 0.0);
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
    let req = |k: &str| keys.require_f64(eval, k);
    let opt = |k: &str| -> Result<f64> { Ok(keys.optional_f64(eval, k)?.unwrap_or(0.0)) };

    let mut max_hits = Vec::with_capacity(5);
    for (dmg, floor, code) in [
        ("Physical", floors.phys_max_hit, "BELOW_PHYS_MAX_HIT_FLOOR"),
        ("Fire", floors.elem_max_hit, "BELOW_ELEM_MAX_HIT_FLOOR"),
        ("Cold", floors.elem_max_hit, "BELOW_ELEM_MAX_HIT_FLOOR"),
        ("Lightning", floors.elem_max_hit, "BELOW_ELEM_MAX_HIT_FLOOR"),
        ("Chaos", floors.chaos_max_hit, "BELOW_CHAOS_MAX_HIT_FLOOR"),
    ] {
        let mh = build_max_hit_check(
            dmg,
            req(&format!("{dmg}MaximumHitTaken"))?,
            req(&format!("{dmg}EnemyDamage"))?,
            floor,
        );
        if !mh.passed {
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
        max_hits.push(mh);
    }

    let (total_ehp, life, energy_shield, armour, evasion) = (
        req("TotalEHP")?,
        req("Life")?,
        req("EnergyShield")?,
        req("Armour")?,
        req("Evasion")?,
    );
    let (life_regen_recovery, es_regen_recovery) =
        (req("LifeRegenRecovery")?, req("EnergyShieldRegenRecovery")?);
    let (es_recharge, life_recharge, life_leech_rate, es_leech_rate, life_flask_recovery) = (
        opt("EnergyShieldRecharge")?,
        opt("LifeRecharge")?,
        opt("LifeLeechRateTotal")?,
        opt("EnergyShieldLeechRateTotal")?,
        opt("LifeFlaskRecovery")?,
    );
    let (life_recoup_avg, es_recoup_avg, life_on_hit, es_on_hit, ward, ward_regen) = (
        opt("LifeRecoupRecoveryAvg")?,
        opt("EnergyShieldRecoupRecoveryAvg")?,
        opt("LifeOnHitRate")?,
        opt("EnergyShieldOnHitRate")?,
        opt("Ward")?,
        opt("WardRegenRecovery")?,
    );
    let has_mom = keys
        .optional_f64(eval, "sharedMindOverMatter")?
        .map_or_else(|| has_mind_over_matter_spec(spec), |v| v > 0.0);
    let (mom_mana, mom_recovery) = if has_mom {
        (
            opt("Mana")?,
            (opt("ManaRegenRecovery")? + opt("ManaLeechRateTotal")? + opt("ManaOnHitRate")?)
                .max(0.0),
        )
    } else {
        (0.0, 0.0)
    };

    let (chaos_res, missing_chaos) = (req("ChaosResist")?, req("MissingChaosResist")?);
    let chaos_max_hit = max_hits[4].max_hit;
    let chaos_inoculation = is_chaos_inoculation(life, chaos_max_hit, chaos_res, missing_chaos);

    let mut resists = Vec::with_capacity(4);
    for dmg in ["Fire", "Cold", "Lightning"] {
        resists.push(build_resist_check(
            dmg,
            req(&format!("{dmg}Resist"))?,
            req(&format!("Missing{dmg}Resist"))?,
            req(&format!("{dmg}ResistOverCap"))?,
            false,
        ));
    }
    resists.push(build_resist_check(
        "Chaos",
        chaos_res,
        missing_chaos,
        req("ChaosResistOverCap")?,
        chaos_inoculation,
    ));
    check_resist_floors(4, None, &resists, chaos_inoculation, floors, &mut findings);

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
            format!("net Life regeneration is negative ({life_regen_recovery:.1}/s; ES={es_regen_recovery:.1}/s) — Life degen cannot be masked by ES regen"),
        ));
    }
    if rec.has_es_degen {
        findings.push(AuditFinding::error(
            4,
            "NEGATIVE_NET_REGEN",
            format!("net Energy Shield regeneration is negative ({es_regen_recovery:.1}/s; Life={life_regen_recovery:.1}/s)"),
        ));
    }
    if !rec.has_recovery_plan {
        findings.push(AuditFinding::error(
            4,
            "MISSING_RECOVERY_PLAN",
            format!("build has no continuous positive Life/ES regeneration, leech, or usable Life Flask recovery plan (delayed es_recharge={:.1}/s, life_recharge={life_recharge:.1}/s excluded)", rec.es_recharge_val),
        ));
    }
    if rec.missing_recovery_floor {
        findings.push(AuditFinding::error(
            4,
            "BELOW_RECOVERY_FLOOR",
            format!(
                "continuous recovery is {:.1}/s ({:.1}% of {:.0} pool), below floor {:.1}%/s (regen={:.1}, leech={:.1}; delayed es_recharge={:.1}, life_recharge={:.1} excluded)",
                rec.total_recovery_per_sec, rec.recovery_pct_of_pool, rec.primary_pool,
                floors.min_recovery_pct_of_pool, rec.net_regen, rec.leech_total, rec.es_recharge_val, life_recharge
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
        charm_limit: keys
            .optional_f64(eval, "CharmLimit")?
            .map(|v| v.clamp(0.0, 3.0).floor() as usize),
        stun_avoid: req("StunAvoidChance")?,
        stun_threshold: req("StunThreshold")?,
        ailment_threshold: req("AilmentThreshold")?,
        freeze_avoid: req("FreezeAvoidChance")?,
        bleed_avoid: req("BleedAvoidChance")?,
        poison_avoid: req("PoisonAvoidChance")?,
        shock_avoid: opt("ShockAvoidChance")?,
        ignite_avoid: opt("IgniteAvoidChance")?,
        chill_avoid: opt("ChillAvoidChance")?,
        curse_avoid: opt("CurseAvoidChance")?,
    };

    let mut ailment_answers = Vec::new();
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

pub(crate) fn check_resist_floors(
    pass: u8,
    swap_ws: Option<u8>,
    resists: &[ResistCheck],
    chaos_inoculation: bool,
    floors: &SurvivabilityFloors,
    findings: &mut Vec<AuditFinding>,
) -> bool {
    let before = findings.len();
    let (prefix, verb) = match swap_ws {
        Some(ws) => (format!("Weapon Set {ws}: "), "drops to"),
        None => (String::new(), "is"),
    };
    let code_for = |normal: &'static str| {
        if swap_ws.is_some() {
            "SWAP_RESIST_FLOOR_FAILED"
        } else {
            normal
        }
    };

    let check_one = |rc: &ResistCheck,
                     require_cap: bool,
                     min_floor: f64,
                     uncapped_code: &'static str,
                     floor_code: &'static str,
                     tail: &str|
     -> Option<AuditFinding> {
        if require_cap {
            (!rc.capped).then(|| {
                AuditFinding::error(
                    pass,
                    code_for(uncapped_code),
                    format!(
                        "{prefix}{} Resistance {verb} {:.0}% (missing {:.0}% to engine cap {:.0}%){tail}",
                        rc.damage_type, rc.resist, rc.missing_resist, rc.cap
                    ),
                )
            })
        } else {
            (rc.resist + 1e-6 < min_floor).then(|| {
                AuditFinding::error(
                    pass,
                    code_for(floor_code),
                    format!(
                        "{prefix}{} Resistance {verb} {:.0}%, below milestone floor {:.0}%",
                        rc.damage_type, rc.resist, min_floor
                    ),
                )
            })
        }
    };

    for rc in &resists[..3] {
        findings.extend(check_one(
            rc,
            floors.elem_capped,
            floors.elem_resist_min,
            "UNCAPPED_ELEMENTAL_RESIST",
            "BELOW_ELEMENTAL_RESIST_FLOOR",
            "",
        ));
        if floors.elem_overcap_min > 0.0 && rc.overcap + 1e-6 < floors.elem_overcap_min {
            findings.push(AuditFinding::error(
                pass,
                code_for("BELOW_ELEMENTAL_OVERCAP_FLOOR"),
                format!(
                    "{prefix}{} Resistance overcap {verb} +{:.0}%, below required +{:.0}%",
                    rc.damage_type, rc.overcap, floors.elem_overcap_min
                ),
            ));
        }
    }

    if !chaos_inoculation {
        let tail = if swap_ws.is_some() {
            ""
        } else {
            " without Chaos Inoculation"
        };
        findings.extend(check_one(
            &resists[3],
            floors.chaos_capped_or_ci,
            floors.chaos_resist_min,
            "UNCAPPED_CHAOS_RESIST",
            "BELOW_CHAOS_RESIST_FLOOR",
            tail,
        ));
    }
    findings.len() == before
}

pub(crate) fn build_resist_check(
    damage_type: &str,
    resist: f64,
    missing_resist: f64,
    overcap: f64,
    force_capped: bool,
) -> ResistCheck {
    ResistCheck {
        damage_type: damage_type.to_string(),
        resist,
        cap: resist + missing_resist,
        missing_resist,
        overcap,
        capped: force_capped || missing_resist <= 1e-6,
    }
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
