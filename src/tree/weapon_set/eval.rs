use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml};
use crate::db::IndexDb;
use crate::guardrails::{
    GuardrailProfile, OutputKeyRegistry, Pass4SurvivabilityReport, Pass5ResourcesReport,
    SurvivabilityFloors, primary_skill_group_for_ws, run_pass4_survivability,
    run_pass5_resources_with_db,
};
use crate::pob::{EvalOutput, EvalRequestOptions, PobSupervisor};
use crate::tree::PassiveGraph;

use super::snapshot::WsSnapshot;
use super::types::SwapCheckResult;

const WS_TIER_C_OUTPUT_KEYS: &[&str] = &[
    "CombinedDPS",
    "TotalDPS",
    "TotalDotDPS",
    "AverageDamage",
    "FullDPS",
    "TotalEHP",
    "Armour",
    "Evasion",
    "PhysicalMaximumHitTaken",
    "FireMaximumHitTaken",
    "ColdMaximumHitTaken",
    "LightningMaximumHitTaken",
    "ChaosMaximumHitTaken",
    "PhysicalEnemyDamage",
    "FireEnemyDamage",
    "ColdEnemyDamage",
    "LightningEnemyDamage",
    "ChaosEnemyDamage",
    "FireResist",
    "ColdResist",
    "LightningResist",
    "ChaosResist",
    "FireResistOverCap",
    "ColdResistOverCap",
    "LightningResistOverCap",
    "ChaosResistOverCap",
    "MissingFireResist",
    "MissingColdResist",
    "MissingLightningResist",
    "MissingChaosResist",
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
    "Spirit",
    "SpiritUnreserved",
    "Mana",
    "ManaUnreserved",
    "UnreservedNightguard",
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
    "StunAvoidChance",
    "StunThreshold",
    "AilmentThreshold",
    "FreezeAvoidChance",
    "BleedAvoidChance",
    "PoisonAvoidChance",
    "ShockAvoidChance",
    "IgniteAvoidChance",
    "ChillAvoidChance",
    "CurseAvoidChance",
    "EternalLifeWarning",
];

pub(super) struct TierCWeaponSetEval {
    pub(super) snapshots: BTreeMap<u8, WsSnapshot>,
    pub(super) pass5: Pass5ResourcesReport,
    pub(super) pass4_passed: BTreeMap<u8, bool>,
}

