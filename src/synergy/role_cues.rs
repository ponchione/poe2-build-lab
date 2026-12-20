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

#[derive(Default)]
pub(super) struct CueAcc {
    pub(super) mask: u16,
    pub(super) score: f64,
    pub(super) reasons: Vec<String>,
}

impl CueAcc {
    pub(super) fn add(&mut self, bit: u16, pts: f64, reason: &str) {
        self.mask |= bit;
        self.reasons.push(reason.to_string());
        self.score += pts;
    }

    pub(super) fn add_tag(&mut self, pts: f64, reason: &str) {
        if push_unique_reason(&mut self.reasons, reason) {
            self.score += pts;
        }
    }

    fn needs(&self, bit: u16) -> bool {
        (self.mask & bit) == 0
    }
}

pub(super) fn push_unique_reason(dst: &mut Vec<String>, reason: &str) -> bool {
    if dst.iter().any(|existing| existing == reason) {
        false
    } else {
        dst.push(reason.to_string());
        true
    }
}

pub(super) fn score_payoff_line(lower: &str, acc: &mut CueAcc) {
    if acc.mask == PAYOFF_ALL {
        return;
    }
    if acc.needs(PAYOFF_CONSUMES)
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
        acc.add(PAYOFF_CONSUMES, 4.5, "consumes mechanic");
    }
    if acc.needs(PAYOFF_AGGRAVATES) && lower.contains("aggravat") {
        acc.add(PAYOFF_AGGRAVATES, 4.0, "aggravates ailment");
    }
    if acc.needs(PAYOFF_DETONATES) && contains_any(lower, &["detonat", "explod", "explosion"]) {
        acc.add(PAYOFF_DETONATES, 3.5, "triggers detonation/explosion");
    }
    if acc.needs(PAYOFF_SCALES_TARGET)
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
        acc.add(
            PAYOFF_SCALES_TARGET,
            4.0,
            "scales/triggers against affected targets",
        );
    }
    if acc.needs(PAYOFF_TRIGGERS_EVENT)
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
        acc.add(
            PAYOFF_TRIGGERS_EVENT,
            3.8,
            "triggers payoff on mechanic event",
        );
    }
    if acc.needs(PAYOFF_SCALES_STACK)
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
        acc.add(PAYOFF_SCALES_STACK, 3.6, "scales per stack/charge/entity");
    }
    if acc.needs(PAYOFF_AMPLIFIES)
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
        acc.add(
            PAYOFF_AMPLIFIES,
            2.6,
            "amplifies mechanic payoff/damage taken",
        );
    }
}

pub(super) fn score_enabler_line(lower: &str, acc: &mut CueAcc) {
    if acc.mask == ENABLER_ALL {
        return;
    }
    let negates_inflict = if (acc.mask & ENABLER_NEEDS_NEGATE) != ENABLER_NEEDS_NEGATE {
        line_negates_inflict_or_buildup(lower)
    } else {
        true
    };
    if acc.needs(ENABLER_INFLICTS)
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
        acc.add(ENABLER_INFLICTS, 3.8, "inflicts/contributes to mechanic");
    }
    if acc.needs(ENABLER_BUILDUP)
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
        acc.add(ENABLER_BUILDUP, 3.4, "builds up / increases chance");
    }
    if acc.needs(ENABLER_ARMOUR_BREAK)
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
                "cannot break ",
            ],
        )
    {
        acc.add(ENABLER_ARMOUR_BREAK, 3.8, "breaks enemy armour");
    }
    if acc.needs(ENABLER_GENERATES)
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
        acc.add(ENABLER_GENERATES, 4.0, "generates resource/status/entity");
    }
    if acc.needs(ENABLER_CRIT)
        && contains_any(
            lower,
            &["increased critical hit chance", "base critical hit chance"],
        )
        && !lower.contains("cannot deal critical")
    {
        acc.add(ENABLER_CRIT, 3.0, "enables critical hits");
    }
    if acc.needs(ENABLER_PRESENCE)
        && contains_any(lower, &["presence radius", "presence area of effect"])
    {
        acc.add(ENABLER_PRESENCE, 3.0, "expands presence coverage");
    }
    if acc.needs(ENABLER_CHARM)
        && contains_any(lower, &["charm charges", "charm slots", "additional charm"])
    {
        acc.add(ENABLER_CHARM, 3.0, "enables charm uptime/capacity");
    }
    if acc.needs(ENABLER_WEAPON_SET) && contains_any(lower, &["weapon set", "weapon swap speed"]) {
        acc.add(ENABLER_WEAPON_SET, 2.5, "enables weapon-set interaction");
    }
}
