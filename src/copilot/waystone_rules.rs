use super::waystone_eval::{CharacterDefenseSnapshot, WaystoneSeverity};
use super::waystone_parse::ParsedWaystoneMod;

pub(super) struct ModRiskAssessment {
    pub(super) category: &'static str,
    pub(super) severity: WaystoneSeverity,
    pub(super) explanation: String,
    pub(super) lethal_tag: Option<&'static str>,
}

fn risk(
    category: &'static str,
    severity: WaystoneSeverity,
    explanation: impl Into<String>,
    lethal_tag: Option<&'static str>,
) -> Option<ModRiskAssessment> {
    Some(ModRiskAssessment {
        category,
        severity,
        explanation: explanation.into(),
        lethal_tag,
    })
}

fn has_any(s: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| s.contains(n))
}

fn sev2(danger: bool) -> WaystoneSeverity {
    if danger {
        WaystoneSeverity::Danger
    } else {
        WaystoneSeverity::Caution
    }
}

fn sev3(danger: bool, caution: bool) -> WaystoneSeverity {
    if danger {
        WaystoneSeverity::Danger
    } else if caution {
        WaystoneSeverity::Caution
    } else {
        WaystoneSeverity::Safe
    }
}

fn elem_stats(lower: &str, def: &CharacterDefenseSnapshot) -> (&'static str, f64, f64) {
    if lower.contains("fire") {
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
    }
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
        let msg = format!(
            "-{val:.0}% max res drops lowest ele res {min_ele:.0}% -> {eff:.0}% (+{more:.0}% more ele dmg taken)"
        );
        return risk(
            "max_resist",
            sev2(val >= 8.0 || eff < 68.0),
            msg,
            Some("-max res"),
        );
    }

    if lower.contains("penetrates") && lower.contains("resistance") {
        return analyze_penetration(&lower, val, def);
    }

    if lower.contains("less recovery rate") {
        let total = def.total_recovery();
        let after = total * (1.0 - val / 100.0).max(0.0);
        let msg = format!("Cuts {total:.0}/s Life+ES recovery by {val:.0}% -> {after:.0}/s");
        let sev = sev2(val >= 40.0 || (total > 0.0 && after < 120.0));
        return risk("recovery", sev, msg, None);
    }

    if has_any(
        &lower,
        &["cannot regenerate life", "no life or mana regeneration"],
    ) {
        let regen = def.life_regen.max(0.0) + def.es_regen.max(0.0);
        let share = regen / def.total_recovery().max(1.0);
        let msg = format!(
            "Disables {regen:.0}/s Life+ES regen ({:.0}% of total recovery)",
            share * 100.0
        );
        let sev = sev3(regen >= 100.0 || share >= 0.4, regen > 20.0);
        return risk("recovery", sev, msg, None);
    }

    if lower.contains("cannot be leeched from") {
        let leech = def.life_leech.max(0.0) + def.es_leech.max(0.0) + def.mana_leech.max(0.0);
        let share =
            (def.life_leech.max(0.0) + def.es_leech.max(0.0)) / def.total_recovery().max(1.0);
        let msg = if leech <= 1.0 {
            "Build has 0/s active leech — negligible impact".to_string()
        } else {
            format!("Disables {leech:.0}/s total Life/ES/Mana leech")
        };
        let sev = sev3(leech >= 100.0 || share >= 0.35, leech > 10.0);
        return risk("recovery", sev, msg, None);
    }

    if lower.contains("monsters") && has_any(&lower, &["as extra ", "extra physical damage as "]) {
        return analyze_extra_damage(&lower, val, def);
    }

    if lower.contains("monsters")
        && has_any(
            &lower,
            &[
                "critical hit chance",
                "critical strike chance",
                "critical damage bonus",
                "critical strike multiplier",
            ],
        )
    {
        let is_multi = lower.contains("bonus") || lower.contains("multiplier");
        let sev = sev2((is_multi && val >= 35.0) || (!is_multi && val >= 250.0));
        let msg = format!(
            "Spikes hit damage vs Phys Max Hit {:.0} / Total EHP {:.0}",
            def.phys_max_hit, def.total_ehp
        );
        return risk("monster_crit", sev, msg, Some("monster crit"));
    }

    if lower.contains("players are") && lower.contains("cursed with") {
        return analyze_curse(&lower, def);
    }

    analyze_secondary_mod(&lower, val, &m.normalized, def)
}

