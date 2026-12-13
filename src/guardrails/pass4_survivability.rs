use std::collections::BTreeSet;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::buildspec::{AilmentAnswer, BuildSpec};
use crate::db::IndexDb;
use crate::pob::EvalOutput;
use crate::tree::PassiveGraph;

use super::output_keys::OutputKeyRegistry;
use super::profiles::SurvivabilityFloors;
use super::types::{
    AuditFinding, FindingSeverity, detect_staged_channel_dps_from_eval, is_chaos_inoculation,
    parse_charm_slot_index, parse_raw_item_header, strip_canonical_entity_prefix,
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
    pub max_hit: f64,
    pub enemy_damage: f64,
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_continuous_recovery(
    floors: &SurvivabilityFloors,
    chaos_inoculation: bool,
    life: f64,
    energy_shield: f64,
    life_regen_recovery: f64,
    es_regen_recovery: f64,
    es_recharge: f64,
    life_leech_rate: f64,
    es_leech_rate: f64,
    life_flask_recovery: f64,
) -> ContinuousRecoveryEval {
    let primary_pool = if chaos_inoculation {
        energy_shield
    } else {
        life + energy_shield
    };
    let net_regen = life_regen_recovery + es_regen_recovery;
    let leech_total = life_leech_rate + es_leech_rate;
    let es_recharge_val = if energy_shield > 0.0 { es_recharge } else { 0.0 };
    // M12: delayed ES/Life recharge is strictly excluded from continuous sustained recovery.
    let total_recovery_per_sec = net_regen + leech_total;
    let recovery_pct_of_pool = if primary_pool > 0.0 {
        (total_recovery_per_sec / primary_pool) * 100.0
    } else {
        0.0
    };

    let has_life_degen = floors.require_net_positive_regen && life_regen_recovery < -1e-6;
    let has_es_degen =
        floors.require_net_positive_regen && energy_shield > 0.0 && es_regen_recovery < -1e-6;

    let has_continuous_regen =
        life_regen_recovery > 0.0 || (energy_shield > 0.0 && es_regen_recovery > 0.0);
    let has_life_flask = !chaos_inoculation && life_flask_recovery > 0.0;
    let has_recovery_plan =
        !floors.require_recovery_plan || has_continuous_regen || leech_total > 0.0 || has_life_flask;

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

    // 1. Read every required defensive output strictly via OutputKeyRegistry.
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
    // PoB2 `CalcDefence.lua:1762-1818` omits `EnergyShieldRecharge` when keystones like
    // Eternal Youth (`33404`) set `EnergyShieldRechargeAppliesToLife` + `NoEnergyShieldRecharge`,
    // populating `LifeRecharge` instead (C7).
    let es_recharge = keys.optional_f64(eval, "EnergyShieldRecharge")?.unwrap_or(0.0);
    let life_recharge = keys.optional_f64(eval, "LifeRecharge")?.unwrap_or(0.0);
    // Disabled/non-hit offence paths in `CalcOffence.lua:5255-5286` can omit leech outputs.
    let life_leech_rate = keys.optional_f64(eval, "LifeLeechRateTotal")?.unwrap_or(0.0);
    let es_leech_rate = keys
        .optional_f64(eval, "EnergyShieldLeechRateTotal")?
        .unwrap_or(0.0);
    let life_flask_recovery = keys.optional_f64(eval, "LifeFlaskRecovery")?.unwrap_or(0.0);

    let stun_avoid = keys.require_f64(eval, "StunAvoidChance")?;
    let stun_threshold = keys.require_f64(eval, "StunThreshold")?;
    let ailment_threshold = keys.require_f64(eval, "AilmentThreshold")?;
    let freeze_avoid = keys.require_f64(eval, "FreezeAvoidChance")?;
    let bleed_avoid = keys.require_f64(eval, "BleedAvoidChance")?;
    let poison_avoid = keys.require_f64(eval, "PoisonAvoidChance")?;

    let chaos_inoculation = is_chaos_inoculation(life, chaos_max_hit, chaos_res, missing_chaos);

    // 2. Resist checks (caps derived from engine: cap = resist + missing_resist).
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

    // 3. Per-type Max Hit checks and `MaximumHitTaken / EnemyDamage` context ratios.
    let max_hits = vec![
        build_max_hit_check("Physical", phys_max_hit, phys_enemy_dmg, floors.phys_max_hit),
        build_max_hit_check("Fire", fire_max_hit, fire_enemy_dmg, floors.elem_max_hit),
        build_max_hit_check("Cold", cold_max_hit, cold_enemy_dmg, floors.elem_max_hit),
        build_max_hit_check(
            "Lightning",
            light_max_hit,
            light_enemy_dmg,
            floors.elem_max_hit,
        ),
        build_max_hit_check("Chaos", chaos_max_hit, chaos_enemy_dmg, floors.chaos_max_hit),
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

    // 4. Recovery checks (M12: check Life & ES net regen separately, and distinguish delayed
    //    ES/Life recharge from continuous sustained recovery via shared helper).
    let rec = compute_continuous_recovery(
        floors,
        chaos_inoculation,
        life,
        energy_shield,
        life_regen_recovery,
        es_regen_recovery,
        es_recharge,
        life_leech_rate,
        es_leech_rate,
        life_flask_recovery,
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

    // 5. Required ailment answer verification.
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
    };

    let mut ailment_answers: Vec<AilmentAnswerCheck> = Vec::new();
    for req_ailment in &floors.required_ailments {
        let check = verify_ailment_answer(
            req_ailment,
            spec,
            &engine_ailment_ctx,
            graph,
            db,
        )?;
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

struct EngineAilmentStats {
    chaos_inoculation: bool,
    life: f64,
    energy_shield: f64,
    stun_avoid: f64,
    stun_threshold: f64,
    ailment_threshold: f64,
    freeze_avoid: f64,
    bleed_avoid: f64,
    poison_avoid: f64,
}

fn verify_ailment_answer(
    ailment: &str,
    spec: &BuildSpec,
    stats: &EngineAilmentStats,
    graph: &PassiveGraph,
    db: &IndexDb,
) -> Result<AilmentAnswerCheck> {
    let ail = ailment.trim().to_ascii_lowercase();

    // 1. Check built-in engine immunity first (no explicit [[answers]] required when immune).
    match ail.as_str() {
        "freeze" if stats.freeze_avoid >= 100.0 => {
            return Ok(AilmentAnswerCheck {
                ailment: ailment.to_string(),
                answered: true,
                source: "engine_immunity".to_string(),
                detail: format!("FreezeAvoidChance = {:.0}%", stats.freeze_avoid),
            });
        }
        "bleed" if stats.bleed_avoid >= 100.0 || stats.chaos_inoculation => {
            let reason = if stats.chaos_inoculation {
                "Chaos Inoculation grants Bleeding immunity in PoE 2 1.0".to_string()
            } else {
                format!("BleedAvoidChance = {:.0}%", stats.bleed_avoid)
            };
            return Ok(AilmentAnswerCheck {
                ailment: ailment.to_string(),
                answered: true,
                source: "engine_immunity".to_string(),
                detail: reason,
            });
        }
        "poison" if stats.poison_avoid >= 100.0 || stats.chaos_inoculation => {
            let reason = if stats.chaos_inoculation {
                "Chaos Inoculation grants Chaos/Poison immunity".to_string()
            } else {
                format!("PoisonAvoidChance = {:.0}%", stats.poison_avoid)
            };
            return Ok(AilmentAnswerCheck {
                ailment: ailment.to_string(),
                answered: true,
                source: "engine_immunity".to_string(),
                detail: reason,
            });
        }
        "stun" if stats.stun_avoid >= 100.0 => {
            return Ok(AilmentAnswerCheck {
                ailment: ailment.to_string(),
                answered: true,
                source: "engine_immunity".to_string(),
                detail: format!("StunAvoidChance = {:.0}%", stats.stun_avoid),
            });
        }
        _ => {}
    }

    // 2. Look up declared [[answers]] entries for this ailment and verify at least one exists in the build.
    let matching: Vec<&AilmentAnswer> = spec
        .answers
        .iter()
        .filter(|a| a.ailment.trim().eq_ignore_ascii_case(&ail))
        .collect();

    if matching.is_empty() {
        return Ok(AilmentAnswerCheck {
            ailment: ailment.to_string(),
            answered: false,
            source: "missing".to_string(),
            detail: format!(
                "required ailment '{ailment}' has neither engine immunity nor a declared [[answers]] entry"
            ),
        });
    }

    let mut last_err = String::new();
    for ans in matching {
        match verify_single_declared_answer(&ail, ans, spec, stats, graph, db)? {
            Ok((src, detail)) => {
                return Ok(AilmentAnswerCheck {
                    ailment: ailment.to_string(),
                    answered: true,
                    source: src,
                    detail,
                });
            }
            Err(reason) => {
                last_err = reason;
            }
        }
    }

    Ok(AilmentAnswerCheck {
        ailment: ailment.to_string(),
        answered: false,
        source: "unverified".to_string(),
        detail: last_err,
    })
}

fn verify_single_declared_answer(
    ail: &str,
    ans: &AilmentAnswer,
    spec: &BuildSpec,
    stats: &EngineAilmentStats,
    graph: &PassiveGraph,
    db: &IndexDb,
) -> Result<std::result::Result<(String, String), String>> {
    let kind = ans.kind.trim().to_ascii_lowercase();

    match kind.as_str() {
        "charm" => {
            let Some(item_ref) = ans.item.as_deref().or(ans.id.as_deref()) else {
                return Ok(Err(format!(
                    "charm answer for '{ail}' must specify `item` (item key or slot)"
                )));
            };
            let Some(item) = spec.items.iter().find(|it| {
                it.slot.as_deref().is_some_and(|s| {
                    parse_charm_slot_index(s).is_some_and(|idx| idx <= 3)
                        && (it.key.eq_ignore_ascii_case(item_ref)
                            || s.eq_ignore_ascii_case(item_ref))
                })
            }) else {
                return Ok(Err(format!(
                    "charm answer for '{ail}' references '{item_ref}', which is not equipped in Charm 1..3"
                )));
            };

            let mut candidate_lines = collect_item_stat_lines(&item.raw);
            candidate_lines.extend(load_item_db_lines(&item.raw, db)?);

            if candidate_lines
                .iter()
                .any(|line| line_mitigates_ailment(line, ail))
            {
                return Ok(Ok((
                    format!("charm:{}", item.key),
                    format!(
                        "verified equipped charm '{}' ({})",
                        item.key,
                        item.slot.as_deref().unwrap_or("Charm")
                    ),
                )));
            }
            Ok(Err(format!(
                "equipped charm '{}' does not appear to address '{ail}'",
                item.key
            )))
        }
        "threshold" => {
            // Verify either an explicit passive/item reference OR engine threshold investment.
            if let Some(item_ref) = ans.item.as_deref() {
                if let Some(item) = find_equipped_or_socketed_item(spec, item_ref) {
                    let mut lines = collect_item_stat_lines(&item.raw);
                    lines.extend(load_item_db_lines(&item.raw, db)?);
                    if lines
                        .iter()
                        .any(|l| line_has_ailment_threshold(&clean_stat_for_match(l), ail))
                    {
                        return Ok(Ok((
                            format!("threshold:item:{}", item.key),
                            format!("verified threshold answer on equipped item '{}'", item.key),
                        )));
                    }
                    return Ok(Err(format!(
                        "threshold answer item '{}' has no threshold modifier for '{ail}'",
                        item.key
                    )));
                }
                return Ok(Err(format!(
                    "threshold answer for '{ail}' references missing item '{item_ref}'"
                )));
            }
            if let Some(id_ref) = ans.id.as_deref() {
                if verify_allocated_passive_with_predicate(spec, id_ref, graph, db, |line| {
                    line_has_ailment_threshold(&clean_stat_for_match(line), ail)
                })? {
                    return Ok(Ok((
                        format!("threshold:passive:{id_ref}"),
                        format!("verified threshold passive '{id_ref}' for '{ail}'"),
                    )));
                }
                return Ok(Err(format!(
                    "threshold answer for '{ail}' references unallocated or unrelated passive '{id_ref}'"
                )));
            }
            // No explicit item/id: verify engine threshold is invested above uninvested baseline.
            // On Chaos Inoculation (`Life == 1`, C10), compare against `energy_shield` instead of
            // `life` so naked Lv92 CI characters (`AilmentThreshold = 1`) cannot pass!
            let ok = if stats.chaos_inoculation {
                stats.energy_shield > 0.0
                    && match ail {
                        "stun" => {
                            stats.stun_threshold >= stats.energy_shield * 0.5
                                || stats.stun_avoid >= 50.0
                        }
                        _ => stats.ailment_threshold >= stats.energy_shield * 0.5,
                    }
            } else {
                stats.life > 0.0
                    && match ail {
                        "stun" => {
                            stats.stun_threshold > stats.life * 1.15 || stats.stun_avoid >= 50.0
                        }
                        _ => stats.ailment_threshold > stats.life * 0.6,
                    }
            };
            if ok {
                Ok(Ok((
                    "threshold:engine".to_string(),
                    format!(
                        "engine threshold verified (StunThreshold={:.0}, AilmentThreshold={:.0}, StunAvoid={:.0}%)",
                        stats.stun_threshold, stats.ailment_threshold, stats.stun_avoid
                    ),
                )))
            } else {
                Ok(Err(format!(
                    "threshold answer for '{ail}' is not backed by invested engine threshold (StunThreshold={:.0}, AilmentThreshold={:.0}, Life={:.0}, ES={:.0}, CI={})",
                    stats.stun_threshold,
                    stats.ailment_threshold,
                    stats.life,
                    stats.energy_shield,
                    stats.chaos_inoculation
                )))
            }
        }
        "immunity" | "passive" | "item" | "flask" | "gem" => {
            if let Some(item_ref) = ans.item.as_deref() {
                if kind == "gem" || kind == "passive" {
                    return Ok(Err(format!(
                        "{kind} answer for '{ail}' should specify `id`, not `item`"
                    )));
                }
                if let Some(item) = find_equipped_or_socketed_item(spec, item_ref) {
                    let mut lines = collect_item_stat_lines(&item.raw);
                    lines.extend(load_item_db_lines(&item.raw, db)?);
                    if lines.iter().any(|line| line_mitigates_ailment(line, ail)) {
                        return Ok(Ok((
                            format!("{kind}:item:{}", item.key),
                            format!("verified {kind} answer on item '{}'", item.key),
                        )));
                    }
                    return Ok(Err(format!(
                        "{kind} answer item '{}' does not mitigate '{ail}'",
                        item.key
                    )));
                }
                return Ok(Err(format!(
                    "{kind} answer for '{ail}' references unequipped item '{item_ref}'"
                )));
            }
            if let Some(id_ref) = ans.id.as_deref() {
                if kind == "item" || kind == "flask" {
                    if let Some(item) = find_equipped_or_socketed_item(spec, id_ref) {
                        let mut lines = collect_item_stat_lines(&item.raw);
                        lines.extend(load_item_db_lines(&item.raw, db)?);
                        if lines.iter().any(|line| line_mitigates_ailment(line, ail)) {
                            return Ok(Ok((
                                format!("{kind}:item:{}", item.key),
                                format!("verified {kind} answer on item '{}'", item.key),
                            )));
                        }
                        return Ok(Err(format!(
                            "{kind} answer item '{}' does not mitigate '{ail}'",
                            item.key
                        )));
                    }
                    return Ok(Err(format!(
                        "{kind} answer for '{ail}' references unequipped item '{id_ref}'"
                    )));
                }
                if kind != "gem"
                    && verify_allocated_passive_with_predicate(spec, id_ref, graph, db, |line| {
                        line_mitigates_ailment(line, ail)
                    })?
                {
                    return Ok(Ok((
                        format!("{kind}:passive:{id_ref}"),
                        format!("verified {kind} passive '{id_ref}' for '{ail}'"),
                    )));
                }
                if kind != "passive"
                    && verify_enabled_gem_with_ailment(spec, id_ref, ail, db)?
                {
                    return Ok(Ok((
                        format!("{kind}:gem:{id_ref}"),
                        format!("verified {kind} gem '{id_ref}' for '{ail}'"),
                    )));
                }
                return Ok(Err(format!(
                    "{kind} answer for '{ail}' could not verify {kind} '{id_ref}' mitigates '{ail}' in build/poe2.db"
                )));
            }
            Ok(Err(format!(
                "{kind} answer for '{ail}' must specify `item` or `id` (or achieve 100% engine avoidance)"
            )))
        }
        other => Ok(Err(format!(
            "unrecognized ailment answer kind '{other}' for '{ail}' (expected charm, immunity, threshold, passive, item, flask, or gem)"
        ))),
    }
}

fn find_equipped_or_socketed_item<'a>(
    spec: &'a BuildSpec,
    item_ref: &str,
) -> Option<&'a crate::buildspec::ItemSpec> {
    let norm_ref = strip_canonical_entity_prefix("item", item_ref);
    if norm_ref.is_empty() {
        return None;
    }
    spec.items.iter().find(|it| {
        let active_item = it.slot.as_deref().is_some_and(|s| !s.is_empty())
            || spec.tree.jewels.values().any(|k| k == &it.key);
        active_item
            && (it.key.eq_ignore_ascii_case(norm_ref)
                || it
                    .slot
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(norm_ref)))
    })
}

fn collect_item_stat_lines(raw: &str) -> Vec<String> {
    raw.lines()
        .map(str::trim)
        .filter(|l| {
            !l.is_empty()
                && *l != "--------"
                && !l.starts_with("Rarity:")
                && !l.starts_with("Item Class:")
                && !l.starts_with("Quality:")
                && !l.starts_with("LevelReq:")
                && !l.starts_with("Implicits:")
                && !l.starts_with("Sockets:")
                && !l.starts_with("Item Level:")
                && !l.starts_with("Unique ID:")
        })
        .map(ToString::to_string)
        .collect()
}

fn load_item_db_lines(raw: &str, db: &IndexDb) -> Result<Vec<String>> {
    let (_r, title, base_name) = parse_raw_item_header(raw);
    let mut lines = Vec::new();
    if let Some(bn) = base_name.as_deref()
        && let Some(row) = db.connection().query_row(
            "SELECT json FROM entities WHERE kind = 'base' AND LOWER(name) = LOWER(?1) LIMIT 1",
            [bn],
            |r| r.get::<_, String>(0),
        ).ok()
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&row)
    {
        for field in ["implicit_lines", "explicit_lines", "lines"] {
            if let Some(arr) = val.get(field).and_then(serde_json::Value::as_array) {
                for entry in arr {
                    if let Some(s) = entry.as_str() {
                        lines.push(s.to_string());
                    }
                }
            }
        }
    }
    if let Some(utitle) = title.as_deref()
        && let Some(row) = db.connection().query_row(
            "SELECT json FROM entities WHERE kind = 'unique' AND LOWER(name) = LOWER(?1) LIMIT 1",
            [utitle],
            |r| r.get::<_, String>(0),
        ).ok()
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&row)
    {
        for field in ["implicit_lines", "explicit_lines", "buff_lines", "lines"] {
            if let Some(arr) = val.get(field).and_then(serde_json::Value::as_array) {
                for entry in arr {
                    if let Some(s) = entry.as_str() {
                        lines.push(s.to_string());
                    }
                }
            }
        }
    }
    Ok(lines)
}

