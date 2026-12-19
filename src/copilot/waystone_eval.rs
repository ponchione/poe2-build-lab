use std::collections::BTreeSet;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, buildspec_to_xml, load_buildspec_input};
use crate::config::WorkspacePaths;
use crate::guardrails::{active_weapon_sets_for_spec, primary_skill_group_for_ws};
use crate::pob::{EvalOutput, EvalRequestOptions, PobSupervisor};

use super::waystone_modmap::ModMapCatalog;
use super::waystone_parse::{ParsedWaystone, parse_waystone_text};
use super::waystone_rules::analyze_waystone_mod;

pub use super::waystone_modmap::ModMapEntry;
pub use super::waystone_parse::{ParsedWaystoneMod, normalize_waystone_mod_line};

pub const WAYSTONE_DEFENSE_OUTPUT_KEYS: &[&str] = &[
    "Life",
    "EnergyShield",
    "Mana",
    "Armour",
    "Evasion",
    "BlockChance",
    "TotalEHP",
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
    "ChaosResistOverCap",
    "MissingFireResist",
    "MissingColdResist",
    "MissingLightningResist",
    "MissingChaosResist",
    "LifeRegenRecovery",
    "EnergyShieldRegenRecovery",
    "EnergyShieldRecharge",
    "LifeRecharge",
    "LifeLeechRateTotal",
    "EnergyShieldLeechRateTotal",
    "ManaLeechRateTotal",
    "ManaRegenRecovery",
    "LifeRecoupRecoveryAvg",
    "EnergyShieldRecoupRecoveryAvg",
    "FreezeAvoidChance",
    "ShockAvoidChance",
    "IgniteAvoidChance",
    "BleedAvoidChance",
    "PoisonAvoidChance",
    "ChillAvoidChance",
    "CurseAvoidChance",
    "CombinedDPS",
    "FullDPS",
    "TotalDotDPS",
    "CritChance",
];

const WAYSTONE_EVAL_OPTS: EvalRequestOptions<'static> = EvalRequestOptions {
    include_coverage: Some(false),
    include_warnings: Some(false),
    output_keys: Some(WAYSTONE_DEFENSE_OUTPUT_KEYS),
    include_skill_dps: Some(false),
    include_minion_outputs: Some(false),
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaystoneSeverity {
    Safe,
    Caution,
    Danger,
}

impl WaystoneSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::Caution => "caution",
            Self::Danger => "danger",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CharacterDefenseSnapshot {
    pub life: f64,
    pub energy_shield: f64,
    pub armour: f64,
    pub evasion: f64,
    pub block_chance: f64,
    pub total_ehp: f64,
    pub chaos_inoculation: bool,
    pub fire_res: f64,
    pub cold_res: f64,
    pub lightning_res: f64,
    pub chaos_res: f64,
    pub fire_cap: f64,
    pub cold_cap: f64,
    pub lightning_cap: f64,
    pub chaos_cap: f64,
    pub fire_overcap: f64,
    pub cold_overcap: f64,
    pub lightning_overcap: f64,
    pub chaos_overcap: f64,
    pub phys_max_hit: f64,
    pub fire_max_hit: f64,
    pub cold_max_hit: f64,
    pub lightning_max_hit: f64,
    pub chaos_max_hit: f64,
    pub life_regen: f64,
    pub es_regen: f64,
    pub es_recharge: f64,
    pub life_leech: f64,
    pub es_leech: f64,
    pub mana_leech: f64,
    pub curse_avoid_chance: f64,
    pub answered_ailments: BTreeSet<String>,
    pub dot_dps_share: f64,
    pub crit_chance: f64,
    pub uses_curses: bool,
}

