use super::text_match::{
    contains_any, contains_word_exact, is_enemy_damage_taken_line, line_negates_buildup_extra,
    line_negates_inflict_or_buildup,
};

const PAYOFF_CONSUMES: u16 = 1 << 0;
const PAYOFF_AGGRAVATES: u16 = 1 << 1;
const PAYOFF_DETONATES: u16 = 1 << 2;
const PAYOFF_SCALES_TARGET: u16 = 1 << 3;
const PAYOFF_TRIGGERS_EVENT: u16 = 1 << 4;
const PAYOFF_SCALES_STACK: u16 = 1 << 5;
const PAYOFF_AMPLIFIES: u16 = 1 << 6;
const PAYOFF_ALL: u16 = (1 << 7) - 1;

const ENABLER_INFLICTS: u16 = 1 << 0;
const ENABLER_BUILDUP: u16 = 1 << 1;
const ENABLER_ARMOUR_BREAK: u16 = 1 << 2;
const ENABLER_GENERATES: u16 = 1 << 3;
const ENABLER_CRIT: u16 = 1 << 4;
const ENABLER_PRESENCE: u16 = 1 << 5;
const ENABLER_CHARM: u16 = 1 << 6;
const ENABLER_WEAPON_SET: u16 = 1 << 7;
const ENABLER_NEEDS_NEGATE: u16 = ENABLER_INFLICTS | ENABLER_BUILDUP | ENABLER_GENERATES;
const ENABLER_ALL: u16 = (1 << 8) - 1;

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
    payoff_mask: &mut u16,
    payoff_score: &mut f64,
    payoff_reasons: &mut Vec<String>,
) {
    if *payoff_mask == PAYOFF_ALL {
        return;
    }
    if (*payoff_mask & PAYOFF_CONSUMES) == 0
        && contains_any(
            lower,
            &[
                "consume ",
                "consumes ",
                "consuming ",
                "consumed ",
                "expend ",
                "expending ",
            ],
        )
        && !contains_any(
            lower,
            &[
                "cannot consume ",
                "prevents them from consuming ",
                "prevents it from consuming ",
            ],
        )
    {
        *payoff_mask |= PAYOFF_CONSUMES;
        payoff_reasons.push("consumes mechanic".to_string());
        *payoff_score += 4.5;
    }
    if (*payoff_mask & PAYOFF_AGGRAVATES) == 0 && lower.contains("aggravat") {
        *payoff_mask |= PAYOFF_AGGRAVATES;
        payoff_reasons.push("aggravates ailment".to_string());
        *payoff_score += 4.0;
    }
    if (*payoff_mask & PAYOFF_DETONATES) == 0
        && contains_any(lower, &["detonat", "explod", "explosion"])
    {
        *payoff_mask |= PAYOFF_DETONATES;
        payoff_reasons.push("triggers detonation/explosion".to_string());
        *payoff_score += 3.5;
    }
    if (*payoff_mask & PAYOFF_SCALES_TARGET) == 0
        && contains_any(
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
        )
    {
        *payoff_mask |= PAYOFF_SCALES_TARGET;
        payoff_reasons.push("scales/triggers against affected targets".to_string());
        *payoff_score += 4.0;
    }
    if (*payoff_mask & PAYOFF_TRIGGERS_EVENT) == 0
        && contains_any(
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
        )
    {
        *payoff_mask |= PAYOFF_TRIGGERS_EVENT;
        payoff_reasons.push("triggers payoff on mechanic event".to_string());
        *payoff_score += 3.8;
    }
    if (*payoff_mask & PAYOFF_SCALES_STACK) == 0
        && contains_any(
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
        )
    {
        *payoff_mask |= PAYOFF_SCALES_STACK;
        payoff_reasons.push("scales per stack/charge/entity".to_string());
        *payoff_score += 3.6;
    }
    if (*payoff_mask & PAYOFF_AMPLIFIES) == 0
        && (contains_any(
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
    {
        *payoff_mask |= PAYOFF_AMPLIFIES;
        payoff_reasons.push("amplifies mechanic payoff/damage taken".to_string());
        *payoff_score += 2.6;
    }
}

pub(super) fn score_enabler_line(
    lower: &str,
    enabler_mask: &mut u16,
    enabler_score: &mut f64,
    enabler_reasons: &mut Vec<String>,
) {
    if *enabler_mask == ENABLER_ALL {
        return;
    }
    let negates_inflict = if (*enabler_mask & ENABLER_NEEDS_NEGATE) != ENABLER_NEEDS_NEGATE {
        line_negates_inflict_or_buildup(lower)
    } else {
        true
    };
    if (*enabler_mask & ENABLER_INFLICTS) == 0
        && !negates_inflict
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
    {
        *enabler_mask |= ENABLER_INFLICTS;
        enabler_reasons.push("inflicts/contributes to mechanic".to_string());
        *enabler_score += 3.8;
    }
    if (*enabler_mask & ENABLER_BUILDUP) == 0
        && !negates_inflict
        && !line_negates_buildup_extra(lower)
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
    {
        *enabler_mask |= ENABLER_BUILDUP;
        enabler_reasons.push("builds up / increases chance".to_string());
        *enabler_score += 3.4;
    }
    if (*enabler_mask & ENABLER_ARMOUR_BREAK) == 0
        && lower.contains("break")
        && contains_any(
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
        )
        && !contains_any(
            lower,
            &[
                "preventing it from breaking armour",
                "preventing them from breaking armour",
                "cannot break armour",
                "cannot break ",
            ],
        )
    {
        *enabler_mask |= ENABLER_ARMOUR_BREAK;
        enabler_reasons.push("breaks enemy armour".to_string());
        *enabler_score += 3.8;
    }
    if (*enabler_mask & ENABLER_GENERATES) == 0
        && !negates_inflict
        && contains_any(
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
        )
    {
        *enabler_mask |= ENABLER_GENERATES;
        enabler_reasons.push("generates resource/status/entity".to_string());
        *enabler_score += 4.0;
    }
    if (*enabler_mask & ENABLER_CRIT) == 0
        && contains_any(
            lower,
            &["increased critical hit chance", "base critical hit chance"],
        )
        && !lower.contains("cannot deal critical")
    {
        *enabler_mask |= ENABLER_CRIT;
        enabler_reasons.push("enables critical hits".to_string());
        *enabler_score += 3.0;
    }
    if (*enabler_mask & ENABLER_PRESENCE) == 0
        && contains_any(lower, &["presence radius", "presence area of effect"])
    {
        *enabler_mask |= ENABLER_PRESENCE;
        enabler_reasons.push("expands presence coverage".to_string());
        *enabler_score += 3.0;
    }
    if (*enabler_mask & ENABLER_CHARM) == 0
        && contains_any(lower, &["charm charges", "charm slots", "additional charm"])
    {
        *enabler_mask |= ENABLER_CHARM;
        enabler_reasons.push("enables charm uptime/capacity".to_string());
        *enabler_score += 3.0;
    }
    if (*enabler_mask & ENABLER_WEAPON_SET) == 0
        && contains_any(lower, &["weapon set", "weapon swap speed"])
    {
        *enabler_mask |= ENABLER_WEAPON_SET;
        enabler_reasons.push("enables weapon-set interaction".to_string());
        *enabler_score += 2.5;
    }
}
