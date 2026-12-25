use std::collections::BTreeMap;

use super::BuildSpecError;

pub(crate) fn sorted_dedup(mut ids: Vec<u32>) -> Vec<u32> {
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn first_common_sorted(a: &[u32], b: &[u32]) -> Option<u32> {
    a.iter().copied().find(|id| b.binary_search(id).is_ok())
}

pub(crate) fn check_disjoint_sets(sets: [&[u32]; 4]) -> Result<(), BuildSpecError> {
    for (set_a, a) in (0u8..).zip(sets) {
        for (set_b, b) in (0u8..).zip(sets).skip(usize::from(set_a) + 1) {
            if let Some(node_id) = first_common_sorted(a, b) {
                return Err(BuildSpecError::ConflictingNodeWeaponSet {
                    node_id,
                    set_a,
                    set_b,
                });
            }
        }
    }
    Ok(())
}

pub(crate) fn check_disjoint_attributes(
    str_nodes: &[u32],
    dex_nodes: &[u32],
    int_nodes: &[u32],
) -> Result<(), BuildSpecError> {
    for (a, attr_a, b, attr_b) in [
        (str_nodes, "str", dex_nodes, "dex"),
        (str_nodes, "str", int_nodes, "int"),
        (dex_nodes, "dex", int_nodes, "int"),
    ] {
        if let Some(node_id) = first_common_sorted(a, b) {
            return Err(BuildSpecError::ConflictingAttributeOverride {
                node_id,
                attr_a,
                attr_b,
            });
        }
    }
    Ok(())
}

pub(crate) fn join_ids(ids: &[u32]) -> String {
    ids.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
}

pub(crate) fn format_mastery_effects(map: &BTreeMap<u32, u32>) -> String {
    map.iter()
        .map(|(mastery, effect)| format!("{{{mastery},{effect}}}"))
        .collect::<Vec<_>>()
        .join(",")
}

pub(crate) fn format_number_for_pob(f: f64) -> String {
    if f.is_finite() && f.fract() == 0.0 && f >= (i64::MIN as f64) && f <= (i64::MAX as f64) {
        (f as i64).to_string()
    } else {
        f.to_string()
    }
}

/// Trims every line of an item's text and drops the blank ones.
pub(crate) fn normalize_item_raw(raw: &str) -> String {
    raw.split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn normalize_custom_mod_text(raw: &str) -> String {
    raw.trim().replace("\r\n", "\n")
}

pub(crate) fn parse_u32_csv(csv: &str) -> Vec<u32> {
    csv.split(|c: char| !c.is_ascii_digit())
        .filter_map(|s| s.parse::<u32>().ok())
        .collect()
}

/// Parses PoB2's `{mastery,effect},{mastery,effect}` list, skipping malformed pairs.
pub(crate) fn parse_mastery_effects(raw: &str) -> BTreeMap<u32, u32> {
    let Some((closed, _)) = raw.rsplit_once('}') else {
        return BTreeMap::new();
    };
    closed
        .split('}')
        .filter_map(|chunk| {
            let (mastery, effect) = chunk.split_once('{')?.1.split_once(',')?;
            Some((mastery.trim().parse().ok()?, effect.trim().parse().ok()?))
        })
        .collect()
}
