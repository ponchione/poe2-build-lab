use std::collections::BTreeSet;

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
    if check_types.len() <= 32 {
        let mut stack = [false; 32];
        let mut len = 0usize;
        for token in check_types {
            match token.as_str() {
                "OR" => {
                    if len >= 2 {
                        let rhs = stack[len - 1];
                        let lhs = stack[len - 2];
                        len -= 1;
                        stack[len - 1] = lhs || rhs;
                    } else {
                        len = 0;
                    }
                }
                "AND" => {
                    if len >= 2 {
                        let rhs = stack[len - 1];
                        let lhs = stack[len - 2];
                        len -= 1;
                        stack[len - 1] = lhs && rhs;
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
                    let matched = skill_types.contains(skill_type)
                        || minion_types.is_some_and(|m| m.contains(skill_type));
                    stack[len] = matched;
                    len += 1;
                }
            }
        }
        return stack[..len].iter().any(|&v| v);
    }

    let mut stack: Vec<bool> = Vec::with_capacity(check_types.len());
    for token in check_types {
        match token.as_str() {
            "OR" => {
                if let (Some(rhs), Some(lhs)) = (stack.pop(), stack.pop()) {
                    stack.push(lhs || rhs);
                }
            }
            "AND" => {
                if let (Some(rhs), Some(lhs)) = (stack.pop(), stack.pop()) {
                    stack.push(lhs && rhs);
                }
            }
            "NOT" => {
                if let Some(top) = stack.last_mut() {
                    *top = !*top;
                }
            }
            skill_type => {
                let matched = skill_types.contains(skill_type)
                    || minion_types.is_some_and(|m| m.contains(skill_type));
                stack.push(matched);
            }
        }
    }
    stack.into_iter().any(|v| v)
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
}
