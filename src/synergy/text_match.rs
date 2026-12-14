pub(super) fn strip_support_restriction_sentences(lower: &str) -> String {
    lower
        .split(['.', ';'])
        .map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && !s.starts_with("cannot support ")
                && !s.starts_with("does not support ")
        })
        .collect::<Vec<_>>()
        .join(". ")
}

pub(super) fn contains_word_exact(haystack: &str, word: &str) -> bool {
    haystack
        .split(|c: char| !c.is_alphanumeric())
        .any(|tok| tok == word)
}

pub(super) fn is_enemy_damage_taken_line(lower: &str) -> bool {
    if !(contains_word_exact(lower, "take") || contains_word_exact(lower, "taken")) {
        return false;
    }
    if contains_any(
        lower,
        &[
            "you take",
            "minions take",
            "minions from",
            "allies take",
            "totems take",
            "doesn't cause you to take",
            "less damage",
            "reduced damage",
            "take no ",
            "take fire damage",
            "when you take",
            "damage you take",
        ],
    ) {
        return false;
    }
    if contains_any(lower, &["increased damage taken", "more damage taken"]) {
        return true;
    }
    lower.contains("damage")
        && contains_any(lower, &["increased", "more", "additional"])
        && contains_any(
            lower,
            &[
                "enemies",
                "targets",
                "causing them to take",
                "making it take",
                "parried enemies take",
            ],
        )
}

pub(super) fn line_negates_inflict_or_buildup(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "cannot inflict",
            "cannot cause",
            "cannot contribute",
            "cannot ignite",
            "cannot freeze",
            "cannot shock",
            "cannot apply ",
            "cannot generate ",
            "unable to inflict",
            "unable to ignite",
            "unable to stun",
            "unable to break",
            "making them unable to",
            "making it unable to",
            "preventing them from inflicting",
            "preventing it from inflicting",
            "preventing it from breaking",
            "preventing them from breaking",
            "doesn't cause you to",
        ],
    )
}

pub(super) fn line_negates_buildup_extra(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "cannot reach 100%",
            "causes you to accumulate",
            "cause heavy stun buildup",
            "less stun buildup",
            "less freeze buildup",
            "less pin buildup",
            "less electrocut",
            "instead apply to",
            "instead of",
        ],
    )
}

