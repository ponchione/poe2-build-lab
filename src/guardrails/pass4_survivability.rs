use std::collections::BTreeSet;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::buildspec::{AilmentAnswer, BuildSpec};
use crate::db::IndexDb;
use crate::pob::EvalOutput;
use crate::tree::PassiveGraph;

use super::output_keys::OutputKeyRegistry;
use super::profiles::SurvivabilityFloors;
use super::types::{AuditFinding, FindingSeverity, parse_charm_slot_index, parse_raw_item_header};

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
    let es_recharge = keys.require_f64(eval, "EnergyShieldRecharge")?;
    let life_leech_rate = keys.require_f64(eval, "LifeLeechRateTotal")?;
    let es_leech_rate = keys.require_f64(eval, "EnergyShieldLeechRateTotal")?;
    let life_flask_recovery = keys.optional_f64(eval, "LifeFlaskRecovery")?.unwrap_or(0.0);

    let stun_avoid = keys.require_f64(eval, "StunAvoidChance")?;
    let stun_threshold = keys.require_f64(eval, "StunThreshold")?;
    let ailment_threshold = keys.require_f64(eval, "AilmentThreshold")?;
    let freeze_avoid = keys.require_f64(eval, "FreezeAvoidChance")?;
    let bleed_avoid = keys.require_f64(eval, "BleedAvoidChance")?;
    let poison_avoid = keys.require_f64(eval, "PoisonAvoidChance")?;

    // Chaos Inoculation is detected purely from verified engine outputs: in PoE 2 1.0 PoB2
    // (`ModParser.lua:2449-2453` + `CalcDefence.lua:124-127`), CI sets `Life = 1` and
    // `ChaosDamageTaken` MORE `-100%` (`ChaosMaximumHitTaken = +inf`) rather than forcing
    // `ChaosResist = 100`.
    let chaos_inoculation = life <= 1.0
        && (chaos_max_hit.is_infinite()
            || (chaos_res >= 100.0 && missing_chaos.abs() < 1e-6));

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

    // 4. Recovery checks.
    let primary_pool = if chaos_inoculation {
        energy_shield
    } else {
        life + energy_shield
    };
    let net_regen = life_regen_recovery + es_regen_recovery;
    let leech_total = life_leech_rate + es_leech_rate;
    let es_recharge_contrib = if energy_shield > 0.0 { es_recharge } else { 0.0 };
    let total_recovery_per_sec = net_regen + leech_total + es_recharge_contrib;
    let recovery_pct_of_pool = if primary_pool > 0.0 {
        (total_recovery_per_sec / primary_pool) * 100.0
    } else {
        0.0
    };

    if floors.require_net_positive_regen && net_regen < -1e-6 {
        findings.push(AuditFinding::error(
            4,
            "NEGATIVE_NET_REGEN",
            format!(
                "net Life+ES regeneration is negative ({net_regen:.1}/s; Life={life_regen_recovery:.1}/s, ES={es_regen_recovery:.1}/s)"
            ),
        ));
    }

    if floors.require_recovery_plan
        && net_regen <= 0.0
        && leech_total <= 0.0
        && es_recharge_contrib <= 0.0
        && life_flask_recovery <= 0.0
    {
        findings.push(AuditFinding::error(
            4,
            "MISSING_RECOVERY_PLAN",
            "build has no positive regeneration, leech, ES recharge, or equipped Life Flask recovery plan",
        ));
    }

    if floors.min_recovery_pct_of_pool > 0.0
        && recovery_pct_of_pool + 1e-6 < floors.min_recovery_pct_of_pool
    {
        findings.push(AuditFinding::error(
            4,
            "BELOW_RECOVERY_FLOOR",
            format!(
                "sustained recovery is {:.1}/s ({:.1}% of {:.0} pool), below floor {:.1}%/s (regen={:.1}, leech={:.1}, es_recharge={:.1})",
                total_recovery_per_sec,
                recovery_pct_of_pool,
                primary_pool,
                floors.min_recovery_pct_of_pool,
                net_regen,
                leech_total,
                es_recharge_contrib
            ),
        ));
    }

    let recovery = RecoverySummary {
        primary_pool,
        life,
        energy_shield,
        chaos_inoculation,
        life_regen_recovery,
        es_regen_recovery,
        net_regen,
        life_leech_rate,
        es_leech_rate,
        es_recharge,
        life_flask_recovery,
        total_recovery_per_sec,
        recovery_pct_of_pool,
    };

    // 5. Required ailment answer verification.
    let engine_ailment_ctx = EngineAilmentStats {
        chaos_inoculation,
        life,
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
    let keywords = ailment_keywords(ail);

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

            let raw_lower = item.raw.to_ascii_lowercase();
            let (_r, _t, base_name) = parse_raw_item_header(&item.raw);
            let mut db_text = String::new();
            if let Some(bn) = base_name.as_deref()
                && let Ok(mut stmt) = db
                    .connection()
                    .prepare("SELECT json FROM entities WHERE kind = 'base' AND LOWER(name) = LOWER(?1) LIMIT 1")
                && let Ok(mut rows) = stmt.query_map([bn], |r| r.get::<_, String>(0))
                && let Some(Ok(js)) = rows.next()
            {
                db_text = js.to_ascii_lowercase();
            }

            if keywords
                .iter()
                .any(|kw| raw_lower.contains(kw) || db_text.contains(kw))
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
                    let lower = item.raw.to_ascii_lowercase();
                    if lower.contains("threshold")
                        || keywords.iter().any(|kw| lower.contains(kw))
                    {
                        return Ok(Ok((
                            format!("threshold:item:{}", item.key),
                            format!("verified threshold answer on equipped item '{}'", item.key),
                        )));
                    }
                    return Ok(Err(format!(
                        "threshold answer item '{}' has no threshold/ailment modifier for '{ail}'",
                        item.key
                    )));
                }
                return Ok(Err(format!(
                    "threshold answer for '{ail}' references missing item '{item_ref}'"
                )));
            }
            if let Some(id_ref) = ans.id.as_deref() {
                if verify_allocated_passive_with_keywords(spec, id_ref, graph, db, &["threshold", ail])? {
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
            let ok = match ail {
                "stun" => stats.stun_threshold > stats.life * 1.15 || stats.stun_avoid >= 50.0,
                "freeze" | "chill" | "shock" | "ignite" => {
                    stats.ailment_threshold > stats.life * 0.6
                }
                _ => stats.ailment_threshold > stats.life * 0.6,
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
                    "threshold answer for '{ail}' is not backed by invested engine threshold (StunThreshold={:.0}, AilmentThreshold={:.0}, Life={:.0})",
                    stats.stun_threshold, stats.ailment_threshold, stats.life
                )))
            }
        }
        "immunity" | "passive" | "item" | "flask" | "gem" => {
            if let Some(item_ref) = ans.item.as_deref() {
                if let Some(item) = find_equipped_or_socketed_item(spec, item_ref) {
                    let lower = item.raw.to_ascii_lowercase();
                    if keywords.iter().any(|kw| lower.contains(kw))
                        || lower.contains("immune")
                        || lower.contains("cannot be")
                        || lower.contains("unaffected")
                        || lower.contains("avoid")
                    {
                        return Ok(Ok((
                            format!("{kind}:item:{}", item.key),
                            format!("verified {kind} answer on item '{}'", item.key),
                        )));
                    }
                    return Ok(Err(format!(
                        "{kind} answer item '{}' does not mention '{ail}' or immunity",
                        item.key
                    )));
                }
                return Ok(Err(format!(
                    "{kind} answer for '{ail}' references unequipped item '{item_ref}'"
                )));
            }
            if let Some(id_ref) = ans.id.as_deref() {
                // Check passive first, then enabled gem.
                let mut kw_list: Vec<&str> = keywords.to_vec();
                kw_list.extend(["immune", "cannot be", "unaffected", "avoid"]);
                if verify_allocated_passive_with_keywords(spec, id_ref, graph, db, &kw_list)? {
                    return Ok(Ok((
                        format!("{kind}:passive:{id_ref}"),
                        format!("verified {kind} passive '{id_ref}' for '{ail}'"),
                    )));
                }
                if verify_enabled_gem_ref(spec, id_ref) {
                    return Ok(Ok((
                        format!("{kind}:gem:{id_ref}"),
                        format!("verified {kind} gem '{id_ref}' for '{ail}'"),
                    )));
                }
                return Ok(Err(format!(
                    "{kind} answer for '{ail}' could not verify passive/gem '{id_ref}' in build"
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
    spec.items.iter().find(|it| {
        let active_item = it.slot.as_deref().is_some_and(|s| !s.is_empty())
            || spec.tree.jewels.values().any(|k| k == &it.key);
        active_item
            && (it.key.eq_ignore_ascii_case(item_ref)
                || it
                    .slot
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(item_ref)))
    })
}

fn verify_allocated_passive_with_keywords(
    spec: &BuildSpec,
    passive_ref: &str,
    graph: &PassiveGraph,
    db: &IndexDb,
    keywords: &[&str],
) -> Result<bool> {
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
        let id_matches = passive_ref
            .parse::<u32>()
            .is_ok_and(|parsed| parsed == nid);
        let node = graph.resolve_node(nid, cls, asc);
        let name_matches = node
            .as_ref()
            .is_some_and(|n| n.name.eq_ignore_ascii_case(passive_ref));
        if id_matches || name_matches {
            let stats_joined = match db.inspect_node(&nid.to_string(), scope) {
                Ok(insp) => insp.stats.join(" ").to_ascii_lowercase(),
                Err(_) => node
                    .map(|n| n.stats.join(" ").to_ascii_lowercase())
                    .unwrap_or_default(),
            };
            if keywords.iter().any(|kw| stats_joined.contains(kw)) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn verify_enabled_gem_ref(spec: &BuildSpec, gem_ref: &str) -> bool {
    spec.skills.iter().any(|g| {
        g.enabled
            && g.gems
                .iter()
                .any(|gem| gem.enabled && gem.id.eq_ignore_ascii_case(gem_ref))
    })
}

fn ailment_keywords(ail: &str) -> &'static [&'static str] {
    match ail {
        "freeze" => &["freeze", "frozen", "thawing", "elemental ailment"],
        "bleed" | "bleeding" => &["bleed", "bleeding", "staunching"],
        "poison" => &["poison", "antidote", "chaos"],
        "stun" => &["stun", "stone charm", "unwavering"],
        "shock" => &["shock", "grounding", "elemental ailment"],
        "ignite" | "burn" => &["ignite", "burn", "dousing", "elemental ailment"],
        "chill" => &["chill", "elemental ailment"],
        "slow" => &["slow", "silver charm"],
        "curse" => &["curse", "cleansing"],
        _ => &["ailment"],
    }
}
