use std::collections::{HashMap, HashSet};

use crate::ingest::fold_diacritics_lower;

#[derive(Debug, Clone)]
pub struct PassiveDbRecord {
    pub string_id: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct GemDbRecord {
    pub id: String,
    pub name: String,
    pub is_support: bool,
    pub is_meta: bool,
}

#[derive(Debug, Clone)]
pub struct InventorySlotMapping {
    pub inventory_id: String,
    pub slot_x: u32,
}

/// Pre-loaded lookup tables from `data/poe2.db` used by milestone staging and `.build` export.
#[derive(Debug, Clone)]
pub struct ExportIndex {
    pub passives: HashMap<u32, PassiveDbRecord>,
    pub ascendancies: HashMap<String, String>,
    pub gems_by_id: HashMap<String, GemDbRecord>,
    pub pob_id_to_game_id: HashMap<String, String>,
    pub inventory_slots: HashMap<String, InventorySlotMapping>,
    pub inventory_slots_lower: HashMap<String, InventorySlotMapping>,
    pub bases_lower: HashSet<String>,
    pub magic_bases_lower: HashSet<String>,
    pub renamed_bases_lower: HashMap<String, String>,
    pub uniques_lower: HashSet<String>,
}

impl ExportIndex {
    /// Resolve a gem by its canonical GGG `gameId` or fallback PoB2 table `pob_id`.
    pub fn resolve_gem(&self, id: &str) -> Option<&GemDbRecord> {
        self.gems_by_id.get(id).or_else(|| {
            self.pob_id_to_game_id
                .get(id)
                .and_then(|c| self.gems_by_id.get(c))
        })
    }

    /// Resolve a PoB2 slot name (e.g. `"Weapon 1"`, `"Charm 2"`) to its GGG `.build` mapping.
    pub fn resolve_inventory_slot(&self, slot_name: &str) -> Option<&InventorySlotMapping> {
        let trimmed = slot_name.trim();
        self.inventory_slots.get(trimmed).or_else(|| {
            self.inventory_slots_lower
                .get(&trimmed.to_ascii_lowercase())
        })
    }

    fn lookup_base_exact(&self, key: &str) -> Option<&str> {
        if let Some(exact) = self.bases_lower.get(key) {
            return Some(exact.as_str());
        }
        if let Some(renamed) = self.renamed_bases_lower.get(key) {
            return self.bases_lower.get(renamed).map(String::as_str);
        }
        None
    }

    /// Resolve a Magic item's full name to its underlying PoE 2 base name via longest word-bounded match.
    pub fn resolve_magic_base(&self, magic_name: &str) -> Option<&str> {
        let trimmed = magic_name.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        let stripped = lower.strip_prefix("superior ").unwrap_or(&lower);
        let search_set = if self.magic_bases_lower.is_empty() {
            &self.bases_lower
        } else {
            &self.magic_bases_lower
        };
        if let Some(exact) = search_set.get(stripped).map(String::as_str).or_else(|| {
            self.renamed_bases_lower
                .get(stripped)
                .and_then(|r| search_set.get(r).map(String::as_str))
        }) {
            return Some(exact);
        }
        let mut spans: Vec<(usize, usize)> = Vec::with_capacity(12);
        let mut cur_start: Option<usize> = None;
        for (idx, ch) in stripped.char_indices() {
            if is_base_word_boundary(ch) {
                if let Some(start) = cur_start.take() {
                    spans.push((start, idx));
                }
            } else if cur_start.is_none() {
                cur_start = Some(idx);
            }
        }
        if let Some(start) = cur_start {
            spans.push((start, stripped.len()));
        }
        let mut best: Option<(usize, &str)> = None;
        for i in 0..spans.len() {
            let start = spans[i].0;
            for j in (i..spans.len()).rev() {
                let end = spans[j].1;
                let cand = &stripped[start..end];
                if best.is_some_and(|(best_len, _)| cand.len() < best_len) {
                    break;
                }
                let matched = search_set.get(cand).map(String::as_str).or_else(|| {
                    self.renamed_bases_lower
                        .get(cand)
                        .and_then(|r| search_set.get(r).map(String::as_str))
                });
                if let Some(found) = matched {
                    if best.is_none_or(|(best_len, best_found)| {
                        cand.len() > best_len || (cand.len() == best_len && found < best_found)
                    }) {
                        best = Some((cand.len(), found));
                    }
                    break;
                }
            }
        }
        best.map(|(_, found)| found)
    }