fn analyze_penetration(
    lower: &str,
    val: f64,
    def: &CharacterDefenseSnapshot,
) -> Option<ModRiskAssessment> {
    if lower.contains("chaos") {
        if def.chaos_inoculation {
            return risk(
                "penetration",
                WaystoneSeverity::Safe,
                "Chaos Inoculation: immune to Chaos penetration",
                None,
            );
        }
        let eff = def.chaos_res - val;
        let msg = format!(
            "Chaos penetration ignores overcap: Chaos Res {:.0}% -> {eff:.0}% effective",
            def.chaos_res
        );
        return risk(
            "penetration",
            sev2(eff < 30.0 || val >= 15.0),
            msg,
            Some("chaos pen"),
        );
    }
    let (_, target_res, _) = elem_stats(lower, def);
    let eff = target_res - val;
    let msg =
        format!("Penetration bypasses overcap: effective res drops {target_res:.0}% -> {eff:.0}%");
    risk(
        "penetration",
        sev2(val >= 20.0 || eff < 55.0),
        msg,
        Some("ele pen"),
    )
}

fn analyze_extra_damage(
    lower: &str,
    val: f64,
    def: &CharacterDefenseSnapshot,
) -> Option<ModRiskAssessment> {
    if lower.contains("chaos") {
        if def.chaos_inoculation {
            return risk(
                "extra_damage",
                WaystoneSeverity::Safe,
                "Chaos Inoculation: immune to Extra Chaos damage",
                None,
            );
        }
        let msg = format!(
            "+{val:.0}% extra Chaos vs {:.0}% Chaos Res (Chaos Max Hit {:.0})",
            def.chaos_res, def.chaos_max_hit
        );
        let sev = sev2(def.chaos_res < 35.0 || val >= 30.0);
        return risk("extra_damage", sev, msg, Some("extra chaos"));
    }
    let (label, res, max_hit) = elem_stats(lower, def);
    let msg = format!("+{val:.0}% extra {label} vs {res:.0}% {label} Res (Max Hit {max_hit:.0})");
    risk(
        "extra_damage",
        sev2(res < 70.0 || val >= 65.0),
        msg,
        Some("extra ele"),
    )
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
        let msg = format!(
            "Ele overcap F/C/L: +{:.0}%/+{:.0}%/+{:.0}% (need ~25–30% buffer for Elemental Weakness)",
            def.fire_overcap, def.cold_overcap, def.lightning_overcap
        );
        let tag = (min_over < 25.0).then_some("ele weakness");
        return risk("curse", sev3(min_over < 25.0, false), msg, tag);
    }
    if lower.contains("despair") {
        if def.chaos_inoculation {
            return risk(
                "curse",
                WaystoneSeverity::Safe,
                "Chaos Inoculation: Despair has no effect",
                None,
            );
        }
        let msg = format!(
            "Chaos Res {:.0}% (overcap +{:.0}%) exposed by Despair",
            def.chaos_res, def.chaos_overcap
        );
        let sev = sev2(def.chaos_overcap < 20.0 || def.chaos_res < 50.0);
        return risk("curse", sev, msg, Some("despair"));
    }
    if lower.contains("vulnerability") {
        let msg = format!(
            "Vulnerability amplifies physical hits (Armour {:.0}, Phys Max Hit {:.0})",
            def.armour, def.phys_max_hit
        );
        let sev = sev2(def.armour >= 2000.0 || def.phys_max_hit < 7000.0);
        return risk("curse", sev, msg, Some("vulnerability"));
    }
    let msg = format!(
        "Map curse active (Curse Avoid {:.0}%)",
        def.curse_avoid_chance
    );
    risk("curse", WaystoneSeverity::Caution, msg, None)
}

