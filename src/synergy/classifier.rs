use std::borrow::Cow;

use super::role_cues::{CueAcc, score_enabler_line, score_payoff_line};
use super::text_match::{
    is_self_mitigation_line, line_matches_any_term, strip_support_restriction_sentences,
    support_blocks_mechanic_lower,
};
use super::types::SynergyRole;

pub(super) struct RoleClassification {
    pub(super) role: SynergyRole,
    pub(super) enabler_score: f64,
    pub(super) payoff_score: f64,
    pub(super) blocks_mechanic: bool,
    pub(super) matched_lines: Vec<String>,
    pub(super) role_reasons: Vec<String>,
}

pub(super) struct RoleClassifierInput<'a> {
    pub(super) kind: &'a str,
    pub(super) category: &'a str,
    pub(super) mechanic_id: &'a str,
    pub(super) name_lower: &'a str,
    pub(super) tags_lower: &'a [String],
    pub(super) all_lines: &'a [String],
    pub(super) all_lines_lower: &'a [String],
    pub(super) match_terms: &'a [String],
    pub(super) defensive_mechanic: bool,
}

pub(super) fn classify_candidate_role(
    input: RoleClassifierInput<'_>,
) -> Option<RoleClassification> {
    let RoleClassifierInput {
        kind,
        category,
        mechanic_id,
        name_lower,
        tags_lower,
        all_lines,
        all_lines_lower,
        match_terms,
        defensive_mechanic,
    } = input;
    let mut matched_indices: Vec<usize> = Vec::new();
    for (idx, lower) in all_lines_lower.iter().enumerate() {
        let searchable: Cow<'_, str> = if kind == "support" {
            Cow::Owned(strip_support_restriction_sentences(lower))
        } else {
            Cow::Borrowed(lower.as_str())
        };
        if searchable.is_empty() || !line_matches_any_term(&searchable, match_terms) {
            continue;
        }
        if let Some((before_instead, _after)) = searchable.split_once("instead of")
            && !line_matches_any_term(before_instead, match_terms)
        {
            continue;
        }
        if searchable.contains("instead")
            && !searchable.contains("and vice versa")
            && let Some((before_apply, after_apply)) = searchable.split_once("apply to")
            && line_matches_any_term(before_apply, match_terms)
            && !line_matches_any_term(after_apply, match_terms)
        {
            continue;
        }
        if let Some((_, after_cannot_use)) = searchable.split_once("cannot use ") {
            let clause = after_cannot_use
                .split(['.', ';', '\n'])
                .next()
                .unwrap_or(after_cannot_use);
            if line_matches_any_term(clause, match_terms) {
                continue;
            }
        }
        if searchable.trim() == "cannot block" && line_matches_any_term("block", match_terms) {
            continue;
        }
        matched_indices.push(idx);
    }

    if matched_indices.is_empty() {
        let tag_or_name_matched = line_matches_any_term(name_lower, match_terms)
            || tags_lower
                .iter()
                .any(|t| line_matches_any_term(t, match_terms));
        if !tag_or_name_matched {
            return None;
        }
        matched_indices.extend(0..all_lines.len().min(4));
    }

    let mut enabler = CueAcc::default();
    let mut payoff = CueAcc::default();

    let has_tag = |needle: &str| tags_lower.iter().any(|t| t == needle);
    if has_tag("payoff") {
        payoff.add_tag(4.0, "tag:payoff");
    }
    if has_tag("detonator") {
        payoff.add_tag(3.5, "tag:detonator");
    }
    if has_tag("herald") {
        payoff.add_tag(2.0, "tag:herald");
    }
    if has_tag("remnant")
        && match_terms
            .iter()
            .any(|t| t.contains("remnant") || t.contains("infusion"))
    {
        enabler.add_tag(1.5, "tag:remnant");
    }

    let mut non_defensive_lines = 0usize;
    for &idx in &matched_indices {
        let lower = &all_lines_lower[idx];

        if !defensive_mechanic && is_self_mitigation_line(lower) {
            continue;
        }
        non_defensive_lines += 1;
        score_payoff_line(lower, &mut payoff);
        score_enabler_line(lower, &mut enabler);
    }

    let blocks_mechanic = kind == "support"
        && support_blocks_mechanic_lower(all_lines_lower, mechanic_id, match_terms);
    if blocks_mechanic {
        enabler.score = 0.0;
        enabler.reasons.clear();
    }

    if non_defensive_lines == 0 && enabler.score == 0.0 && payoff.score == 0.0 {
        return None;
    }

    if enabler.score == 0.0 && payoff.score == 0.0 {
        match kind {
            "gem" => {
                enabler.score = 2.0;
                enabler
                    .reasons
                    .push("active skill matching mechanic".to_string());
            }
            "support" | "unique" => {
                payoff.score = 2.0;
                payoff
                    .reasons
                    .push("modifier/item scaling mechanic".to_string());
            }
            "passive" => {
                let is_major = matches!(
                    category,
                    "keystone" | "ascendancy_notable" | "ascendancy_option"
                );
                payoff.score = if is_major { 2.2 } else { 1.6 };
                payoff.reasons.push(
                    if is_major {
                        "keystone/ascendancy scaling mechanic"
                    } else {
                        "notable/passive scaling mechanic"
                    }
                    .to_string(),
                );
            }
            _ => return None,
        }
    }

    let role = if enabler.score > 0.0 && payoff.score > 0.0 {
        let hi = enabler.score.max(payoff.score);
        let lo = enabler.score.min(payoff.score);
        if lo >= hi * 0.45 {
            SynergyRole::Both
        } else if enabler.score >= payoff.score {
            SynergyRole::Enabler
        } else {
            SynergyRole::Payoff
        }
    } else if enabler.score > 0.0 {
        SynergyRole::Enabler
    } else {
        SynergyRole::Payoff
    };

    const MAX_ENTITY_ROLE_SCORE: f64 = 8.0;
    let mut reasons = Vec::with_capacity(payoff.reasons.len() + enabler.reasons.len());
    for r in payoff.reasons.into_iter().chain(enabler.reasons) {
        if !reasons.iter().any(|existing| existing == &r) {
            reasons.push(r);
        }
    }

    Some(RoleClassification {
        role,
        enabler_score: enabler.score.min(MAX_ENTITY_ROLE_SCORE),
        payoff_score: payoff.score.min(MAX_ENTITY_ROLE_SCORE),
        blocks_mechanic,
        matched_lines: matched_indices
            .into_iter()
            .take(4)
            .map(|i| all_lines[i].clone())
            .collect(),
        role_reasons: reasons,
    })
}
