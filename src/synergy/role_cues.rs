use super::text_match::{
    contains_any, contains_word_exact, is_enemy_damage_taken_line, line_negates_buildup,
    line_negates_inflict_or_buildup,
};

pub(super) fn push_unique_reason(dst: &mut Vec<String>, reason: &str) -> bool {
    if dst.iter().any(|existing| existing == reason) {
        false
    } else {
        dst.push(reason.to_string());
        true
    }
}

pub(super) fn score_payoff_line(
    lower: &str,
    payoff_score: &mut f64,
    payoff_reasons: &mut Vec<String>,
) {
    if contains_any(
        lower,
        &[
            "consume ",
            "consumes ",
            "consuming ",
            "consumed ",
            "expend ",
            "expending ",
        ],
    ) && !contains_any(
        lower,
        &[
            "cannot consume ",
            "prevents them from consuming ",
            "prevents it from consuming ",
        ],
    ) && push_unique_reason(payoff_reasons, "consumes mechanic")
    {
        *payoff_score += 4.5;
    }
    if contains_any(lower, &["aggravat"])
        && push_unique_reason(payoff_reasons, "aggravates ailment")
    {
        *payoff_score += 4.0;
    }
    if contains_any(lower, &["detonat", "explod", "explosion"])
        && push_unique_reason(payoff_reasons, "triggers detonation/explosion")
    {
        *payoff_score += 3.5;
    }
    if contains_any(
        lower,
        &[
            "against frozen",
            "against shocked",
            "against ignited",
            "against bleeding",
            "against poisoned",
            "against cursed",
            "against pinned",
            "against blinded",
            "against heavy stunned",
            "against stunned",
            "against targets with",
            "against enemies with",
            "enemies frozen by you",
            "enemies shocked by you",
            "enemies ignited by you",
            "enemies cursed by you",
            "enemies with fully broken armour",
            "enemies with broken armour",
            "targets with broken armour",
            "on hitting a bleeding",
            "on hitting a parried",
            "hitting a parried",
            "hitting a bleeding",
            "hitting a frozen",
            "hitting a shocked",
            "hitting a poisoned",
            "hit a chilled or frozen",
            "hit a frozen",
            "hit a shocked",
            "hit a bleeding",
            "hit a poisoned",
            "hitting an enemy affected by",
            "affected by the same ailment",
            "affected by a lightning ailment",
            "killing blows with supported skills on",
            "killing an enemy with blood loss",
            "killing shocked enemies",
            "shattering an enemy",
            "cursed enemies killed",
            "bleeding enemies you kill",
            "primed for freeze",
            "primed for stun",
            "primed for heavy stun",
            "primed for electrocut",
            "freeze primed enemies",
            "enemies that are primed",
            "enemies which are primed",
            "while primed",
        ],
    ) && push_unique_reason(payoff_reasons, "scales/triggers against affected targets")
    {
        *payoff_score += 4.0;
    }
    if contains_any(
        lower,
        &[
            "when you freeze",
            "when you shock",
            "when you ignite",
            "when you pin",
            "when you electrocute",
            "when you break",
            "fully breaking an enemy's armour grants",
            "when you consume",
            "when you critically hit",
            "on critically",
            "on freezing",
            "on shocking",
            "on igniting",
            "on blocking",
            "when you block",
            "after you retaliate",
            "deal your thorns damage",
        ],
    ) && push_unique_reason(payoff_reasons, "triggers payoff on mechanic event")
    {
        *payoff_score += 3.8;
    }
    if contains_any(
        lower,
        &[
            "per frenzy charge",
            "per power charge",
            "per endurance charge",
            "per rage",
            "per poison",
            "per curse",
            "per minion",
            "per totem",
            "for each frenzy charge",
            "for each power charge",
            "for each endurance charge",
            "for each rage",
            "for each minion",
            "for each totem",
            "for each ailment",
        ],
    ) && push_unique_reason(payoff_reasons, "scales per stack/charge/entity")
    {
        *payoff_score += 3.6;
    }
    if (contains_any(
        lower,
        &[
            "increased effect of fully broken armour",
            "increased effect of shock",
            "increased effect of withered",
            "increased curse effect",
            "also increases",
            "increases all damage taken",
            "ignore non-negative elemental resistances",
            "is more effective against",
            "pierce enemies with",
            "increased magnitude of",
            "more magnitude",
            "more bleeding damage",
            "more poison damage",
            "more ignite damage",
            "critical damage bonus",
        ],
    ) || is_enemy_damage_taken_line(lower))
        && push_unique_reason(payoff_reasons, "amplifies mechanic payoff/damage taken")
    {
        *payoff_score += 2.6;
    }
}