pub(super) fn support_blocks_mechanic_lower(
    all_lines_lower: &[String],
    mechanic_id: &str,
    match_terms: &[String],
) -> bool {
    const BLOCKER_PREFIXES: &[&str] = &[
        "supported skills cannot ",
        "supported attacks cannot ",
        "supported spells cannot ",
        "cannot themselves ",
        "preventing it from ",
        "preventing them from ",
        "prevents them from ",
        "prevents it from ",
        "making them unable to ",
        "making it unable to ",
        "be unable to ",
    ];

    for lower in all_lines_lower {
        for sentence in lower.split(['.', ';', '\n']) {
            let s = sentence.trim();
            if s.is_empty()
                || s.starts_with("cannot support ")
                || s.starts_with("does not support ")
            {
                continue;
            }
            for prefix in BLOCKER_PREFIXES {
                if let Some((_, rest)) = s.split_once(prefix) {
                    let clause = rest.split(',').next().unwrap_or(rest).trim();
                    if clause.starts_with("consume ") || clause.starts_with("consuming ") {
                        continue;
                    }
                    if blocker_clause_matches_mechanic(clause, mechanic_id, match_terms) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn blocker_clause_matches_mechanic(
    clause: &str,
    mechanic_id: &str,
    match_terms: &[String],
) -> bool {
    if line_matches_any_term(clause, match_terms) {
        return true;
    }
    if matches!(mechanic_id, "ignite" | "freeze" | "shock" | "electrocute")
        && clause.contains("elemental ailment")
    {
        return true;
    }
    match mechanic_id {
        "block" => contains_any(clause, &["parr", "block"]),
        "stun" => contains_any(clause, &["stun", "heavy stun"]),
        "armour-break" => contains_any(clause, &["break armour", "broken armour"]),
        "bleed" => contains_any(clause, &["bleed", "blood loss"]),
        "ignite" => clause.contains("ignit"),
        "freeze" => contains_any(clause, &["freez", "frozen"]),
        "shock" => clause.contains("shock"),
        "electrocute" => clause.contains("electrocut"),
        "poison" => clause.contains("poison"),
        "pin" => clause.contains("pin"),
        "blind" => clause.contains("blind"),
        "critical" => clause.contains("critical"),
        "frenzy-charge" => clause.contains("frenzy charge"),
        "power-charge" => clause.contains("power charge"),
        "endurance-charge" => clause.contains("endurance charge"),
        _ => false,
    }
}

pub(super) fn is_self_mitigation_line(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "on you",
            "against you",
            "cannot be frozen",
            "cannot be shocked",
            "cannot be ignited",
            "cannot be chilled",
            "cannot be poisoned",
            "cannot be bled",
            "cannot be stunned",
            "cannot be electrocuted",
            "cannot be blinded",
            "cannot be pinned",
            "cannot be cursed",
            "immune to ",
            "when you become ",
            "when you start bleeding",
            "freeze threshold",
            "stun threshold",
            "ailment threshold",
            "electrocute threshold",
            "while frozen",
            "while shocked",
            "while ignited",
            "while bleeding",
            "while poisoned",
            "while cursed",
            "while blinded",
            "while you are frozen",
            "while you are shocked",
            "while you are ignited",
            "while you are bleeding",
            "while you are poisoned",
            "reduced duration of bleeding on you",
            "reduced duration of ignite on you",
            "reduced duration of shock on you",
            "reduced duration of poison on you",
            "reduced effect of chill on you",
            "reduced effect of curses on you",
            "reduced effect of shock on you",
            "reduced critical damage bonus",
            "extra damage from critical hits",
            "hits against you",
            "minions from supported skills cannot be damaged",
        ],
    )
}

pub(super) fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

pub(super) fn line_matches_any_term(lower: &str, terms: &[String]) -> bool {
    terms.iter().any(|t| {
        let term = t.as_str();
        if matches!(term, "pin" | "ward" | "mark") {
            contains_word_exact(lower, term)
        } else if term.contains(' ') {
            contains_phrase_at_word_start(lower, term)
        } else {
            contains_word_prefix(lower, term)
        }
    })
}

fn contains_phrase_at_word_start(haystack: &str, phrase: &str) -> bool {
    let mut start = 0usize;
    while let Some(rel) = haystack[start..].find(phrase) {
        let idx = start + rel;
        let left_ok = idx == 0
            || !haystack[..idx]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
        if left_ok {
            return true;
        }
        start = idx + haystack[idx..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

fn contains_word_prefix(haystack: &str, prefix: &str) -> bool {
    haystack
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w.starts_with(prefix))
}

pub(super) fn extract_custom_match_terms(raw: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    let lower = raw.to_ascii_lowercase();
    let cleaned = lower.replace(['"', '*'], "");
    for tok in cleaned.split(|c: char| !c.is_alphanumeric()) {
        if tok.len() >= 2 && !matches!(tok, "and" | "or" | "of" | "the" | "to" | "on" | "in") {
            let s = tok.to_string();
            if !terms.contains(&s) {
                terms.push(s);
            }
        }
    }
    if terms.is_empty() && !cleaned.trim().is_empty() {
        terms.push(cleaned.trim().to_string());
    }
    terms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contains_phrase_at_word_start_handles_multibyte_utf8_midword_matches() {
        assert!(!contains_phrase_at_word_start("aéb cd", "éb cd"));
        assert!(!contains_phrase_at_word_start("fooéb cd", "éb cd"));
        assert!(contains_phrase_at_word_start("aéb cd, éb cd", "éb cd"));
        assert!(contains_phrase_at_word_start("café au lait", "au lait"));
        assert!(line_matches_any_term(
            "aéb cd, éb cd",
            &["éb cd".to_string()]
        ));
    }
}
