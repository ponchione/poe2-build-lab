use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, UptimeClaim};
use crate::db::IndexDb;
use crate::pob::EvalOutput;

use super::output_keys::OutputKeyRegistry;
use super::profiles::GuardrailProfile;
use super::types::{
    AuditFinding, FindingSeverity, is_chaos_inoculation, strip_canonical_entity_prefix,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeaponSetResourceReport {
    pub weapon_set: u8,
    pub main_socket_group: usize,
    pub spirit: f64,
    pub spirit_unreserved: f64,
    pub mana: f64,
    pub mana_unreserved: f64,
    pub str_val: f64,
    pub dex_val: f64,
    pub int_val: f64,
    pub req_str: f64,
    pub req_dex: f64,
    pub req_int: f64,
    pub mana_per_second_cost: f64,
    pub mana_regen_recovery: f64,
    pub mana_leech_rate: f64,
    pub mana_sustain_covered: bool,
    #[serde(default)]
    pub life_per_second_cost: f64,
    #[serde(default)]
    pub life_regen_recovery: f64,
    #[serde(default)]
    pub life_leech_rate: f64,
    #[serde(default = "default_true")]
    pub life_sustain_covered: bool,
    pub total_ehp: f64,
    pub phys_max_hit: f64,
    #[serde(default)]
    pub worst_elem_max_hit: f64,
    #[serde(default)]
    pub fire_resist: f64,
    #[serde(default)]
    pub cold_resist: f64,
    #[serde(default)]
    pub lightning_resist: f64,
    #[serde(default)]
    pub chaos_resist: f64,
    #[serde(default)]
    pub requirement_warnings: Vec<String>,
    pub passed: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pass5ResourcesReport {
    pub passed: bool,
    pub weapon_sets_checked: Vec<u8>,
    pub weapon_sets: Vec<WeaponSetResourceReport>,
    pub max_ehp_swap_drop_pct: f64,
    pub max_phys_max_hit_swap_drop_pct: f64,
    #[serde(default)]
    pub max_elem_max_hit_swap_drop_pct: f64,
    pub allowed_swap_ehp_drop_pct: f64,
    pub allowed_swap_phys_max_hit_drop_pct: f64,
    #[serde(default)]
    pub findings: Vec<AuditFinding>,
}

/// Determines every weapon set (`1..=3`) actively used by `spec` (via `character.weapon_set`,
/// weapon-set passives, weapon-set item slots, or weapon-set-bound enabled skills).
pub fn active_weapon_sets_for_spec(spec: &BuildSpec) -> Vec<u8> {
    let mut sets: BTreeSet<u8> = BTreeSet::new();
    sets.insert(spec.character.weapon_set.clamp(1, 3));

    if !spec.tree.weapon_set_1.is_empty()
        || spec.items.iter().any(|it| {
            matches!(it.slot.as_deref(), Some("Weapon 1" | "Weapon 2"))
        })
    {
        sets.insert(1);
    }

    let has_ws2_items = spec.items.iter().any(|it| {
        matches!(it.slot.as_deref(), Some("Weapon 1 Swap" | "Weapon 2 Swap"))
    });
    let has_ws2_dedicated_skill = spec.skills.iter().any(|g| {
        g.enabled && g.sets.contains(&2) && !g.sets.contains(&1)
    });
    if !spec.tree.weapon_set_2.is_empty() || has_ws2_items || has_ws2_dedicated_skill {
        sets.insert(2);
    }

    let has_ws3_items = spec.items.iter().any(|it| {
        matches!(it.slot.as_deref(), Some("Weapon 1 Set 3" | "Weapon 2 Set 3"))
    });
    let has_ws3_dedicated_skill = spec.skills.iter().any(|g| {
        g.enabled && g.sets.contains(&3) && !g.sets.contains(&1)
    });
    if !spec.tree.weapon_set_3.is_empty() || has_ws3_items || has_ws3_dedicated_skill {
        sets.insert(3);
    }

    sets.into_iter().collect()
}

/// Chooses the 1-based main socket group to evaluate for `weapon_set` so `ManaPerSecondCost`
/// reflects the active combat skill bound to that weapon set.
pub fn primary_skill_group_for_ws(spec: &BuildSpec, weapon_set: u8) -> usize {
    let matches_ws = |g: &crate::buildspec::SkillGroup| {
        g.enabled && (g.sets.is_empty() || g.sets.contains(&weapon_set))
    };

    // 1. Prefer a skill group exclusively bound to this weapon set with full_dps or combat role.
    if let Some((idx, _)) = spec.skills.iter().enumerate().find(|(_, g)| {
        matches_ws(g)
            && g.sets.len() == 1
            && g.sets[0] == weapon_set
            && (g.full_dps || matches!(g.role.as_str(), "clear_primary" | "boss"))
    }) {
        return idx + 1;
    }

    // 2. Next prefer any enabled group with `full_dps = true` active on this weapon set.
    if let Some((idx, _)) = spec
        .skills
        .iter()
        .enumerate()
        .find(|(_, g)| matches_ws(g) && g.full_dps)
    {
        return idx + 1;
    }

    // 3. Next prefer any enabled group active on this weapon set.
    if let Some((idx, _)) = spec
        .skills
        .iter()
        .enumerate()
        .find(|(_, g)| matches_ws(g))
    {
        return idx + 1;
    }

    (spec.character.main_socket_group.max(1) as usize).min(spec.skills.len().max(1))
}

/// Pass 5 — Dual / multi-weapon-set resources & swap safety (§6.6).
///
/// Checked across every weapon set the build uses (`ws_evals`):
/// - `SpiritUnreserved >= 0`
/// - `ManaUnreserved >= 0`
/// - `Str >= ReqStr`, `Dex >= ReqDex`, `Int >= ReqInt`, and zero PoB2 requirement warnings
/// - `ManaPerSecondCost` covered by `ManaRegenRecovery + ManaLeechRateTotal` (plus claimed mana
///   flask / sustain sources with headline uptime)
/// - Weapon-set swap drop in `TotalEHP` and `PhysicalMaximumHitTaken` <= profile allowance
pub fn run_pass5_resources(
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    keys: &OutputKeyRegistry,
    ws_evals: &BTreeMap<u8, EvalOutput>,
) -> Result<Pass5ResourcesReport> {
    run_pass5_resources_with_db(spec, profile, keys, ws_evals, None)
}

/// Pass 5 with optional [`IndexDb`] lookup so claimed mana/life sustain sources are verified
/// against item/gem/passive text rather than substring heuristics (`docs/AUDIT.md` M12, H17).
pub fn run_pass5_resources_with_db(
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    keys: &OutputKeyRegistry,
    ws_evals: &BTreeMap<u8, EvalOutput>,
    db: Option<&IndexDb>,
) -> Result<Pass5ResourcesReport> {
    let mut findings: Vec<AuditFinding> = Vec::new();
    let res_cfg = &profile.resources;

    let has_claimed_mana_sustain =
        spec_has_claimed_resource_sustain(spec, profile, SustainResource::Mana, db)?;
    let has_claimed_life_sustain =
        spec_has_claimed_resource_sustain(spec, profile, SustainResource::Life, db)?;

    let primary_ws = {
        let preferred = spec.character.weapon_set.clamp(1, 3);
        if ws_evals.contains_key(&preferred) {
            preferred
        } else {
            ws_evals.keys().next().copied().unwrap_or(preferred)
        }
    };
    let milestone_key = if spec.meta.milestone.trim().is_empty() {
        "endgame"
    } else {
        spec.meta.milestone.trim()
    };
    let milestone_floors = profile
        .survivability
        .get(milestone_key)
        .or_else(|| profile.survivability.get("endgame"));

    let mut ws_reports: Vec<WeaponSetResourceReport> = Vec::new();
    let mut weapon_sets_checked: Vec<u8> = Vec::new();

    for (&ws, eval) in ws_evals {
        weapon_sets_checked.push(ws);

        let spirit = keys.require_f64(eval, "Spirit")?;
        let spirit_unreserved = keys.require_f64(eval, "SpiritUnreserved")?;
        let mana = keys.require_f64(eval, "Mana")?;
        let mana_unreserved = keys.require_f64(eval, "ManaUnreserved")?;

        let str_val = keys.require_f64(eval, "Str")?;
        let dex_val = keys.require_f64(eval, "Dex")?;
        let int_val = keys.require_f64(eval, "Int")?;
        let req_str = keys.require_f64_with_fallback(eval, "ReqStr", "ReqStrString")?;
        let req_dex = keys.require_f64_with_fallback(eval, "ReqDex", "ReqDexString")?;
        let req_int = keys.require_f64_with_fallback(eval, "ReqInt", "ReqIntString")?;

        // Disabled/unusable skill groups omit `CalcOffence.lua` cost/leech outputs; default to 0.0
        // so `PRIMARY_SKILL_DISABLED_OR_ZERO_DPS` surfaces cleanly without crashing Pass 5.
        let mana_per_second_cost = keys.optional_f64(eval, "ManaPerSecondCost")?.unwrap_or(0.0);
        let mana_regen_recovery = keys.require_f64(eval, "ManaRegenRecovery")?;
        let mana_leech_rate = keys.optional_f64(eval, "ManaLeechRateTotal")?.unwrap_or(0.0);
        let life_per_second_cost = keys.optional_f64(eval, "LifePerSecondCost")?.unwrap_or(0.0);
        let life_regen_recovery = keys.require_f64(eval, "LifeRegenRecovery")?;
        let life_leech_rate = keys.optional_f64(eval, "LifeLeechRateTotal")?.unwrap_or(0.0);
        let life = keys.require_f64(eval, "Life")?;
        let total_ehp = keys.require_f64(eval, "TotalEHP")?;
        let phys_max_hit = keys.require_f64(eval, "PhysicalMaximumHitTaken")?;
        let fire_max_hit = keys.require_f64(eval, "FireMaximumHitTaken")?;
        let cold_max_hit = keys.require_f64(eval, "ColdMaximumHitTaken")?;
        let light_max_hit = keys.require_f64(eval, "LightningMaximumHitTaken")?;
        let chaos_max_hit = keys.require_f64(eval, "ChaosMaximumHitTaken")?;
        let fire_res = keys.require_f64(eval, "FireResist")?;
        let cold_res = keys.require_f64(eval, "ColdResist")?;
        let light_res = keys.require_f64(eval, "LightningResist")?;
        let chaos_res = keys.require_f64(eval, "ChaosResist")?;
        let fire_overcap = keys.require_f64(eval, "FireResistOverCap")?;
        let cold_overcap = keys.require_f64(eval, "ColdResistOverCap")?;
        let light_overcap = keys.require_f64(eval, "LightningResistOverCap")?;
        let missing_fire = keys.require_f64(eval, "MissingFireResist")?;
        let missing_cold = keys.require_f64(eval, "MissingColdResist")?;
        let missing_light = keys.require_f64(eval, "MissingLightningResist")?;
        let missing_chaos = keys.require_f64(eval, "MissingChaosResist")?;
        let worst_elem_max_hit = fire_max_hit.min(cold_max_hit).min(light_max_hit);

        let mut ws_ok = true;

        if res_cfg.require_spirit_non_negative && spirit_unreserved < -1e-6 {
            ws_ok = false;
            findings.push(AuditFinding::error(
                5,
                "NEGATIVE_SPIRIT",
                format!(
                    "Weapon Set {ws}: SpiritUnreserved is {spirit_unreserved:.0} (total Spirit={spirit:.0}); reservations exceed Spirit budget"
                ),
            ));
        }

        if res_cfg.require_mana_non_negative && mana_unreserved < -1e-6 {
            ws_ok = false;
            findings.push(AuditFinding::error(
                5,
                "NEGATIVE_MANA",
                format!(
                    "Weapon Set {ws}: ManaUnreserved is {mana_unreserved:.0} (total Mana={mana:.0}); reservations exceed Mana pool"
                ),
            ));
        }

        let req_warnings: Vec<String> = eval
            .warnings
            .iter()
            .filter(|w| {
                let l = w.to_ascii_lowercase();
                l.contains("do not meet")
                    || l.contains("strength requirement")
                    || l.contains("dexterity requirement")
                    || l.contains("intelligence requirement")
                    || l.contains("attribute requirement")
            })
            .cloned()
            .collect();

        if res_cfg.require_attributes_met {
            if str_val + 1e-6 < req_str {
                ws_ok = false;
                findings.push(AuditFinding::error(
                    5,
                    "UNMET_ATTRIBUTE_REQUIREMENT",
                    format!(
                        "Weapon Set {ws}: Strength {str_val:.0} is below ReqStr {req_str:.0}"
                    ),
                ));
            }
            if dex_val + 1e-6 < req_dex {
                ws_ok = false;
                findings.push(AuditFinding::error(
                    5,
                    "UNMET_ATTRIBUTE_REQUIREMENT",
                    format!(
                        "Weapon Set {ws}: Dexterity {dex_val:.0} is below ReqDex {req_dex:.0}"
                    ),
                ));
            }
            if int_val + 1e-6 < req_int {
                ws_ok = false;
                findings.push(AuditFinding::error(
                    5,
                    "UNMET_ATTRIBUTE_REQUIREMENT",
                    format!(
                        "Weapon Set {ws}: Intelligence {int_val:.0} is below ReqInt {req_int:.0}"
                    ),
                ));
            }
            if !req_warnings.is_empty() {
                ws_ok = false;
                findings.push(AuditFinding::error(
                    5,
                    "POB_REQUIREMENT_WARNING",
                    format!(
                        "Weapon Set {ws}: PoB2 reported requirement warning(s): {}",
                        req_warnings.join("; ")
                    ),
                ));
            }
        }

        let mana_recovery = mana_regen_recovery + mana_leech_rate;
        let mana_sustain_covered = mana_per_second_cost <= 1e-6
            || mana_recovery + 1e-6 >= mana_per_second_cost
            || has_claimed_mana_sustain;

        if res_cfg.require_mana_sustain && !mana_sustain_covered {
            ws_ok = false;
            findings.push(AuditFinding::error(
                5,
                "INSUFFICIENT_MANA_SUSTAIN",
                format!(
                    "Weapon Set {ws}: ManaPerSecondCost is {mana_per_second_cost:.1}/s, exceeding ManaRegenRecovery+Leech ({mana_recovery:.1}/s) with no claimed mana sustain source"
                ),
            ));
        }

        let chaos_inoculation =
            is_chaos_inoculation(life, chaos_max_hit, chaos_res, missing_chaos);
        let life_recovery = life_regen_recovery + life_leech_rate;
        let ci_life_cost_fatal = chaos_inoculation && life_per_second_cost > 1e-6;
        let life_sustain_covered = !ci_life_cost_fatal
            && (life_per_second_cost <= 1e-6
                || life_recovery + 1e-6 >= life_per_second_cost
                || has_claimed_life_sustain);

        if ci_life_cost_fatal {
            ws_ok = false;
            findings.push(AuditFinding::error(
                5,
                "CI_LIFE_COST_FATAL",
                format!(
                    "Weapon Set {ws}: Chaos Inoculation (Life={life:.0}) cannot pay LifePerSecondCost ({life_per_second_cost:.1}/s)"
                ),
            ));
        } else if res_cfg.require_mana_sustain && !life_sustain_covered {
            ws_ok = false;
            findings.push(AuditFinding::error(
                5,
                "INSUFFICIENT_LIFE_COST_SUSTAIN",
                format!(
                    "Weapon Set {ws}: LifePerSecondCost is {life_per_second_cost:.1}/s, exceeding LifeRegenRecovery+Leech ({life_recovery:.1}/s) with no claimed life sustain source"
                ),
            ));
        }

        // Secondary weapon-set resist caps & overcaps must not collapse during swap (H17).
        if ws != primary_ws
            && let Some(floors) = milestone_floors
        {
            for (dmg, res, missing, overcap) in [
                ("Fire", fire_res, missing_fire, fire_overcap),
                ("Cold", cold_res, missing_cold, cold_overcap),
                ("Lightning", light_res, missing_light, light_overcap),
            ] {
                if floors.elem_capped {
                    if missing > 1e-6 {
                        ws_ok = false;
                        findings.push(AuditFinding::error(
                            5,
                            "SWAP_RESIST_FLOOR_FAILED",
                            format!(
                                "Weapon Set {ws}: {dmg} Resistance drops to {res:.0}% (missing {missing:.0}% to engine cap {:.0}%)",
                                res + missing
                            ),
                        ));
                    }
                } else if res + 1e-6 < floors.elem_resist_min {
                    ws_ok = false;
                    findings.push(AuditFinding::error(
                        5,
                        "SWAP_RESIST_FLOOR_FAILED",
                        format!(
                            "Weapon Set {ws}: {dmg} Resistance drops to {res:.0}%, below milestone floor {:.0}%",
                            floors.elem_resist_min
                        ),
                    ));
                }
                if floors.elem_overcap_min > 0.0 && overcap + 1e-6 < floors.elem_overcap_min {
                    ws_ok = false;
                    findings.push(AuditFinding::error(
                        5,
                        "SWAP_RESIST_FLOOR_FAILED",
                        format!(
                            "Weapon Set {ws}: {dmg} Resistance overcap drops to +{overcap:.0}%, below required +{:.0}%",
                            floors.elem_overcap_min
                        ),
                    ));
                }
            }

            if floors.chaos_capped_or_ci {
                if !chaos_inoculation && missing_chaos > 1e-6 {
                    ws_ok = false;
                    findings.push(AuditFinding::error(
                        5,
                        "SWAP_RESIST_FLOOR_FAILED",
                        format!(
                            "Weapon Set {ws}: Chaos Resistance drops to {chaos_res:.0}% (missing {missing_chaos:.0}% to engine cap {:.0}%)",
                            chaos_res + missing_chaos
                        ),
                    ));
                }
            } else if !chaos_inoculation && chaos_res + 1e-6 < floors.chaos_resist_min {
                ws_ok = false;
                findings.push(AuditFinding::error(
                    5,
                    "SWAP_RESIST_FLOOR_FAILED",
                    format!(
                        "Weapon Set {ws}: Chaos Resistance drops to {chaos_res:.0}%, below milestone floor {:.0}%",
                        floors.chaos_resist_min
                    ),
                ));
            }
        }

        ws_reports.push(WeaponSetResourceReport {
            weapon_set: ws,
            main_socket_group: eval.main_socket_group,
            spirit,
            spirit_unreserved,
            mana,
            mana_unreserved,
            str_val,
            dex_val,
            int_val,
            req_str,
            req_dex,
            req_int,
            mana_per_second_cost,
            mana_regen_recovery,
            mana_leech_rate,
            mana_sustain_covered,
            life_per_second_cost,
            life_regen_recovery,
            life_leech_rate,
            life_sustain_covered,
            total_ehp,
            phys_max_hit,
            worst_elem_max_hit,
            fire_resist: fire_res,
            cold_resist: cold_res,
            lightning_resist: light_res,
            chaos_resist: chaos_res,
            requirement_warnings: req_warnings,
            passed: ws_ok,
        });
    }

    // Weapon-set swap EHP / PhysMaxHit / worst-ElemMaxHit drop check across all used weapon sets.
    let (max_ehp_swap_drop_pct, max_phys_max_hit_swap_drop_pct, max_elem_max_hit_swap_drop_pct) =
        if ws_reports.len() >= 2 {
            let max_ehp = ws_reports
                .iter()
                .map(|r| r.total_ehp)
                .fold(0.0_f64, f64::max);
            let min_ehp = ws_reports
                .iter()
                .map(|r| r.total_ehp)
                .fold(f64::INFINITY, f64::min);
            let ehp_drop = pct_drop(max_ehp, min_ehp);

            let max_phys = ws_reports
                .iter()
                .map(|r| r.phys_max_hit)
                .fold(0.0_f64, f64::max);
            let min_phys = ws_reports
                .iter()
                .map(|r| r.phys_max_hit)
                .fold(f64::INFINITY, f64::min);
            let phys_drop = pct_drop(max_phys, min_phys);

            let max_elem = ws_reports
                .iter()
                .map(|r| r.worst_elem_max_hit)
                .fold(0.0_f64, f64::max);
            let min_elem = ws_reports
                .iter()
                .map(|r| r.worst_elem_max_hit)
                .fold(f64::INFINITY, f64::min);
            let elem_drop = pct_drop(max_elem, min_elem);

            if ehp_drop > res_cfg.max_swap_ehp_drop_pct + 1e-6 {
                findings.push(AuditFinding::error(
                    5,
                    "SWAP_EHP_DROP_EXCEEDED",
                    format!(
                        "weapon-set swap drops TotalEHP by {ehp_drop:.1}% ({max_ehp:.0} -> {min_ehp:.0}), exceeding profile limit {:.1}%",
                        res_cfg.max_swap_ehp_drop_pct
                    ),
                ));
            }
            if phys_drop > res_cfg.max_swap_phys_max_hit_drop_pct + 1e-6 {
                findings.push(AuditFinding::error(
                    5,
                    "SWAP_PHYS_MAX_HIT_DROP_EXCEEDED",
                    format!(
                        "weapon-set swap drops PhysicalMaximumHitTaken by {phys_drop:.1}% ({max_phys:.0} -> {min_phys:.0}), exceeding profile limit {:.1}%",
                        res_cfg.max_swap_phys_max_hit_drop_pct
                    ),
                ));
            }
            if elem_drop > res_cfg.max_swap_phys_max_hit_drop_pct + 1e-6 {
                findings.push(AuditFinding::error(
                    5,
                    "SWAP_ELEM_MAX_HIT_DROP_EXCEEDED",
                    format!(
                        "weapon-set swap drops worst elemental MaximumHitTaken by {elem_drop:.1}% ({max_elem:.0} -> {min_elem:.0}), exceeding profile limit {:.1}%",
                        res_cfg.max_swap_phys_max_hit_drop_pct
                    ),
                ));
            }

            (ehp_drop, phys_drop, elem_drop)
        } else {
            (0.0, 0.0, 0.0)
        };

    let passed = findings
        .iter()
        .all(|f| f.severity != FindingSeverity::Error);

    Ok(Pass5ResourcesReport {
        passed,
        weapon_sets_checked,
        weapon_sets: ws_reports,
        max_ehp_swap_drop_pct,
        max_phys_max_hit_swap_drop_pct,
        max_elem_max_hit_swap_drop_pct,
        allowed_swap_ehp_drop_pct: res_cfg.max_swap_ehp_drop_pct,
        allowed_swap_phys_max_hit_drop_pct: res_cfg.max_swap_phys_max_hit_drop_pct,
        findings,
    })
}

fn pct_drop(max_val: f64, min_val: f64) -> f64 {
    if max_val > 0.0 && max_val.is_finite() && min_val.is_finite() {
        ((max_val - min_val) / max_val) * 100.0
    } else {
        0.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SustainResource {
    Mana,
    Life,
}

pub(crate) fn spec_has_claimed_resource_sustain(
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    resource: SustainResource,
    db: Option<&IndexDb>,
) -> Result<bool> {
    spec.uptime_claims
        .iter()
        .try_fold(false, |acc, c| -> Result<bool> {
            Ok(acc
                || claim_provides_resource_sustain(
                    c,
                    spec,
                    profile.config.headline_min_uptime,
                    resource,
                    db,
                )?)
        })
}

fn claim_provides_resource_sustain(
    claim: &UptimeClaim,
    spec: &BuildSpec,
    headline_min_uptime: f64,
    resource: SustainResource,
    db: Option<&IndexDb>,
) -> Result<bool> {
    if claim.uptime < headline_min_uptime {
        return Ok(false);
    }
    let var_lower = claim.var.trim().to_ascii_lowercase();
    if var_lower.starts_with("multiplier") {
        return Ok(false);
    }

    let kind_lower = claim.source.kind.trim().to_ascii_lowercase();
    let src_id = strip_canonical_entity_prefix(&kind_lower, &claim.source.id);
    if src_id.is_empty() {
        return Ok(false);
    }

    if matches!(
        kind_lower.as_str(),
        "item" | "unique" | "flask" | "charm" | "jewel"
    ) && let Some(item) = spec.items.iter().find(|it| it.key.eq_ignore_ascii_case(src_id))
    {
        return Ok(text_describes_resource_sustain(&item.raw, resource));
    }

    if let Some(db) = db {
        if matches!(kind_lower.as_str(), "gem" | "skill" | "support") {
            if let Some(row) =
                lookup_entity_by_id_or_name(db, &["gem", "skill", "support"], src_id)?
            {
                return Ok(json_describes_resource_sustain(&row.json, resource));
            }
            return Ok(false);
        }
        if matches!(
            kind_lower.as_str(),
            "passive" | "node" | "keystone" | "notable" | "ascendancy"
        ) {
            if let Some(row) = lookup_entity_by_id_or_name(db, &["passive", "ascendancy"], src_id)?
            {
                return Ok(json_describes_resource_sustain(&row.json, resource));
            }
            return Ok(false);
        }
    }

    // Fallback when caller did not supply IndexDb or used an item without matching key:
    // still inspect matching items by key, and otherwise require explicit sustain var tokens
    // rather than bare `"mana"` / `"life"` substrings.
    if let Some(item) = spec.items.iter().find(|it| it.key.eq_ignore_ascii_case(src_id)) {
        return Ok(text_describes_resource_sustain(&item.raw, resource));
    }

    let explicit_var = match resource {
        SustainResource::Mana => {
            var_lower.contains("manarecov")
                || var_lower.contains("manaregen")
                || var_lower.contains("manaleech")
                || var_lower.contains("manaflask")
                || var_lower.contains("manaonkill")
                || var_lower.contains("manaonhit")
        }
        SustainResource::Life => {
            var_lower.contains("liferecov")
                || var_lower.contains("liferegen")
                || var_lower.contains("lifeleech")
                || var_lower.contains("lifeflask")
                || var_lower.contains("lifeonkill")
                || var_lower.contains("lifeonhit")
        }
    };
    Ok(explicit_var)
}

fn lookup_entity_by_id_or_name(
    db: &IndexDb,
    kinds: &[&str],
    id_or_name: &str,
) -> Result<Option<crate::db::EntityRow>> {
    use rusqlite::OptionalExtension;

    for &kind in kinds {
        if let Some(row) = db.get_entity(kind, id_or_name, "")? {
            return Ok(Some(row));
        }
    }
    for &kind in kinds {
        let row = db
            .connection()
            .query_row(
                "SELECT kind, id, name, scope, json FROM entities WHERE kind = ?1 AND LOWER(name) = LOWER(?2) AND scope = '' LIMIT 1",
                rusqlite::params![kind, id_or_name],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                },
            )
            .optional()?;
        if let Some((k, id, name, scope, json_str)) = row {
            let json: serde_json::Value = serde_json::from_str(&json_str)?;
            return Ok(Some(crate::db::EntityRow {
                kind: k,
                id,
                name,
                scope,
                json,
            }));
        }
    }
    Ok(None)
}

fn json_describes_resource_sustain(val: &serde_json::Value, resource: SustainResource) -> bool {
    let mut lines: Vec<&str> = Vec::new();
    collect_strings(val, &mut lines);
    lines
        .into_iter()
        .any(|line| line_describes_resource_sustain(line, resource))
}

fn collect_strings<'a>(val: &'a serde_json::Value, out: &mut Vec<&'a str>) {
    match val {
        serde_json::Value::String(s) => out.push(s.as_str()),
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_strings(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for item in map.values() {
                collect_strings(item, out);
            }
        }
        _ => {}
    }
}

fn text_describes_resource_sustain(raw: &str, resource: SustainResource) -> bool {
    raw.lines()
        .any(|line| line_describes_resource_sustain(line, resource))
}

fn line_describes_resource_sustain(line: &str, resource: SustainResource) -> bool {
    let l = line.trim().to_ascii_lowercase();
    if l.is_empty() {
        return false;
    }
    let has_disqualifier = l.contains("cost")
        || l.contains("reserve")
        || l.contains("drain")
        || l.contains("sacrifice")
        || l.contains("burn")
        || l.contains("spent")
        || l.contains("lose ")
        || l.contains("degen")
        || l.contains("instead of");
    if has_disqualifier {
        return false;
    }
    match resource {
        SustainResource::Mana => {
            if l.contains("mana flask") {
                return true;
            }
            l.contains("mana")
                && (l.contains("recover")
                    || l.contains("regenerat")
                    || l.contains("leech")
                    || l.contains("recoup")
                    || l.contains("restore")
                    || l.contains("gain "))
        }
        SustainResource::Life => {
            if l.contains("life flask") {
                return true;
            }
            l.contains("life")
                && (l.contains("recover")
                    || l.contains("regenerat")
                    || l.contains("leech")
                    || l.contains("recoup")
                    || l.contains("restore")
                    || l.contains("gain "))
        }
    }
}