fn verify_allocated_passive_with_predicate<F>(
    spec: &BuildSpec,
    passive_ref: &str,
    graph: &PassiveGraph,
    db: &IndexDb,
    predicate: F,
) -> Result<bool>
where
    F: Fn(&str) -> bool,
{
    let norm_ref = strip_canonical_entity_prefix("passive", passive_ref);
    if norm_ref.is_empty() {
        return Ok(false);
    }

    let mut alloc: BTreeSet<u32> = BTreeSet::new();
    alloc.extend(spec.tree.nodes.iter().copied());
    alloc.extend(spec.tree.weapon_set_1.iter().copied());
    alloc.extend(spec.tree.weapon_set_2.iter().copied());
    alloc.extend(spec.tree.weapon_set_3.iter().copied());

    let cls = Some(spec.character.class.as_str());
    let asc = if spec.character.ascendancy.is_empty() {
        None
    } else {
        Some(spec.character.ascendancy.as_str())
    };
    let scope = asc.or(cls);

    for &nid in &alloc {
        let id_matches = norm_ref
            .parse::<u32>()
            .is_ok_and(|parsed| parsed == nid);
        let node = graph.resolve_node(nid, cls, asc);
        let name_matches = node
            .as_ref()
            .is_some_and(|n| n.name.eq_ignore_ascii_case(norm_ref));
        if id_matches || name_matches {
            let stats: Vec<String> = match db.inspect_node(&nid.to_string(), scope) {
                Ok(insp) => insp.stats,
                Err(_) => node.map(|n| n.stats.clone()).unwrap_or_default(),
            };
            if stats.iter().any(|line| predicate(line)) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn verify_enabled_gem_with_ailment(
    spec: &BuildSpec,
    gem_ref: &str,
    ail: &str,
    db: &IndexDb,
) -> Result<bool> {
    let norm_ref = strip_canonical_entity_prefix("gem", gem_ref);
    if norm_ref.is_empty() {
        return Ok(false);
    }

    let mut candidate_ids: BTreeSet<String> = BTreeSet::new();
    candidate_ids.insert(norm_ref.to_string());
    if let Ok(mut stmt) = db.connection().prepare(
        "SELECT id FROM entities WHERE kind IN ('gem', 'support', 'skill') AND LOWER(name) = LOWER(?1)",
    ) {
        let rows = stmt.query_map([norm_ref], |r| r.get::<_, String>(0))?;
        for row in rows {
            candidate_ids.insert(row?);
        }
    }

    let mut matched_ids: Vec<(String, bool)> = Vec::new();
    for group in &spec.skills {
        if !group.enabled {
            continue;
        }
        for gem in &group.gems {
            if !gem.enabled {
                continue;
            }
            if !gem.id.is_empty() && candidate_ids.iter().any(|c| c.eq_ignore_ascii_case(&gem.id)) {
                matched_ids.push((gem.id.clone(), false));
            } else if let Some(sid) = gem.skill_id.as_deref()
                && candidate_ids.iter().any(|c| c.eq_ignore_ascii_case(sid))
            {
                matched_ids.push((sid.to_string(), true));
            }
        }
    }
    if matched_ids.is_empty() {
        return Ok(false);
    }

    for (id, skill_only) in matched_ids {
        let mut texts: Vec<String> = Vec::new();
        let row_opt = if skill_only {
            db.get_entity("skill", &id, "")?
        } else {
            db.get_entity("gem", &id, "")?
                .or(db.get_entity("support", &id, "")?)
                .or(db.get_entity("skill", &id, "")?)
        };
        let Some(row) = row_opt else {
            continue;
        };
        collect_gem_or_skill_texts(&row.json, &mut texts);
        if let Some(ge_id) = row
            .json
            .get("granted_effect_id")
            .and_then(serde_json::Value::as_str)
            && let Some(skill_row) = db.get_entity("skill", ge_id, "")?
        {
            collect_gem_or_skill_texts(&skill_row.json, &mut texts);
        }
        if let Some(extra_ids) = row
            .json
            .get("additional_granted_effect_ids")
            .and_then(serde_json::Value::as_array)
        {
            for eid_val in extra_ids {
                if let Some(eid) = eid_val.as_str()
                    && let Some(skill_row) = db.get_entity("skill", eid, "")?
                {
                    collect_gem_or_skill_texts(&skill_row.json, &mut texts);
                }
            }
        }

        if texts.iter().any(|t| line_mitigates_ailment(t, ail)) {
            return Ok(true);
        }
    }

    Ok(false)
}

fn collect_gem_or_skill_texts(json: &serde_json::Value, out: &mut Vec<String>) {
    if let Some(desc) = json.get("description").and_then(serde_json::Value::as_str) {
        for sentence in desc.split(['.', '\n']) {
            let s = sentence.trim();
            if !s.is_empty() {
                out.push(s.to_string());
            }
        }
    }
    if let Some(add) = json
        .get("additional_descriptions")
        .and_then(serde_json::Value::as_array)
    {
        for entry in add {
            if let Some(desc) = entry.as_str() {
                for sentence in desc.split(['.', '\n']) {
                    let s = sentence.trim();
                    if !s.is_empty() {
                        out.push(s.to_string());
                    }
                }
            }
        }
    }
    if let Some(cov) = json
        .get("coverage_lines")
        .and_then(serde_json::Value::as_array)
    {
        for entry in cov {
            if let Some(line) = entry.get("line").and_then(serde_json::Value::as_str) {
                for part in line.lines() {
                    let s = part.trim();
                    if !s.is_empty() {
                        out.push(s.to_string());
                    }
                }
            }
        }
    }
}

/// Strip `[Tag|Display]` skilltree markup down to clean text for keyword matching.
fn clean_stat_for_match(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        if let Some(close) = after.find(']') {
            let inner = &after[..close];
            if let Some((_, display)) = inner.split_once('|') {
                out.push_str(display);
            } else {
                out.push_str(inner);
            }
            rest = &after[close + 1..];
        } else {
            out.push('[');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn is_elemental_ailment(ail: &str) -> bool {
    matches!(ail, "freeze" | "chill" | "shock" | "ignite" | "burn")
}

fn is_damaging_ailment(ail: &str) -> bool {
    matches!(ail, "bleed" | "bleeding" | "poison" | "ignite" | "burn")
}

fn line_targets_ailment(lower: &str, ail: &str) -> bool {
    if ailment_keywords(ail).iter().any(|kw| lower.contains(kw)) {
        return true;
    }
    if is_elemental_ailment(ail) && lower.contains("elemental ailment") {
        return true;
    }
    if is_damaging_ailment(ail) && lower.contains("damaging ailment") {
        return true;
    }
    lower.contains("all ailments")
        || lower.contains("from ailments")
        || lower.contains("that ailment from yourself")
        || lower.contains("ailments on you")
}

fn line_has_ailment_threshold(lower: &str, ail: &str) -> bool {
    if !lower.contains("threshold") || lower.contains("enemy") {
        return false;
    }
    match ail {
        "stun" => {
            lower.contains("stun threshold")
                || (lower.contains("stun") && lower.contains("threshold"))
        }
        _ if is_elemental_ailment(ail) => {
            lower.contains("elemental ailment threshold")
                || lower.contains("ailment threshold")
                || ailment_keywords(ail).iter().any(|kw| lower.contains(kw))
        }
        _ => {
            lower.contains("ailment threshold")
                || ailment_keywords(ail).iter().any(|kw| lower.contains(kw))
        }
    }
}

fn line_mitigates_ailment(line: &str, ail: &str) -> bool {
    let lower = clean_stat_for_match(line).to_ascii_lowercase();
    if line_has_ailment_threshold(&lower, ail) {
        return true;
    }
    if !line_targets_ailment(&lower, ail) {
        return false;
    }
    // Reject purely offensive or non-mitigating lines (e.g., "cannot inflict Bleeding",
    // "chance to Poison on Hit", "immune to your ailments").
    if lower.contains("cannot inflict")
        || lower.contains("cannot cause")
        || lower.contains("cannot be evaded")
    {
        return false;
    }

    lower.contains("immune")
        || lower.contains("immunity")
        || lower.contains("unaffected by")
        || lower.contains("avoid")
        || lower.contains("remove")
        || lower.contains("cured")
        || lower.contains("purge")
        || lower.contains("used when")
        || ((lower.contains("cannot be ") || lower.contains("cannot suffer "))
            && !lower.contains("cannot be supported"))
}

fn ailment_keywords(ail: &str) -> &'static [&'static str] {
    match ail {
        "freeze" => &["freeze", "frozen", "thawing"],
        "bleed" | "bleeding" => &["bleed", "bleeding", "staunching"],
        "poison" => &["poison", "poisoned", "antidote"],
        "stun" => &["stun", "stunned", "heavy stun", "light stun", "stone charm", "unwavering"],
        "shock" => &["shock", "shocked", "grounding"],
        "ignite" | "burn" => &["ignite", "ignited", "burn", "dousing"],
        "chill" => &["chill", "chilled"],
        "slow" => &["slow", "slowed", "silver charm"],
        "curse" => &["curse", "cursed", "cleansing"],
        _ => &["ailment"],
    }
}
