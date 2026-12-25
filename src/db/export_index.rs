use std::cmp::Reverse;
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
        self.inventory_slots_lower
            .get(&slot_name.trim().to_ascii_lowercase())
    }

    fn lookup_base<'a>(&self, bases: &'a HashSet<String>, key: &str) -> Option<&'a str> {
        bases
            .get(key)
            .or_else(|| bases.get(self.renamed_bases_lower.get(key)?))
            .map(String::as_str)
    }

    fn lookup_base_or_without_paren(&self, key: &str) -> Option<&str> {
        self.lookup_base(&self.bases_lower, key)
            .or_else(|| self.lookup_base(&self.bases_lower, strip_trailing_paren(key)?))
    }

    /// Resolve a Magic item's full name to its underlying PoE 2 base name via longest word-bounded match.
    pub fn resolve_magic_base(&self, magic_name: &str) -> Option<&str> {
        let lower = magic_name.trim().to_ascii_lowercase();
        let stripped = lower.strip_prefix("superior ").unwrap_or(&lower);
        if let Some(exact) = self.lookup_base(&self.magic_bases_lower, stripped) {
            return Some(exact);
        }
        let mut words: Vec<(usize, usize)> = Vec::with_capacity(12);
        let mut offset = 0;
        for piece in stripped.split_inclusive(is_base_word_boundary) {
            let word = piece.trim_end_matches(is_base_word_boundary);
            if !word.is_empty() {
                words.push((offset, offset + word.len()));
            }
            offset += piece.len();
        }
        let longest_from = |(first, &(start, _)): (usize, &(usize, usize))| {
            words[first..].iter().rev().find_map(|&(_, end)| {
                let found = self.lookup_base(&self.magic_bases_lower, &stripped[start..end])?;
                Some((end - start, found))
            })
        };
        words
            .iter()
            .enumerate()
            .filter_map(longest_from)
            .max_by_key(|&(len, found)| (len, Reverse(found)))
            .map(|(_, found)| found)
    }

    /// Resolve an item's base name taking rarity, `"Superior "` prefix, and pre-1.0 renames into account.
    pub fn resolve_base(&self, rarity: &str, base_name: &str) -> Option<&str> {
        let is_magic = rarity.eq_ignore_ascii_case("MAGIC");
        let lower = base_name.trim().to_ascii_lowercase();
        let mut found = self.lookup_base_or_without_paren(&lower);
        if found.is_none() && (is_magic || rarity.eq_ignore_ascii_case("NORMAL")) {
            found = lower
                .strip_prefix("superior ")
                .and_then(|name| self.lookup_base_or_without_paren(name));
        }
        if found.is_none() && is_magic {
            found = self.resolve_magic_base(&lower);
        }
        found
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