pub(super) fn reload_spec_into_supervisor(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    milestone_ctx: &MilestoneContext,
) -> Result<()> {
    let xml = buildspec_to_xml(spec, milestone_ctx)?;
    sup.ensure_loaded_xml(&xml)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_tier_c_weapon_sets(
    sup: &mut PobSupervisor,
    graph: &PassiveGraph,
    keys: &OutputKeyRegistry,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    db: Option<&IndexDb>,
    spec: &BuildSpec,
    milestone_ctx: &MilestoneContext,
    active_sets: &[u8],
) -> Result<TierCWeaponSetEval> {
    let xml = buildspec_to_xml(spec, milestone_ctx)
        .context("failed to render BuildSpec XML for weapon-set evaluation")?;
    let load_ack = sup
        .ensure_loaded_xml(&xml)
        .context("PoB2 Tier C load failed during weapon-set split")?;

    for warn in &load_ack.applied_state.warnings {
        let lower = warn.to_ascii_lowercase();
        if lower.contains("passive")
            && (lower.contains("exceed") || lower.contains("too many") || lower.contains("point"))
        {
            bail!("Tier C weapon-set load reported PoB2 passive point warning: {warn}");
        }
    }

    let eval_opts = EvalRequestOptions {
        include_coverage: Some(false),
        include_warnings: Some(true),
        output_keys: Some(WS_TIER_C_OUTPUT_KEYS),
        include_skill_dps: Some(false),
        include_minion_outputs: Some(true),
    };
    let mut ws_evals: BTreeMap<u8, EvalOutput> = BTreeMap::new();
    let mut snapshots: BTreeMap<u8, WsSnapshot> = BTreeMap::new();
    let mut pass4_passed: BTreeMap<u8, bool> = BTreeMap::new();
    for &ws in active_sets {
        let group_idx = primary_skill_group_for_ws(spec, ws);
        let eval_out = sup
            .eval_with_options(Some(ws), Some(group_idx), &eval_opts)
            .with_context(|| format!("PoB2 eval failed on weapon set {ws}"))?;
        let snap = WsSnapshot::from_eval(keys, &eval_out)?;
        if let Some(index_db) = db {
            let pass4: Pass4SurvivabilityReport =
                run_pass4_survivability(spec, floors, keys, &eval_out, graph, index_db)?;
            pass4_passed.insert(ws, pass4.passed);
        }
        ws_evals.insert(ws, eval_out);
        snapshots.insert(ws, snap);
    }

    let pass5 = run_pass5_resources_with_db(spec, profile, keys, &ws_evals, db)?;
    Ok(TierCWeaponSetEval {
        snapshots,
        pass5,
        pass4_passed,
    })
}

pub(super) fn identify_combat_weapon_sets(spec: &BuildSpec, active_sets: &[u8]) -> Vec<u8> {
    let mut combat: Vec<u8> = active_sets
        .iter()
        .copied()
        .filter(|&ws| {
            spec.skills.iter().any(|g| {
                g.enabled
                    && (g.sets.is_empty() || g.sets.contains(&ws))
                    && (g.full_dps || matches!(g.role.as_str(), "clear_primary" | "boss"))
            })
        })
        .collect();
    if combat.is_empty() {
        combat = active_sets.to_vec();
    }
    combat
}

pub(super) fn check_pass5_snapshots(
    candidate: &BTreeMap<u8, WsSnapshot>,
    baseline: &BTreeMap<u8, WsSnapshot>,
    has_claimed_mana_sustain: bool,
    has_claimed_life_sustain: bool,
    has_mom: bool,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
) -> SwapCheckResult {
    let cfg = &profile.resources;

    for (&ws, snap) in candidate {
        if cfg.require_spirit_non_negative && snap.spirit_unreserved < -1e-6 {
            return SwapCheckResult { safe: false };
        }
        if cfg.require_mana_non_negative && snap.mana_unreserved < -1e-6 {
            return SwapCheckResult { safe: false };
        }
        if cfg.require_attributes_met
            && (snap.str_val + 1e-6 < snap.req_str
                || snap.dex_val + 1e-6 < snap.req_dex
                || snap.int_val + 1e-6 < snap.req_int)
        {
            return SwapCheckResult { safe: false };
        }
        if cfg.require_mana_sustain {
            let base_covered = baseline
                .get(&ws)
                .is_none_or(|b| b.mana_sustain_covered(has_claimed_mana_sustain));
            let cand_covered = snap.mana_sustain_covered(has_claimed_mana_sustain);
            if base_covered && !cand_covered {
                return SwapCheckResult { safe: false };
            }
            if !base_covered
                && let Some(b) = baseline.get(&ws)
                && snap.mana_deficit() > b.mana_deficit() + 1e-3
            {
                return SwapCheckResult { safe: false };
            }

            let base_life_covered = baseline
                .get(&ws)
                .is_none_or(|b| b.life_sustain_covered(has_claimed_life_sustain));
            let cand_life_covered = snap.life_sustain_covered(has_claimed_life_sustain);
            if base_life_covered && !cand_life_covered {
                return SwapCheckResult { safe: false };
            }
            if !base_life_covered
                && let Some(b) = baseline.get(&ws)
                && snap.life_cost_deficit() > b.life_cost_deficit() + 1e-3
            {
                return SwapCheckResult { safe: false };
            }
            if baseline
                .get(&ws)
                .is_none_or(WsSnapshot::es_and_ward_cost_covered)
                && !snap.es_and_ward_cost_covered()
            {
                return SwapCheckResult { safe: false };
            }
        }

        let (cand_res_def, cand_mh_def, cand_rec_def) = snap.pass4_deficits(floors, has_mom);
        let cand_barrier = cand_res_def + cand_mh_def + cand_rec_def;
        let (base_res_def, base_mh_def, base_rec_def) = baseline
            .get(&ws)
            .map_or((0.0, 0.0, 0.0), |b| b.pass4_deficits(floors, has_mom));
        let base_barrier = base_res_def + base_mh_def + base_rec_def;
        if (base_barrier <= 1e-6 && cand_barrier > 1e-6)
            || cand_res_def > base_res_def + 1e-6
            || cand_mh_def > base_mh_def + 1e-6
            || cand_rec_def > base_rec_def + 1e-6
        {
            return SwapCheckResult { safe: false };
        }
    }

    let (ehp_drop_pct, phys_drop_pct, elem_drop_pct) = compute_swap_drops(candidate);
    let safe = ehp_drop_pct <= cfg.max_swap_ehp_drop_pct + 1e-6
        && phys_drop_pct <= cfg.max_swap_phys_max_hit_drop_pct + 1e-6
        && elem_drop_pct <= cfg.max_swap_phys_max_hit_drop_pct + 1e-6;

    SwapCheckResult { safe }
}

fn compute_swap_drops(snaps: &BTreeMap<u8, WsSnapshot>) -> (f64, f64, f64) {
    if snaps.len() < 2 {
        return (0.0, 0.0, 0.0);
    }
    let drop_pct = |get: fn(&WsSnapshot) -> f64| -> f64 {
        let (max_v, min_v) = snaps
            .values()
            .map(get)
            .fold((0.0_f64, f64::INFINITY), |(hi, lo), v| {
                (hi.max(v), lo.min(v))
            });
        if max_v > 0.0 && max_v.is_finite() && min_v.is_finite() {
            ((max_v - min_v) / max_v) * 100.0
        } else {
            0.0
        }
    };
    (
        drop_pct(|s| s.total_ehp),
        drop_pct(|s| s.phys_max_hit),
        drop_pct(WsSnapshot::worst_elem_max_hit),
    )
}

pub(super) fn combat_dps_gain_pct(
    before: &BTreeMap<u8, WsSnapshot>,
    after: &BTreeMap<u8, WsSnapshot>,
    combat_sets: &[u8],
) -> f64 {
    combat_sets
        .iter()
        .map(|ws| {
            let b = before.get(ws).map_or(0.0, |s| s.combined_dps);
            let a = after.get(ws).map_or(0.0, |s| s.combined_dps);
            if b > 1e-9 {
                ((a - b) / b) * 100.0
            } else if a > 1e-9 {
                100.0
            } else {
                0.0
            }
        })
        .sum()
}

pub(super) fn no_combat_set_regressed(
    before: &BTreeMap<u8, WsSnapshot>,
    after: &BTreeMap<u8, WsSnapshot>,
    combat_sets: &[u8],
    max_loss_pct: f64,
) -> bool {
    combat_sets.iter().all(|ws| {
        let b = before.get(ws).map_or(0.0, |s| s.combined_dps);
        let a = after.get(ws).map_or(0.0, |s| s.combined_dps);
        if b <= 1e-9 {
            true
        } else {
            let loss_pct = ((b - a) / b) * 100.0;
            loss_pct <= max_loss_pct + 1e-6
        }
    })
}

pub(super) fn round_metric(v: f64) -> f64 {
    if v.is_finite() {
        (v * 1000.0).round() / 1000.0
    } else {
        v
    }
}