impl CharacterDefenseSnapshot {
    pub fn from_eval_output(spec: &BuildSpec, eval: &EvalOutput) -> Self {
        let get = |k: &str| eval.get_f64(k).unwrap_or(0.0);
        let life = get("Life");
        let es = get("EnergyShield");
        let chaos_res = get("ChaosResist");
        let chaos_inoculation = (life <= 1.5 && es > 0.0)
            || chaos_res >= 99.5
            || spec.meta.core_mechanics.iter().any(|m| {
                m.eq_ignore_ascii_case("chaos inoculation") || m.eq_ignore_ascii_case("ci")
            });
        let fire_res = get("FireResist");
        let cold_res = get("ColdResist");
        let lightning_res = get("LightningResist");

        let mut answered_ailments = BTreeSet::new();
        for ans in &spec.answers {
            let clean = ans.ailment.trim().to_ascii_lowercase();
            if !clean.is_empty() {
                answered_ailments.insert(clean);
            }
        }
        for (key, name) in [
            ("FreezeAvoidChance", "freeze"),
            ("ShockAvoidChance", "shock"),
            ("IgniteAvoidChance", "ignite"),
            ("BleedAvoidChance", "bleed"),
            ("PoisonAvoidChance", "poison"),
            ("ChillAvoidChance", "chill"),
        ] {
            if get(key) >= 80.0 {
                answered_ailments.insert(name.to_string());
            }
        }
        if chaos_inoculation {
            answered_ailments.insert("poison".to_string());
        }

        let combined = get("CombinedDPS").max(get("FullDPS"));
        let dot_dps_share = if combined > 1.0 {
            (get("TotalDotDPS") / combined).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let uses_curses = spec.skills.iter().any(|g| {
            g.enabled
                && (g.role.to_ascii_lowercase().contains("curse")
                    || g.gems.iter().any(|gem| {
                        let id = gem.id.to_ascii_lowercase();
                        let nm = gem.name_spec.as_deref().unwrap_or("").to_ascii_lowercase();
                        id.contains("curse")
                            || nm.contains("weakness")
                            || nm.contains("despair")
                            || nm.contains("flammability")
                            || nm.contains("hypothermia")
                            || nm.contains("conductivity")
                            || nm.contains("vulnerability")
                            || nm.contains("enfeeble")
                            || nm.contains("temporal chains")
                    }))
        });

        Self {
            life,
            energy_shield: es,
            armour: get("Armour"),
            evasion: get("Evasion"),
            block_chance: get("BlockChance"),
            total_ehp: get("TotalEHP"),
            chaos_inoculation,
            fire_res,
            cold_res,
            lightning_res,
            chaos_res,
            fire_cap: (fire_res + get("MissingFireResist")).max(fire_res),
            cold_cap: (cold_res + get("MissingColdResist")).max(cold_res),
            lightning_cap: (lightning_res + get("MissingLightningResist")).max(lightning_res),
            chaos_cap: (chaos_res + get("MissingChaosResist")).max(chaos_res),
            fire_overcap: get("FireResistOverCap"),
            cold_overcap: get("ColdResistOverCap"),
            lightning_overcap: get("LightningResistOverCap"),
            chaos_overcap: get("ChaosResistOverCap"),
            phys_max_hit: get("PhysicalMaximumHitTaken"),
            fire_max_hit: get("FireMaximumHitTaken"),
            cold_max_hit: get("ColdMaximumHitTaken"),
            lightning_max_hit: get("LightningMaximumHitTaken"),
            chaos_max_hit: get("ChaosMaximumHitTaken"),
            life_regen: get("LifeRegenRecovery"),
            es_regen: get("EnergyShieldRegenRecovery"),
            es_recharge: get("EnergyShieldRecharge"),
            life_leech: get("LifeLeechRateTotal"),
            es_leech: get("EnergyShieldLeechRateTotal"),
            mana_leech: get("ManaLeechRateTotal"),
            curse_avoid_chance: get("CurseAvoidChance"),
            answered_ailments,
            dot_dps_share,
            crit_chance: get("CritChance"),
            uses_curses,
        }
    }

    pub fn total_recovery(&self) -> f64 {
        self.life_regen.max(0.0)
            + self.es_regen.max(0.0)
            + self.es_recharge.max(0.0)
            + self.life_leech.max(0.0)
            + self.es_leech.max(0.0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaystoneFlaggedMod {
    pub mod_line: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modmap_affix: Option<String>,
    pub category: String,
    pub severity: WaystoneSeverity,
    pub explanation: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaystoneEvalReport {
    pub waystone: ParsedWaystone,
    pub verdict: WaystoneSeverity,
    pub headline: String,
    pub danger_count: usize,
    pub caution_count: usize,
    pub safe_mod_count: usize,
    pub flagged_mods: Vec<WaystoneFlaggedMod>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compound_warnings: Vec<String>,
    pub defenses: CharacterDefenseSnapshot,
}

/// Evaluate a copied Waystone against a live PoB2 [`CharacterDefenseSnapshot`] cross-referenced
/// with `vendor/PathOfBuilding-PoE2/src/Data/ModMap.lua`.
pub fn evaluate_waystone_against_defenses(
    paths: &WorkspacePaths,
    raw_text: &str,
    defenses: &CharacterDefenseSnapshot,
) -> WaystoneEvalReport {
    let waystone = parse_waystone_text(raw_text);
    let catalog = ModMapCatalog::load_cached(paths);
    let mut flagged = Vec::new();
    let mut safe_mod_count = 0usize;
    let mut lethal_cats: BTreeSet<&'static str> = BTreeSet::new();

    for m in &waystone.mods {
        let modmap_affix = m
            .affix_name
            .clone()
            .or_else(|| catalog.match_affix(&m.normalized).map(ToOwned::to_owned));
        if let Some(risk) = analyze_waystone_mod(m, defenses) {
            if let Some(tag) = risk.lethal_tag
                && risk.severity != WaystoneSeverity::Safe
            {
                lethal_cats.insert(tag);
            }
            if risk.severity == WaystoneSeverity::Safe {
                safe_mod_count += 1;
            }
            flagged.push(WaystoneFlaggedMod {
                mod_line: m.normalized.clone(),
                modmap_affix,
                category: risk.category.to_string(),
                severity: risk.severity,
                explanation: risk.explanation,
            });
        } else {
            safe_mod_count += 1;
        }
    }

    let mut compound_warnings = Vec::new();
    if lethal_cats.len() >= 2 {
        let list: Vec<&str> = lethal_cats.iter().copied().collect();
        compound_warnings.push(format!(
            "Compounding lethal damage multipliers ({}) — incoming spikes multiply together",
            list.join(" + ")
        ));
    }
    if waystone.unidentified {
        compound_warnings.push(
            "Unidentified Waystone — explicit modifiers are hidden and cannot be danger-checked"
                .to_string(),
        );
    }

    flagged.sort_by_key(|a| std::cmp::Reverse(a.severity));
    let danger_count = flagged
        .iter()
        .filter(|f| f.severity == WaystoneSeverity::Danger)
        .count();
    let caution_count = flagged
        .iter()
        .filter(|f| f.severity == WaystoneSeverity::Caution)
        .count();
    let verdict = if danger_count > 0 || lethal_cats.len() >= 2 {
        WaystoneSeverity::Danger
    } else if caution_count > 0 || waystone.unidentified {
        WaystoneSeverity::Caution
    } else {
        WaystoneSeverity::Safe
    };

    let tier_label = waystone.tier.map(|t| format!("T{t} ")).unwrap_or_default();
    let headline = match verdict {
        WaystoneSeverity::Danger => format!(
            "DANGER — {tier_label}{} ({danger_count} danger, {caution_count} caution)",
            waystone.name
        ),
        WaystoneSeverity::Caution => {
            format!(
                "CAUTION — {tier_label}{} ({caution_count} caution)",
                waystone.name
            )
        }
        WaystoneSeverity::Safe => format!(
            "SAFE — {tier_label}{} ({} mods checked)",
            waystone.name,
            waystone.mods.len()
        ),
    };

    WaystoneEvalReport {
        waystone,
        verdict,
        headline,
        danger_count,
        caution_count,
        safe_mod_count,
        flagged_mods: flagged,
        compound_warnings,
        defenses: defenses.clone(),
    }
}

/// Evaluate a Waystone against a character build via headless `PobSupervisor`.
pub fn evaluate_waystone_with_supervisor(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    build_input: &str,
    milestone: Option<&str>,
    raw_text: &str,
) -> Result<WaystoneEvalReport> {
    let loaded = load_buildspec_input(build_input, milestone, Some(paths))?;
    let xml = match loaded.raw_xml {
        Some(ref raw) if milestone.is_none() => raw.clone(),
        _ => buildspec_to_xml(&loaded.spec, &loaded.milestone_context)
            .context("failed to render PoB2 XML for waystone evaluation")?,
    };
    sup.ensure_loaded_xml(&xml)
        .context("failed to load build into PoB2 worker for waystone evaluation")?;
    let ws = active_weapon_sets_for_spec(&loaded.spec)
        .into_iter()
        .next()
        .unwrap_or(1);
    let group = primary_skill_group_for_ws(&loaded.spec, ws);
    let eval = sup
        .eval_with_options(Some(ws), Some(group), &WAYSTONE_EVAL_OPTS)
        .context("failed to evaluate character defenses for waystone check")?;
    let defenses = CharacterDefenseSnapshot::from_eval_output(&loaded.spec, &eval);
    Ok(evaluate_waystone_against_defenses(
        paths, raw_text, &defenses,
    ))
}