    /// Resolve an item's base name taking rarity, `"Superior "` prefix, and pre-1.0 renames into account.
    pub fn resolve_base(&self, rarity: &str, base_name: &str) -> Option<&str> {
        let trimmed = base_name.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(exact) = self.lookup_base_exact(&lower) {
            return Some(exact);
        }
        if let Some(no_paren) = strip_trailing_paren(&lower)
            && let Some(exact) = self.lookup_base_exact(no_paren)
        {
            return Some(exact);
        }
        if rarity.eq_ignore_ascii_case("NORMAL") || rarity.eq_ignore_ascii_case("MAGIC") {
            let no_sup = lower.strip_prefix("superior ").unwrap_or(&lower);
            if let Some(exact) = self.lookup_base_exact(no_sup) {
                return Some(exact);
            }
            if let Some(no_paren) = strip_trailing_paren(no_sup)
                && let Some(exact) = self.lookup_base_exact(no_paren)
            {
                return Some(exact);
            }
        }
        if rarity.eq_ignore_ascii_case("MAGIC") {
            return self.resolve_magic_base(trimmed);
        }
        None
    }

    pub fn has_unique(&self, unique_name: &str) -> bool {
        let trimmed = unique_name.trim();
        self.uniques_lower.contains(&trimmed.to_ascii_lowercase())
            || self.uniques_lower.contains(&fold_diacritics_lower(trimmed))
    }
}

fn strip_trailing_paren(s: &str) -> Option<&str> {
    let trimmed = s.trim_end();
    if !trimmed.ends_with(')') {
        return None;
    }
    let open = trimmed.rfind(" (")?;
    Some(trimmed[..open].trim_end())
}

fn is_base_word_boundary(c: char) -> bool {
    !c.is_alphanumeric() && c != '-' && c != '\'' && c != '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_magic_base_enforces_word_boundaries_and_longest_match() {
        let bases = [
            "ring",
            "ruby ring",
            "iron ring",
            "amber amulet",
            "quarterstaff",
            "long quarterstaff",
            "sun-scorched staff",
        ];
        let bases_lower: HashSet<String> = bases.iter().map(|s| (*s).to_string()).collect();
        let idx = ExportIndex {
            passives: HashMap::new(),
            ascendancies: HashMap::new(),
            gems_by_id: HashMap::new(),
            pob_id_to_game_id: HashMap::new(),
            inventory_slots: HashMap::new(),
            inventory_slots_lower: HashMap::new(),
            magic_bases_lower: bases_lower.clone(),
            bases_lower,
            renamed_bases_lower: HashMap::new(),
            uniques_lower: HashSet::new(),
        };
        assert_eq!(
            idx.resolve_magic_base("Superior Flaming Ruby Ring of the Fox"),
            Some("ruby ring")
        );
        assert_eq!(
            idx.resolve_magic_base("Heavy Long Quarterstaff of Fury"),
            Some("long quarterstaff")
        );
        assert_eq!(
            idx.resolve_magic_base("Brimstone Sun-Scorched Staff of Flame"),
            Some("sun-scorched staff")
        );
        assert_eq!(idx.resolve_magic_base("Bringing Darkness"), None);
        assert_eq!(idx.resolve_magic_base("Iron-Ring of Might"), None);
        assert_eq!(
            idx.resolve_base("MAGIC", "Superior Flaming Ruby Ring (Tier 2)"),
            Some("ruby ring")
        );
    }

    #[test]
    fn resolve_magic_base_filters_renamed_bases_and_compares_candidate_length() {
        let bases_lower: HashSet<String> = [
            "plumed cap",
            "long iron helm",
            "prospero's coin",
            "very long target name",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let magic_bases_lower: HashSet<String> =
            ["plumed cap", "long iron helm", "very long target name"]
                .into_iter()
                .map(str::to_string)
                .collect();
        let renamed_bases_lower: HashMap<String, String> = [
            ("armoured cap", "plumed cap"),
            ("old coin", "prospero's coin"),
            ("short", "very long target name"),
            ("tiny", "nonexistent base"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let idx = ExportIndex {
            passives: HashMap::new(),
            ascendancies: HashMap::new(),
            gems_by_id: HashMap::new(),
            pob_id_to_game_id: HashMap::new(),
            inventory_slots: HashMap::new(),
            inventory_slots_lower: HashMap::new(),
            bases_lower,
            magic_bases_lower,
            renamed_bases_lower,
            uniques_lower: HashSet::new(),
        };
        assert_eq!(
            idx.resolve_magic_base("Flaming Armoured Cap of Thorns"),
            Some("plumed cap")
        );
        assert_eq!(idx.resolve_magic_base("Flaming Old Coin of Luck"), None);
        assert_eq!(idx.resolve_magic_base("Old Coin"), None);
        assert_eq!(idx.resolve_magic_base("Flaming Tiny of Luck"), None);
        assert_eq!(
            idx.resolve_magic_base("Short Long Iron Helm of Might"),
            Some("long iron helm")
        );
        assert_eq!(idx.resolve_base("NORMAL", "Tiny"), None);
        assert_eq!(
            idx.resolve_base("NORMAL", "Armoured Cap"),
            Some("plumed cap")
        );
    }
}
