use std::borrow::Cow;

use super::role_cues::{push_unique_reason, score_enabler_line, score_payoff_line};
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

    let mut enabler_score = 0.0f64;
    let mut payoff_score = 0.0f64;
    let mut enabler_reasons: Vec<String> = Vec::new();
    let mut payoff_reasons: Vec<String> = Vec::new();

    let has_tag = |needle: &str| tags_lower.iter().any(|t| t == needle);
    if has_tag("payoff") && push_unique_reason(&mut payoff_reasons, "tag:payoff") {
        payoff_score += 4.0;
    }
    if has_tag("detonator") && push_unique_reason(&mut payoff_reasons, "tag:detonator") {
        payoff_score += 3.5;
    }
    if has_tag("herald") && push_unique_reason(&mut payoff_reasons, "tag:herald") {
        payoff_score += 2.0;
    }
    if has_tag("remnant")
        && match_terms
            .iter()
            .any(|t| t.contains("remnant") || t.contains("infusion"))
        && push_unique_reason(&mut enabler_reasons, "tag:remnant")
    {
        enabler_score += 1.5;
    }

    let mut payoff_mask = 0u16;
    let mut enabler_mask = 0u16;
    let mut non_defensive_lines = 0usize;
    for &idx in &matched_indices {
        let lower = &all_lines_lower[idx];

        if !defensive_mechanic && is_self_mitigation_line(lower) {
            continue;
        }
        non_defensive_lines += 1;

        score_payoff_line(
            lower,
            &mut payoff_mask,
            &mut payoff_score,
            &mut payoff_reasons,
        );
        score_enabler_line(
            lower,
            &mut enabler_mask,
            &mut enabler_score,
            &mut enabler_reasons,
        );
    }

    let blocks_mechanic = kind == "support"
        && support_blocks_mechanic_lower(all_lines_lower, mechanic_id, match_terms);
    if blocks_mechanic {
        enabler_score = 0.0;
        enabler_reasons.clear();
    }

    if non_defensive_lines == 0 && enabler_score == 0.0 && payoff_score == 0.0 {
        return None;
    }

    if enabler_score == 0.0 && payoff_score == 0.0 {
        match kind {
            "gem" => {
                enabler_score = 2.0;
                enabler_reasons.push("active skill matching mechanic".to_string());
            }
            "support" | "unique" => {
                payoff_score = 2.0;
                payoff_reasons.push("modifier/item scaling mechanic".to_string());
            }
            "passive" => {
                if category == "keystone"
                    || category == "ascendancy_notable"
                    || category == "ascendancy_option"
                {
                    payoff_score = 2.2;
                    payoff_reasons.push("keystone/ascendancy scaling mechanic".to_string());
                } else {
                    payoff_score = 1.6;
                    payoff_reasons.push("notable/passive scaling mechanic".to_string());
                }
            }
            _ => return None,
        }
    }

    let role = if enabler_score > 0.0 && payoff_score > 0.0 {
        let hi = enabler_score.max(payoff_score);
        let lo = enabler_score.min(payoff_score);
        if lo >= hi * 0.45 {
            SynergyRole::Both
        } else if enabler_score >= payoff_score {
            SynergyRole::Enabler
        } else {
            SynergyRole::Payoff
        }
    } else if enabler_score > 0.0 {
        SynergyRole::Enabler
    } else {
        SynergyRole::Payoff
    };

    const MAX_ENTITY_ROLE_SCORE: f64 = 8.0;
    let capped_enabler = enabler_score.min(MAX_ENTITY_ROLE_SCORE);
    let capped_payoff = payoff_score.min(MAX_ENTITY_ROLE_SCORE);

    let mut reasons = Vec::with_capacity(payoff_reasons.len() + enabler_reasons.len());
    for r in payoff_reasons.into_iter().chain(enabler_reasons) {
        if !reasons.iter().any(|existing| existing == &r) {
            reasons.push(r);
        }
    }

    Some(RoleClassification {
        role,
        enabler_score: capped_enabler,
        payoff_score: capped_payoff,
        blocks_mechanic,
        matched_lines: matched_indices
            .into_iter()
            .take(4)
            .map(|i| all_lines[i].clone())
            .collect(),
        role_reasons: reasons,
    })
}