fn analyze_secondary_mod(
    lower: &str,
    val: f64,
    normalized: &str,
    def: &CharacterDefenseSnapshot,
) -> Option<ModRiskAssessment> {
    if lower.contains("less armour, evasion and energy shield") {
        let msg = format!(
            "-{val:.0}% global defenses (Armour {:.0} / Eva {:.0} / ES {:.0})",
            def.armour, def.evasion, def.energy_shield
        );
        return risk(
            "defense_reduction",
            sev2(val >= 25.0),
            msg,
            Some("less defenses"),
        );
    }

    if (lower.contains("less armour") && lower.contains("players"))
        || (lower.contains("overwhelm") && lower.contains("physical damage reduction"))
        || lower.contains("monsters break armour")
    {
        let sev = sev3(def.armour >= 3000.0 && val >= 25.0, def.armour >= 1000.0);
        let msg = format!(
            "Targets Armour layer (current Armour {:.0}, Phys Max Hit {:.0})",
            def.armour, def.phys_max_hit
        );
        let tag = (def.armour >= 3000.0).then_some("armour shred");
        return risk("defense_reduction", sev, msg, tag);
    }

    if has_any(lower, &["reduced chance to block", "cannot block"]) {
        let sev = sev3(def.block_chance >= 30.0, def.block_chance >= 10.0);
        let msg = format!(
            "Targets Block layer (current Block {:.0}%)",
            def.block_chance
        );
        return risk("defense_reduction", sev, msg, None);
    }

    if lower.contains("monsters reflect") {
        let msg = format!("Reflect ({val:.0}%) can instantly kill matching hit builds");
        return risk("reflect", WaystoneSeverity::Danger, msg, Some("reflect"));
    }

    if has_any(
        lower,
        &[
            "burning ground",
            "ignited ground",
            "shocked ground",
            "chilled ground",
            "always ignites",
            "elemental ailments on hit",
            "ignite, freeze and shock",
            "poison on hit",
            "bleeding on hit",
        ],
    ) {
        return analyze_ailment_hazard(lower, def);
    }

    if has_any(lower, &["monsters are hexproof", "immune to curses"])
        || (lower.contains("effect of curses on monsters") && has_any(lower, &["less", "reduced"]))
    {
        let caution = def.uses_curses && (has_any(lower, &["hexproof", "immune"]) || val >= 50.0);
        let msg = if def.uses_curses {
            "Weakens or blocks build curses on enemies"
        } else {
            "No active curse gem detected in build"
        };
        return risk("offense_check", sev3(false, caution), msg, None);
    }

    if lower.contains("chance to avoid") && has_any(lower, &["ailment", "poison", "bleed"]) {
        let sev = sev3(
            def.dot_dps_share >= 0.35 && val >= 50.0,
            def.dot_dps_share >= 0.2,
        );
        let msg = format!(
            "{val:.0}% monster ailment avoid vs {:.0}% DoT DPS share",
            def.dot_dps_share * 100.0
        );
        return risk("offense_check", sev, msg, None);
    }

    if (lower.contains("increased monster") && lower.contains("damage"))
        || (lower.contains("monsters deal") && lower.contains("increased damage"))
    {
        let msg = format!(
            "+{val:.0}% monster damage vs Phys Max Hit {:.0}",
            def.phys_max_hit
        );
        let tag = (val >= 20.0).then_some("inc damage");
        return risk("speed_damage", sev3(false, val >= 25.0), msg, tag);
    }

    if lower.contains("monster")
        && lower.contains("increased")
        && has_any(
            lower,
            &[
                "attack speed",
                "cast speed",
                "attack, cast and movement speed",
                "action speed",
            ],
        )
    {
        let msg = format!("+{val:.0}% faster monster attacks/casts increases burst frequency");
        let tag = (val >= 25.0).then_some("monster speed");
        return risk("speed_damage", sev3(false, val >= 25.0), msg, tag);
    }

    if has_any(
        lower,
        &[
            "reduced flask charges",
            "cannot gain flask charges",
            "less cooldown recovery rate",
        ],
    ) {
        let msg = format!("Slows flask/cooldown sustain ({normalized})");
        return risk("utility", WaystoneSeverity::Caution, msg, None);
    }

    None
}

fn analyze_ailment_hazard(
    lower: &str,
    def: &CharacterDefenseSnapshot,
) -> Option<ModRiskAssessment> {
    let ailment = if lower.contains("shock") {
        "shock"
    } else if lower.contains("chill") || lower.contains("freeze") {
        "freeze"
    } else if lower.contains("poison") {
        "poison"
    } else if lower.contains("bleed") {
        "bleed"
    } else {
        "ignite"
    };
    if ailment == "poison" && def.chaos_inoculation {
        return risk(
            "ailment",
            WaystoneSeverity::Safe,
            "Chaos Inoculation: immune to Poison",
            None,
        );
    }
    let answered = def.answered_ailments.contains(ailment);
    let sev = if answered {
        WaystoneSeverity::Safe
    } else {
        sev2(has_any(
            lower,
            &["shocked ground", "ignite, freeze and shock"],
        ))
    };
    let msg = if answered {
        format!("{ailment} hazard is answered by build ailment defenses")
    } else {
        format!("No verified {ailment} answer configured on this character")
    };
    let tag = (!answered && lower.contains("shocked ground")).then_some("shocked ground");
    risk("ailment", sev, msg, tag)
}
