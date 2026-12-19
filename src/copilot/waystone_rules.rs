use super::waystone_eval::{CharacterDefenseSnapshot, WaystoneSeverity};
use super::waystone_parse::ParsedWaystoneMod;

pub(super) struct ModRiskAssessment {
    pub(super) category: &'static str,
    pub(super) severity: WaystoneSeverity,
    pub(super) explanation: String,
    pub(super) lethal_tag: Option<&'static str>,
}

pub(super) fn risk(
    category: &'static str,
    severity: WaystoneSeverity,
    explanation: String,
    lethal_tag: Option<&'static str>,
) -> Option<ModRiskAssessment> {
    Some(ModRiskAssessment {
        category,
        severity,
        explanation,
        lethal_tag,
    })
}

pub(super) fn analyze_waystone_mod(
    m: &ParsedWaystoneMod,
    def: &CharacterDefenseSnapshot,
) -> Option<ModRiskAssessment> {
    let lower = m.normalized.to_ascii_lowercase();
    let val = m.values.first().copied().unwrap_or(0.0).abs();

    if (lower.contains("maximum player resistances") && lower.starts_with('-'))
        || (lower.contains("minus") && lower.contains("maximum resistances"))
    {
        let min_ele = def.fire_res.min(def.cold_res).min(def.lightning_res);
        let eff = (min_ele - val).max(-100.0);
        let more = ((100.0 - eff) / (100.0 - min_ele).max(1.0) - 1.0) * 100.0;
        let sev = if val >= 8.0 || eff < 68.0 {
            WaystoneSeverity::Danger
        } else {
            WaystoneSeverity::Caution
        };
        let msg = format!(
            "-{val:.0}% max res drops lowest ele res {min_ele:.0}% -> {eff:.0}% (+{more:.0}% more ele dmg taken)"
        );
        return risk("max_resist", sev, msg, Some("-max res"));
    }

    if lower.contains("penetrates") && lower.contains("resistance") {
        return analyze_penetration(&lower, val, def);
    }

    if lower.contains("less recovery rate") {
        let total = def.total_recovery();
        let after = total * (1.0 - val / 100.0).max(0.0);
        let sev = if val >= 40.0 || (total > 0.0 && after < 120.0) {
            WaystoneSeverity::Danger
        } else {
            WaystoneSeverity::Caution
        };
        let msg = format!("Cuts {total:.0}/s Life+ES recovery by {val:.0}% -> {after:.0}/s");
        return risk("recovery", sev, msg, None);
    }

    if lower.contains("cannot regenerate life") || lower.contains("no life or mana regeneration") {
        let regen = def.life_regen.max(0.0) + def.es_regen.max(0.0);
        let share = regen / def.total_recovery().max(1.0);
        let sev = if regen >= 100.0 || share >= 0.4 {
            WaystoneSeverity::Danger
        } else if regen > 20.0 {
            WaystoneSeverity::Caution
        } else {
            WaystoneSeverity::Safe
        };
        let msg = format!(
            "Disables {regen:.0}/s Life+ES regen ({:.0}% of total recovery)",
            share * 100.0
        );
        return risk("recovery", sev, msg, None);
    }

    if lower.contains("cannot be leeched from") {
        let leech = def.life_leech.max(0.0) + def.es_leech.max(0.0) + def.mana_leech.max(0.0);
        let share =
            (def.life_leech.max(0.0) + def.es_leech.max(0.0)) / def.total_recovery().max(1.0);
        let sev = if leech >= 100.0 || share >= 0.35 {
            WaystoneSeverity::Danger
        } else if leech > 10.0 {
            WaystoneSeverity::Caution
        } else {
            WaystoneSeverity::Safe
        };
        let msg = if leech <= 1.0 {
            "Build has 0/s active leech — negligible impact".to_string()
        } else {
            format!("Disables {leech:.0}/s total Life/ES/Mana leech")
        };
        return risk("recovery", sev, msg, None);
    }

    if lower.contains("monsters")
        && (lower.contains("as extra ") || lower.contains("extra physical damage as "))
    {
        return analyze_extra_damage(&lower, val, def);
    }

    if lower.contains("monsters")
        && (lower.contains("critical hit chance")
            || lower.contains("critical strike chance")
            || lower.contains("critical damage bonus")
            || lower.contains("critical strike multiplier"))
    {
        let is_multi = lower.contains("bonus") || lower.contains("multiplier");
        let sev = if (is_multi && val >= 35.0) || (!is_multi && val >= 250.0) {
            WaystoneSeverity::Danger
        } else {
            WaystoneSeverity::Caution
        };
        let msg = format!(
            "Spikes hit damage vs Phys Max Hit {:.0} / Total EHP {:.0}",
            def.phys_max_hit, def.total_ehp
        );
        return risk("monster_crit", sev, msg, Some("monster crit"));
    }

    if lower.contains("players are") && lower.contains("cursed with") {
        return analyze_curse(&lower, def);
    }

    super::waystone_rules_extra::analyze_secondary_mod(&lower, val, &m.normalized, def)
}

