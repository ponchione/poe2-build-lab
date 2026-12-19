use super::waystone_eval::{CharacterDefenseSnapshot, WaystoneSeverity};
use super::waystone_rules::{ModRiskAssessment, risk};

pub(super) fn analyze_secondary_mod(
    lower: &str,
    val: f64,
    normalized: &str,
    def: &CharacterDefenseSnapshot,
) -> Option<ModRiskAssessment> {
    if lower.contains("less armour, evasion and energy shield") {
        let sev = if val >= 25.0 {
            WaystoneSeverity::Danger
        } else {
            WaystoneSeverity::Caution
        };
        let msg = format!(
            "-{val:.0}% global defenses (Armour {:.0} / Eva {:.0} / ES {:.0})",
            def.armour, def.evasion, def.energy_shield
        );
        return risk("defense_reduction", sev, msg, Some("less defenses"));
    }

    if (lower.contains("less armour") && lower.contains("players"))
        || (lower.contains("overwhelm") && lower.contains("physical damage reduction"))
        || lower.contains("monsters break armour")
    {
        let sev = if def.armour >= 3000.0 && val >= 25.0 {
            WaystoneSeverity::Danger
        } else if def.armour >= 1000.0 {
            WaystoneSeverity::Caution
        } else {
            WaystoneSeverity::Safe
        };
        let msg = format!(
            "Targets Armour layer (current Armour {:.0}, Phys Max Hit {:.0})",
            def.armour, def.phys_max_hit
        );
        return risk(
            "defense_reduction",
            sev,
            msg,
            (def.armour >= 3000.0).then_some("armour shred"),
        );
    }

    if lower.contains("reduced chance to block") || lower.contains("cannot block") {
        let sev = if def.block_chance >= 30.0 {
            WaystoneSeverity::Danger
        } else if def.block_chance >= 10.0 {
            WaystoneSeverity::Caution
        } else {
            WaystoneSeverity::Safe
        };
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

    if lower.contains("burning ground")
        || lower.contains("ignited ground")
        || lower.contains("shocked ground")
        || lower.contains("chilled ground")
        || lower.contains("always ignites")
        || lower.contains("elemental ailments on hit")
        || lower.contains("ignite, freeze and shock")
        || lower.contains("poison on hit")
        || lower.contains("bleeding on hit")
    {
        return analyze_ailment_hazard(lower, def);
    }

    if lower.contains("monsters are hexproof")
        || lower.contains("immune to curses")
        || (lower.contains("effect of curses on monsters")
            && (lower.contains("less") || lower.contains("reduced")))
    {
        let sev = if def.uses_curses
            && (lower.contains("hexproof") || lower.contains("immune") || val >= 50.0)
        {
            WaystoneSeverity::Caution
        } else {
            WaystoneSeverity::Safe
        };
        let msg = if def.uses_curses {
            "Weakens or blocks build curses on enemies".to_string()
        } else {
            "No active curse gem detected in build".to_string()
        };
        return risk("offense_check", sev, msg, None);
    }

    if lower.contains("chance to avoid")
        && (lower.contains("ailment") || lower.contains("poison") || lower.contains("bleed"))
    {
        let sev = if def.dot_dps_share >= 0.35 && val >= 50.0 {
            WaystoneSeverity::Danger
        } else if def.dot_dps_share >= 0.2 {
            WaystoneSeverity::Caution
        } else {
            WaystoneSeverity::Safe
        };
        let msg = format!(
            "{val:.0}% monster ailment avoid vs {:.0}% DoT DPS share",
            def.dot_dps_share * 100.0
        );
        return risk("offense_check", sev, msg, None);
    }

    if (lower.contains("increased monster") && lower.contains("damage"))
        || (lower.contains("monsters deal") && lower.contains("increased damage"))
    {
        let sev = if val >= 25.0 {
            WaystoneSeverity::Caution
        } else {
            WaystoneSeverity::Safe
        };
        let msg = format!(
            "+{val:.0}% monster damage vs Phys Max Hit {:.0}",
            def.phys_max_hit
        );
        return risk(
            "speed_damage",
            sev,
            msg,
            (val >= 20.0).then_some("inc damage"),
        );
    }

    if lower.contains("monster")
        && lower.contains("increased")
        && (lower.contains("attack speed")
            || lower.contains("cast speed")
            || lower.contains("attack, cast and movement speed")
            || lower.contains("action speed"))
    {
        let sev = if val >= 25.0 {
            WaystoneSeverity::Caution
        } else {
            WaystoneSeverity::Safe
        };
        let msg = format!("+{val:.0}% faster monster attacks/casts increases burst frequency");
        return risk(
            "speed_damage",
            sev,
            msg,
            (val >= 25.0).then_some("monster speed"),
        );
    }

    if lower.contains("reduced flask charges")
        || lower.contains("cannot gain flask charges")
        || lower.contains("less cooldown recovery rate")
    {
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
            "Chaos Inoculation: immune to Poison".to_string(),
            None,
        );
    }
    let answered = def.answered_ailments.contains(ailment);
    let sev = if answered {
        WaystoneSeverity::Safe
    } else if lower.contains("shocked ground") || lower.contains("ignite, freeze and shock") {
        WaystoneSeverity::Danger
    } else {
        WaystoneSeverity::Caution
    };
    let msg = if answered {
        format!("{ailment} hazard is answered by build ailment defenses")
    } else {
        format!("No verified {ailment} answer configured on this character")
    };
    risk(
        "ailment",
        sev,
        msg,
        (!answered && lower.contains("shocked ground")).then_some("shocked ground"),
    )
}
