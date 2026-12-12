use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::pob::EvalOutput;

use super::output_keys::OutputKeyRegistry;
use super::profiles::GuardrailProfile;
use super::types::{AuditFinding, FindingSeverity};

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
    pub total_ehp: f64,
    pub phys_max_hit: f64,
    #[serde(default)]
    pub requirement_warnings: Vec<String>,
    pub passed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pass5ResourcesReport {
    pub passed: bool,
    pub weapon_sets_checked: Vec<u8>,
    pub weapon_sets: Vec<WeaponSetResourceReport>,
    pub max_ehp_swap_drop_pct: f64,
    pub max_phys_max_hit_swap_drop_pct: f64,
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
    let mut findings: Vec<AuditFinding> = Vec::new();
    let res_cfg = &profile.resources;

    // Detect whether the build has a claimed headline mana sustain source (e.g. claimed Mana Flask
    // or explicit mana sustain claim >= headline_min_uptime).
    let has_claimed_mana_sustain = spec.uptime_claims.iter().any(|c| {
        if c.uptime < profile.config.headline_min_uptime {
            return false;
        }
        let v = c.var.to_ascii_lowercase();
        let src_id = c.source.id.to_ascii_lowercase();
        v.contains("mana")
            || src_id.contains("mana")
            || spec.items.iter().any(|it| {
                it.key.eq_ignore_ascii_case(&c.source.id)
                    && it.raw.to_ascii_lowercase().contains("mana flask")
            })
    });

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

        let mana_per_second_cost = keys.require_f64(eval, "ManaPerSecondCost")?;
        let mana_regen_recovery = keys.require_f64(eval, "ManaRegenRecovery")?;
        let mana_leech_rate = keys.require_f64(eval, "ManaLeechRateTotal")?;
        let total_ehp = keys.require_f64(eval, "TotalEHP")?;
        let phys_max_hit = keys.require_f64(eval, "PhysicalMaximumHitTaken")?;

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
            total_ehp,
            phys_max_hit,
            requirement_warnings: req_warnings,
            passed: ws_ok,
        });
    }

    // Weapon-set swap EHP / PhysMaxHit drop check across all used weapon sets.
    let (max_ehp_swap_drop_pct, max_phys_max_hit_swap_drop_pct) = if ws_reports.len() >= 2 {
        let max_ehp = ws_reports
            .iter()
            .map(|r| r.total_ehp)
            .fold(0.0_f64, f64::max);
        let min_ehp = ws_reports
            .iter()
            .map(|r| r.total_ehp)
            .fold(f64::INFINITY, f64::min);
        let ehp_drop = if max_ehp > 0.0 && max_ehp.is_finite() && min_ehp.is_finite() {
            ((max_ehp - min_ehp) / max_ehp) * 100.0
        } else {
            0.0
        };

        let max_phys = ws_reports
            .iter()
            .map(|r| r.phys_max_hit)
            .fold(0.0_f64, f64::max);
        let min_phys = ws_reports
            .iter()
            .map(|r| r.phys_max_hit)
            .fold(f64::INFINITY, f64::min);
        let phys_drop = if max_phys > 0.0 && max_phys.is_finite() && min_phys.is_finite() {
            ((max_phys - min_phys) / max_phys) * 100.0
        } else {
            0.0
        };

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

        (ehp_drop, phys_drop)
    } else {
        (0.0, 0.0)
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
        allowed_swap_ehp_drop_pct: res_cfg.max_swap_ehp_drop_pct,
        allowed_swap_phys_max_hit_drop_pct: res_cfg.max_swap_phys_max_hit_drop_pct,
        findings,
    })
}