fn analyze_penetration(
    lower: &str,
    val: f64,
    def: &CharacterDefenseSnapshot,
) -> Option<ModRiskAssessment> {
    if lower.contains("chaos") {
        if def.chaos_inoculation {
            let msg = "Chaos Inoculation: immune to Chaos penetration".to_string();
            return risk("penetration", WaystoneSeverity::Safe, msg, None);
        }
        let eff = def.chaos_res - val;
        let sev = if eff < 30.0 || val >= 15.0 {
            WaystoneSeverity::Danger
        } else {
            WaystoneSeverity::Caution
        };
        let msg = format!(
            "Chaos penetration ignores overcap: Chaos Res {:.0}% -> {eff:.0}% effective",
            def.chaos_res
        );
        return risk("penetration", sev, msg, Some("chaos pen"));
    }
    let target_res = if lower.contains("fire") {
        def.fire_res
    } else if lower.contains("cold") {
        def.cold_res
    } else if lower.contains("lightning") {
        def.lightning_res
    } else {
        def.fire_res.min(def.cold_res).min(def.lightning_res)
    };
    let eff = target_res - val;
    let sev = if val >= 20.0 || eff < 55.0 {
        WaystoneSeverity::Danger
    } else {
        WaystoneSeverity::Caution
    };
    let msg =
        format!("Penetration bypasses overcap: effective res drops {target_res:.0}% -> {eff:.0}%");
    risk("penetration", sev, msg, Some("ele pen"))
}

fn analyze_extra_damage(
    lower: &str,
    val: f64,
    def: &CharacterDefenseSnapshot,
) -> Option<ModRiskAssessment> {
    if lower.contains("chaos") {
        if def.chaos_inoculation {
            let msg = "Chaos Inoculation: immune to Extra Chaos damage".to_string();
            return risk("extra_damage", WaystoneSeverity::Safe, msg, None);
        }
        let sev = if def.chaos_res < 35.0 || val >= 30.0 {
            WaystoneSeverity::Danger
        } else {
            WaystoneSeverity::Caution
        };
        let msg = format!(
            "+{val:.0}% extra Chaos vs {:.0}% Chaos Res (Chaos Max Hit {:.0})",
            def.chaos_res, def.chaos_max_hit
        );
        return risk("extra_damage", sev, msg, Some("extra chaos"));
    }
    let (label, res, max_hit) = if lower.contains("fire") {
        ("Fire", def.fire_res, def.fire_max_hit)
    } else if lower.contains("cold") {
        ("Cold", def.cold_res, def.cold_max_hit)
    } else if lower.contains("lightning") {
        ("Lightning", def.lightning_res, def.lightning_max_hit)
    } else {
        (
            "Elemental",
            def.fire_res.min(def.cold_res).min(def.lightning_res),
            def.fire_max_hit
                .min(def.cold_max_hit)
                .min(def.lightning_max_hit),
        )
    };
    let sev = if res < 70.0 || val >= 65.0 {
        WaystoneSeverity::Danger
    } else {
        WaystoneSeverity::Caution
    };
    let msg = format!("+{val:.0}% extra {label} vs {res:.0}% {label} Res (Max Hit {max_hit:.0})");
    risk("extra_damage", sev, msg, Some("extra ele"))
}

fn analyze_curse(lower: &str, def: &CharacterDefenseSnapshot) -> Option<ModRiskAssessment> {
    if def.curse_avoid_chance >= 95.0 {
        let msg = format!("Curse immune ({:.0}% Curse Avoid)", def.curse_avoid_chance);
        return risk("curse", WaystoneSeverity::Safe, msg, None);
    }
    if lower.contains("elemental weakness") {
        let min_over = def
            .fire_overcap
            .min(def.cold_overcap)
            .min(def.lightning_overcap);
        let sev = if min_over < 25.0 {
            WaystoneSeverity::Danger
        } else {
            WaystoneSeverity::Safe
        };
        let msg = format!(
            "Ele overcap F/C/L: +{:.0}%/+{:.0}%/+{:.0}% (need ~25–30% buffer for Elemental Weakness)",
            def.fire_overcap, def.cold_overcap, def.lightning_overcap
        );
        return risk(
            "curse",
            sev,
            msg,
            (min_over < 25.0).then_some("ele weakness"),
        );
    }
    if lower.contains("despair") {
        if def.chaos_inoculation {
            let msg = "Chaos Inoculation: Despair has no effect".to_string();
            return risk("curse", WaystoneSeverity::Safe, msg, None);
        }
        let sev = if def.chaos_overcap < 20.0 || def.chaos_res < 50.0 {
            WaystoneSeverity::Danger
        } else {
            WaystoneSeverity::Caution
        };
        let msg = format!(
            "Chaos Res {:.0}% (overcap +{:.0}%) exposed by Despair",
            def.chaos_res, def.chaos_overcap
        );
        return risk("curse", sev, msg, Some("despair"));
    }
    if lower.contains("vulnerability") {
        let sev = if def.armour >= 2000.0 || def.phys_max_hit < 7000.0 {
            WaystoneSeverity::Danger
        } else {
            WaystoneSeverity::Caution
        };
        let msg = format!(
            "Vulnerability amplifies physical hits (Armour {:.0}, Phys Max Hit {:.0})",
            def.armour, def.phys_max_hit
        );
        return risk("curse", sev, msg, Some("vulnerability"));
    }
    let msg = format!(
        "Map curse active (Curse Avoid {:.0}%)",
        def.curse_avoid_chance
    );
    risk("curse", WaystoneSeverity::Caution, msg, None)
}
