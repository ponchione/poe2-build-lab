use super::classifier::{RoleClassifierInput, classify_candidate_role};
use super::extract::{DOMAIN_TERMS, collect_domain_terms_mask, materialize_domain_terms};
use super::text_match::is_self_mitigation_line;
use super::*;

#[test]
fn saved_mechanic_resolution_handles_aliases_and_case() {
    assert_eq!(resolve_saved_mechanic("Bleed").map(|q| q.id), Some("bleed"));
    assert_eq!(
        resolve_saved_mechanic("broken armour").map(|q| q.id),
        Some("armour-break")
    );
    assert_eq!(
        resolve_saved_mechanic("Frenzy Charges").map(|q| q.id),
        Some("frenzy-charge")
    );
    assert_eq!(
        resolve_saved_mechanic("ambush").map(|q| q.id),
        Some("stealth")
    );
    assert!(resolve_saved_mechanic("nonexistent_mechanic_xyz").is_none());
}

#[test]
fn self_mitigation_guard_filters_defensive_ailment_lines() {
    assert!(is_self_mitigation_line("30% increased freeze threshold"));
    assert!(is_self_mitigation_line("cannot be ignited"));
    assert!(is_self_mitigation_line("+500 to armour while frozen"));
    assert!(!is_self_mitigation_line(
        "enemies frozen by you take 20% increased cold damage"
    ));
    assert!(!is_self_mitigation_line(
        "gain 25% of cold damage as extra fire damage against frozen targets"
    ));
}

#[test]
fn role_classifier_distinguishes_enabler_and_payoff() {
    let terms = vec!["freez".to_string(), "frozen".to_string()];
    let en_lines = vec!["100% more Freeze Buildup".to_string()];
    let en_lower: Vec<String> = en_lines.iter().map(|l| l.to_ascii_lowercase()).collect();
    let enabler = classify_candidate_role(RoleClassifierInput {
        kind: "gem",
        category: "gem",
        mechanic_id: "freeze",
        name_lower: "freezing shards",
        tags_lower: &["cold".to_string(), "spell".to_string()],
        all_lines: &en_lines,
        all_lines_lower: &en_lower,
        match_terms: &terms,
        defensive_mechanic: false,
    })
    .expect("enabler");
    assert_eq!(enabler.role, SynergyRole::Enabler);

    let py_lines = vec![
        "Bolts that hit a Frozen enemy Consume the Freeze and cause an explosion of shrapnel."
            .to_string(),
    ];
    let py_lower: Vec<String> = py_lines.iter().map(|l| l.to_ascii_lowercase()).collect();
    let payoff = classify_candidate_role(RoleClassifierInput {
        kind: "gem",
        category: "gem",
        mechanic_id: "freeze",
        name_lower: "fragmentation rounds",
        tags_lower: &["payoff".to_string(), "projectile".to_string()],
        all_lines: &py_lines,
        all_lines_lower: &py_lower,
        match_terms: &terms,
        defensive_mechanic: false,
    })
    .expect("payoff");
    assert_eq!(payoff.role, SynergyRole::Payoff);

    let def_lines = vec!["30% increased Freeze Threshold".to_string()];
    let def_lower: Vec<String> = def_lines.iter().map(|l| l.to_ascii_lowercase()).collect();
    let self_def = classify_candidate_role(RoleClassifierInput {
        kind: "passive",
        category: "notable",
        mechanic_id: "freeze",
        name_lower: "chillproof",
        tags_lower: &["notable".to_string()],
        all_lines: &def_lines,
        all_lines_lower: &def_lower,
        match_terms: &terms,
        defensive_mechanic: false,
    });
    assert!(self_def.is_none());
}

#[test]
fn domain_terms_bitmask_preserves_sorted_order_and_intersection() {
    assert!(DOMAIN_TERMS.len() <= 64);
    assert!(DOMAIN_TERMS.windows(2).all(|w| w[0].0 < w[1].0));

    let mask_a = collect_domain_terms_mask(
        "frost bolt",
        &[
            "deals cold damage and breaks armour on critical hit".to_string(),
            "cannot inflict poison".to_string(),
        ],
        &["projectile".to_string(), "spell".to_string()],
    );
    let mask_b = collect_domain_terms_mask(
        "shatter lance",
        &["hits against frozen targets with broken armour".to_string()],
        &["projectile".to_string()],
    );
    let shared = materialize_domain_terms(mask_a & mask_b);
    assert_eq!(shared, vec!["armour_break", "cold", "projectile"]);
}

#[test]
fn role_cues_bitmask_gating_and_scored_pair_selection_parity() {
    use super::ranking::select_diverse_scored;
    use super::role_cues::{score_enabler_line, score_payoff_line};
    use super::types::ScoredPair;

    let mut pmask = 0u16;
    let mut pscore = 0.0;
    let mut preasons = Vec::new();
    score_payoff_line(
        "consumes freeze to explode",
        &mut pmask,
        &mut pscore,
        &mut preasons,
    );
    let first_score = pscore;
    score_payoff_line(
        "consuming freeze causes detonation",
        &mut pmask,
        &mut pscore,
        &mut preasons,
    );
    assert_eq!(pscore, first_score);
    assert_eq!(preasons.len(), 2);

    let mut emask = 0u16;
    let mut escore = 0.0;
    let mut ereasons = Vec::new();
    score_enabler_line(
        "cannot inflict freeze, grants a frenzy charge",
        &mut emask,
        &mut escore,
        &mut ereasons,
    );
    assert_eq!(escore, 0.0);
    score_enabler_line(
        "hits inflict freeze and 50% more freeze buildup",
        &mut emask,
        &mut escore,
        &mut ereasons,
    );
    assert!((escore - 7.2).abs() < 1e-9);

    let scored = vec![
        ScoredPair {
            en_idx: 0,
            py_idx: 1,
            score: 12.0,
            verified: true,
            direct_support_compatible: None,
            blocked_direct_support: false,
            shared_terms_mask: 1,
        },
        ScoredPair {
            en_idx: 0,
            py_idx: 2,
            score: 11.0,
            verified: true,
            direct_support_compatible: None,
            blocked_direct_support: false,
            shared_terms_mask: 1,
        },
        ScoredPair {
            en_idx: 3,
            py_idx: 4,
            score: 10.0,
            verified: true,
            direct_support_compatible: None,
            blocked_direct_support: false,
            shared_terms_mask: 1,
        },
        ScoredPair {
            en_idx: 5,
            py_idx: 6,
            score: 15.0,
            verified: false,
            direct_support_compatible: None,
            blocked_direct_support: false,
            shared_terms_mask: 1,
        },
    ];
    let picked = select_diverse_scored(&scored, 3, 1);
    assert_eq!(
        picked
            .iter()
            .map(|p| (p.en_idx, p.py_idx))
            .collect::<Vec<_>>(),
        vec![(0, 1), (3, 4), (0, 2)]
    );
}
