use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

/// Selectable PoB2 `statSet` entry for an active skill's primary granted effect
/// (for example `1: Arrow`, `2: Poison Burst`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillStatSetInfo {
    pub index: u32,
    pub label: String,
}

/// Extracts `(primary_granted_effect_id, selectable_stat_sets)` from an indexed `gem` or `skill`
/// entity JSON payload in PoB2's 1-based `grantedEffect.statSets` dropdown order.
pub fn extract_primary_stat_sets(
    entity_id: &str,
    entity_json: &JsonValue,
) -> (Option<String>, Vec<SkillStatSetInfo>) {
    let primary_ge_id = entity_json
        .get("granted_effect_id")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            entity_json
                .get("granted_effects")
                .and_then(JsonValue::as_array)
                .and_then(|arr| {
                    arr.iter().find_map(|ge| {
                        let is_sup = ge
                            .get("is_support")
                            .and_then(JsonValue::as_bool)
                            .unwrap_or(false);
                        if is_sup {
                            None
                        } else {
                            ge.get("id")
                                .and_then(JsonValue::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToOwned::to_owned)
                        }
                    })
                })
        })
        .or_else(|| {
            let trimmed = entity_id.trim();
            (!trimmed.is_empty() && !trimmed.starts_with("Metadata/")).then(|| trimmed.to_string())
        });

    let mut sets = Vec::new();
    if let Some(arr) = entity_json.get("stat_sets").and_then(JsonValue::as_array) {
        for ss in arr {
            if let Some(ref target_ge) = primary_ge_id
                && let Some(ss_ge) = ss
                    .get("granted_effect_id")
                    .and_then(JsonValue::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                && ss_ge != target_ge
            {
                continue;
            }
            let idx = (sets.len() + 1) as u32;
            let label = ss
                .get("label")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("Stat Set {idx}"));
            sets.push(SkillStatSetInfo { index: idx, label });
        }
    }

    (primary_ge_id, sets)
}

/// Exact Rust port of PoB2's `calcLib.doesTypeExpressionMatch` (`Modules/CalcTools.lua:81-105`).
///
/// Evaluates a postfix boolean expression over `SkillType` names with `"OR"`, `"AND"`, and `"NOT"`
/// operators against `skill_types` (and optional `minion_types`). Any truthy value left on the
/// stack at the end produces `true`.
pub fn does_type_expression_match(
    check_types: &[String],
    skill_types: &BTreeSet<String>,
    minion_types: Option<&BTreeSet<String>>,
) -> bool {
    let eval = |stack: &mut [bool]| -> bool {
        let mut len = 0usize;
        for token in check_types {
            match token.as_str() {
                "OR" | "AND" => {
                    if len >= 2 {
                        let rhs = stack[len - 1];
                        let lhs = stack[len - 2];
                        len -= 1;
                        stack[len - 1] = if token == "OR" {
                            lhs || rhs
                        } else {
                            lhs && rhs
                        };
                    } else {
                        len = 0;
                    }
                }
                "NOT" => {
                    if len >= 1 {
                        stack[len - 1] = !stack[len - 1];
                    }
                }
                skill_type => {
                    stack[len] = skill_types.contains(skill_type)
                        || minion_types.is_some_and(|m| m.contains(skill_type));
                    len += 1;
                }
            }
        }
        stack[..len].iter().any(|&v| v)
    };

    if check_types.len() <= 32 {
        let mut buf = [false; 32];
        eval(&mut buf)
    } else {
        let mut buf = vec![false; check_types.len()];
        eval(&mut buf)
    }
}

/// Evaluates PoB2 support `require_skill_types` and `exclude_skill_types` rules against an active
/// skill's effective skill types and optional minion skill types.
pub fn matches_support_type_rules(
    require_skill_types: &[String],
    exclude_skill_types: &[String],
    ignore_minion_types: bool,
    effective_skill_types: &BTreeSet<String>,
    effective_minion_types: Option<&BTreeSet<String>>,
) -> bool {
    if !exclude_skill_types.is_empty()
        && does_type_expression_match(exclude_skill_types, effective_skill_types, None)
    {
        return false;
    }
    if require_skill_types.is_empty() {
        return true;
    }
    let minion_types = if ignore_minion_types {
        None
    } else {
        effective_minion_types
    };
    does_type_expression_match(require_skill_types, effective_skill_types, minion_types)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    fn expr(tokens: &[&str]) -> Vec<String> {
        tokens.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn type_expression_and_support_rules_handle_postfix_and_minion_flags() {
        let skill = set(&["Spell", "Projectile", "Fire"]);
        let minion = set(&["Attack", "Melee"]);

        assert!(does_type_expression_match(
            &expr(&["Spell", "Projectile", "AND"]),
            &skill,
            None,
        ));
        assert!(!does_type_expression_match(
            &expr(&["Spell", "Channelling", "AND"]),
            &skill,
            None,
        ));
        assert!(does_type_expression_match(
            &expr(&["Spell", "Channelling", "NOT", "AND"]),
            &skill,
            None,
        ));
        assert!(does_type_expression_match(
            &expr(&["Attack", "Melee", "AND"]),
            &skill,
            Some(&minion),
        ));

        assert!(matches_support_type_rules(
            &expr(&["Melee"]),
            &expr(&["Trap"]),
            false,
            &skill,
            Some(&minion),
        ));
        assert!(!matches_support_type_rules(
            &expr(&["Melee"]),
            &expr(&["Trap"]),
            true,
            &skill,
            Some(&minion),
        ));
        assert!(!matches_support_type_rules(
            &expr(&["Spell"]),
            &expr(&["Fire"]),
            false,
            &skill,
            Some(&minion),
        ));
        assert!(matches_support_type_rules(
            &[],
            &expr(&["Cold"]),
            false,
            &skill,
            None,
        ));
    }

    #[test]
    fn extract_primary_stat_sets_filters_companion_support_effects() {
        let pba = serde_json::json!({
            "granted_effect_id": "PoisonBurstArrowPlayer",
            "stat_sets": [
                {"label": "Arrow", "granted_effect_id": "PoisonBurstArrowPlayer"},
                {"label": "Poison Burst", "granted_effect_id": "PoisonBurstArrowPlayer"}
            ]
        });
        let (ge, sets) =
            extract_primary_stat_sets("Metadata/Items/Gem/SkillGemPoisonBurstArrow", &pba);
        assert_eq!(ge.as_deref(), Some("PoisonBurstArrowPlayer"));
        assert_eq!(
            sets,
            vec![
                SkillStatSetInfo {
                    index: 1,
                    label: "Arrow".to_string()
                },
                SkillStatSetInfo {
                    index: 2,
                    label: "Poison Burst".to_string()
                },
            ]
        );

        let meta = serde_json::json!({
            "granted_effect_id": "MetaCastOnCritPlayer",
            "stat_sets": [
                {"label": "Cast on Critical", "granted_effect_id": "MetaCastOnCritPlayer"},
                {"label": "SupportMetaCastOnCritPlayer", "granted_effect_id": "SupportMetaCastOnCritPlayer"}
            ]
        });
        let (meta_ge, meta_sets) =
            extract_primary_stat_sets("Metadata/Items/Gems/SkillGemCastOnCritical", &meta);
        assert_eq!(meta_ge.as_deref(), Some("MetaCastOnCritPlayer"));
        assert_eq!(meta_sets.len(), 1);
        assert_eq!(meta_sets[0].label, "Cast on Critical");
    }
}