pub(super) fn score_enabler_line(
    lower: &str,
    enabler_score: &mut f64,
    enabler_reasons: &mut Vec<String>,
) {
    if !line_negates_inflict_or_buildup(lower)
        && contains_any(
            lower,
            &[
                "inflicts ",
                "inflicting ",
                "to inflict ",
                "hits inflict ",
                "skills inflict ",
                "causing bleeding",
                "causing poison",
                "causing ignite",
                "causing shock",
                "causing freeze",
                "causing electrocut",
                "causing pin",
                "causing blind",
                "causing impale",
                "causing withered",
                "cause bleeding",
                "cause poison",
                "cause ignite",
                "cause shock",
                "cause freeze",
                "cause electrocut",
                "cause pin",
                "cause blind",
                "cause impale",
                "also contributes to",
                "contributes to flammability",
                "contributes to freeze",
                "contributes to shock",
                "contributes to electrocute",
            ],
        )
        && push_unique_reason(enabler_reasons, "inflicts/contributes to mechanic")
    {
        *enabler_score += 3.8;
    }
    if !line_negates_buildup(lower)
        && (contains_word_exact(lower, "buildup")
            || contains_any(
                lower,
                &[
                    "flammability magnitude",
                    "chance to shock",
                    "chance to ignite",
                    "chance to poison",
                    "chance to bleed",
                    "chance to inflict",
                    "chance to apply",
                    "chance to gain",
                    "chance to blind",
                    "chance to block",
                    "increased block chance",
                    "more likely to be inflicted",
                ],
            ))
        && push_unique_reason(enabler_reasons, "builds up / increases chance")
    {
        *enabler_score += 3.4;
    }
    if contains_any(
        lower,
        &[
            "hits break ",
            "break enemy armour",
            "break armour",
            "more armour",
            "increased armour",
            "breaks armour",
            "breaking armour",
        ],
    ) && lower.contains("break")
        && !contains_any(
            lower,
            &[
                "preventing it from breaking armour",
                "preventing them from breaking armour",
                "cannot break armour",
                "cannot break ",
            ],
        )
        && push_unique_reason(enabler_reasons, "breaks enemy armour")
    {
        *enabler_score += 3.8;
    }
    if contains_any(
        lower,
        &[
            "grants you a frenzy charge",
            "grants you a power charge",
            "grants you an endurance charge",
            "grants a frenzy charge",
            "grants a power charge",
            "grants an endurance charge",
            "gain a frenzy charge",
            "gain a power charge",
            "gain an endurance charge",
            "gain frenzy charge",
            "gain power charge",
            "gain endurance charge",
            "gain rage",
            "grants rage",
            "grants up to your maximum rage",
            "generate rage",
            "fuel your rage",
            "igniting enemies",
            "leaves behind an infusion remnant",
            "create a blood remnant",
            "spawn a ",
            "spawns a ",
            "create chilled ground",
            "leave chilled ground",
            "apply an additional curse",
            "apply exposure",
            "applies exposure",
            "inflict withered",
            "apply withered",
            "withered on hit",
            "physical thorns damage",
            "to thorns damage",
            "summon ",
            "summons ",
            "raise ",
            "raises ",
            "manifest ",
            "place a ",
            "places a ",
            "place totems",
            "create totems",
            "creates totems",
            "enter stealth",
            "gain stealth",
            "grants stealth",
            "pinning those enemies",
            "pinning enemies",
            "blinds and ignites",
            "blinds enemies",
            "cursed ground",
        ],
    ) && !line_negates_inflict_or_buildup(lower)
        && push_unique_reason(enabler_reasons, "generates resource/status/entity")
    {
        *enabler_score += 4.0;
    }
    if contains_any(
        lower,
        &["increased critical hit chance", "base critical hit chance"],
    ) && !lower.contains("cannot deal critical")
        && push_unique_reason(enabler_reasons, "enables critical hits")
    {
        *enabler_score += 3.0;
    }
    if contains_any(lower, &["presence radius", "presence area of effect"])
        && push_unique_reason(enabler_reasons, "expands presence coverage")
    {
        *enabler_score += 3.0;
    }
    if contains_any(lower, &["charm charges", "charm slots", "additional charm"])
        && push_unique_reason(enabler_reasons, "enables charm uptime/capacity")
    {
        *enabler_score += 3.0;
    }
    if contains_any(lower, &["weapon set", "weapon swap speed"])
        && push_unique_reason(enabler_reasons, "enables weapon-set interaction")
    {
        *enabler_score += 2.5;
    }
}
