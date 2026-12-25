use super::text_match::{
    contains_any, contains_word_exact, is_enemy_damage_taken_line, line_negates_buildup_extra,
    line_negates_inflict_or_buildup,
};

/// Wording that marks a lowercase stat line as enabling a mechanic or paying it off.
struct RoleCue {
    points: f64,
    reason: &'static str,
    matches: fn(&str) -> bool,
}

const PAYOFF_CUES: &[RoleCue] = &[
    RoleCue {
        points: 4.5,
        reason: "consumes mechanic",
        matches: |line| {
            contains_any(
                line,
                &[
                    "consume ",
                    "consumes ",
                    "consuming ",
                    "consumed ",
                    "expend ",
                    "expending ",
                ],
            ) && !contains_any(
                line,
                &[
                    "cannot consume ",
                    "prevents them from consuming ",
                    "prevents it from consuming ",
                ],
            )
        },
    },
    RoleCue {
        points: 4.0,
        reason: "aggravates ailment",
        matches: |line| line.contains("aggravat"),
    },
    RoleCue {
        points: 3.5,
        reason: "triggers detonation/explosion",
        matches: |line| contains_any(line, &["detonat", "explod", "explosion"]),
    },
    RoleCue {
        points: 4.0,
        reason: "scales/triggers against affected targets",
        matches: |line| {
            contains_any(
                line,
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
        },
    },
    RoleCue {
        points: 3.8,
        reason: "triggers payoff on mechanic event",
        matches: |line| {
            contains_any(
                line,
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
        },
    },
    RoleCue {
        points: 3.6,
        reason: "scales per stack/charge/entity",
        matches: |line| {
            contains_any(
                line,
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
        },
    },
    RoleCue {
        points: 2.6,
        reason: "amplifies mechanic payoff/damage taken",
        matches: |line| {
            contains_any(
                line,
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
            ) || is_enemy_damage_taken_line(line)
        },
    },
];

const ENABLER_CUES: &[RoleCue] = &[
    RoleCue {
        points: 3.8,
        reason: "inflicts/contributes to mechanic",
        matches: |line| {
            contains_any(
                line,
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
            ) && !line_negates_inflict_or_buildup(line)
        },
    },
    RoleCue {
        points: 3.4,
        reason: "builds up / increases chance",
        matches: |line| {
            (contains_word_exact(line, "buildup")
                || contains_any(
                    line,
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
                && !line_negates_inflict_or_buildup(line)
                && !line_negates_buildup_extra(line)
        },
    },
    RoleCue {
        points: 3.8,
        reason: "breaks enemy armour",
        matches: |line| {
            line.contains("break")
                && contains_any(
                    line,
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
                    line,
                    &[
                        "preventing it from breaking armour",
                        "preventing them from breaking armour",
                        "cannot break ",
                    ],
                )
        },
    },
    RoleCue {
        points: 4.0,
        reason: "generates resource/status/entity",
        matches: |line| {
            contains_any(
                line,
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
            ) && !line_negates_inflict_or_buildup(line)
        },
    },
    RoleCue {
        points: 3.0,
        reason: "enables critical hits",
        matches: |line| {
            contains_any(
                line,
                &["increased critical hit chance", "base critical hit chance"],
            ) && !line.contains("cannot deal critical")
        },
    },
    RoleCue {
        points: 3.0,
        reason: "expands presence coverage",
        matches: |line| contains_any(line, &["presence radius", "presence area of effect"]),
    },
    RoleCue {
        points: 3.0,
        reason: "enables charm uptime/capacity",
        matches: |line| contains_any(line, &["charm charges", "charm slots", "additional charm"]),
    },
    RoleCue {
        points: 2.5,
        reason: "enables weapon-set interaction",
        matches: |line| contains_any(line, &["weapon set", "weapon swap speed"]),
    },
];

#[derive(Default)]
pub(super) struct CueAcc {
    scored_cues: u16,
    pub(super) score: f64,
    pub(super) reasons: Vec<String>,
}

impl CueAcc {
    pub(super) fn add(&mut self, points: f64, reason: &str) {
        self.score += points;
        self.reasons.push(reason.to_string());
    }

    /// Scores the cues `lower` matches, counting each cue once across all lines.
    fn score_line(&mut self, lower: &str, cues: &[RoleCue]) {
        for (idx, cue) in cues.iter().enumerate() {
            let bit = 1 << idx;
            if self.scored_cues & bit == 0 && (cue.matches)(lower) {
                self.scored_cues |= bit;
                self.add(cue.points, cue.reason);
            }
        }
    }
}

pub(super) fn score_payoff_line(lower: &str, acc: &mut CueAcc) {
    acc.score_line(lower, PAYOFF_CUES);
}

pub(super) fn score_enabler_line(lower: &str, acc: &mut CueAcc) {
    acc.score_line(lower, ENABLER_CUES);
}
