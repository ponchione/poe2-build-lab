use super::*;

#[test]
fn fts5_builder_handles_punctuation_phrases_prefixes_and_operators() {
    assert_eq!(
        build_fts5_match_expr("Target: Cadigan's Forge").unwrap(),
        r#""Target:" "Cadigan's" "Forge""#
    );
    assert_eq!(
        build_fts5_match_expr("Battle-hardened").unwrap(),
        r#""Battle-hardened""#
    );
    assert_eq!(
        build_fts5_match_expr(r#""additional Weapon Set" +10%"#).unwrap(),
        r#""additional Weapon Set" "+10%""#
    );
    assert_eq!(
        build_fts5_match_expr("poison OR bleed*").unwrap(),
        r#""poison" OR "bleed"*"#
    );
    assert_eq!(
        build_fts5_match_expr("OR poison OR OR bleed AND").unwrap(),
        r#""poison" OR "bleed""#
    );
    assert_eq!(
        build_fts5_match_expr("Rare or Unique").unwrap(),
        r#""Rare" "or" "Unique""#
    );
    assert!(build_fts5_match_expr("   ").is_err());
    assert!(build_fts5_match_expr("+ - : /").is_err());
}

#[test]
fn normalize_kind_validates_known_kinds() {
    assert_eq!(normalize_entity_kind("GEM").unwrap(), "gem");
    assert_eq!(normalize_entity_kind("Passive").unwrap(), "passive");
    assert_eq!(normalize_entity_kind("ascendancy").unwrap(), "ascendancy");
    assert!(normalize_entity_kind("gems").is_err());
    assert!(normalize_entity_kind("banana").is_err());
}

#[test]
fn summarize_coverage_classifies_all_states() {
    let mk = |status: &str| CoverageRow {
        kind: "passive".to_string(),
        id: "1".to_string(),
        scope: String::new(),
        line: "x".to_string(),
        status: status.to_string(),
    };
    assert_eq!(summarize_coverage(&[]).0, CoverageOverallStatus::NoLines);
    assert_eq!(
        summarize_coverage(&[mk("full"), mk("full")]).0,
        CoverageOverallStatus::Full
    );
    assert_eq!(
        summarize_coverage(&[mk("none"), mk("none")]).0,
        CoverageOverallStatus::None
    );
    assert_eq!(
        summarize_coverage(&[mk("full"), mk("none")]).0,
        CoverageOverallStatus::Partial
    );
    assert_eq!(
        summarize_coverage(&[mk("partial")]).0,
        CoverageOverallStatus::Partial
    );
}
