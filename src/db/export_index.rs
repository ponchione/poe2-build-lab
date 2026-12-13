use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};

use anyhow::{Context, Result};
use serde::Deserialize;

use super::IndexDb;

#[derive(Deserialize)]
struct LeanGemMeta<'a> {
    #[serde(default)]
    is_support: Option<bool>,
    #[serde(default, borrow)]
    pob_id: Option<Cow<'a, str>>,
    #[serde(default, borrow)]
    gem_type: Option<Cow<'a, str>>,
    #[serde(default, borrow)]
    tags: Option<Vec<Option<Cow<'a, str>>>>,
    #[serde(default, borrow)]
    skill_types: Option<Vec<Option<Cow<'a, str>>>>,
    #[serde(default, borrow)]
    tag_string: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct LeanInventorySlot<'a> {
    #[serde(default, borrow)]
    id: Option<Cow<'a, str>>,
    #[serde(default)]
    slot_x: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct PassiveDbRecord {
    pub skill_id: u32,
    pub string_id: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct GemDbRecord {
    pub id: String,
    pub pob_id: Option<String>,
    pub name: String,
    pub is_support: bool,
    pub is_meta: bool,
}

#[derive(Debug, Clone)]
pub struct InventorySlotMapping {
    pub slot_name: String,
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
    pub base_names_lower: Vec<String>,
    pub uniques_lower: HashSet<String>,
}

impl ExportIndex {
    /// Load all entity lookup tables required for staging and `.build` export from `data/poe2.db`.
    pub fn load(db: &IndexDb) -> Result<Self> {
        let conn = db.connection();

        let mut passives = HashMap::with_capacity(5600);
        {
            let mut stmt = conn.prepare_cached(
                "SELECT id, name, json_extract(json, '$.id') \
                 FROM entities WHERE kind = 'passive' AND scope = ''",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?;
            for row in rows {
                let (id_str, name, string_id_opt) = row?;
                if let Ok(skill_id) = id_str.parse::<u32>()
                    && let Some(string_id) = string_id_opt.filter(|s| !s.is_empty())
                {
                    passives.insert(
                        skill_id,
                        PassiveDbRecord {
                            skill_id,
                            string_id,
                            name,
                        },
                    );
                }
            }
        }

        let mut ascendancies = HashMap::with_capacity(48);
        {
            let mut stmt =
                conn.prepare_cached("SELECT id, name FROM entities WHERE kind = 'ascendancy'")?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, name) = row?;
                ascendancies.insert(id, name);
            }
        }

        let mut gems_by_id = HashMap::with_capacity(1400);
        let mut pob_id_to_game_id = HashMap::with_capacity(1400);
        {
            let mut stmt = conn.prepare_cached(
                "SELECT kind, id, name, json FROM entities WHERE kind IN ('gem', 'support')",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?;
            for row in rows {
                let (kind, id, name, json_str) = row?;
                let meta: LeanGemMeta<'_> = serde_json::from_str(&json_str)
                    .with_context(|| format!("invalid JSON for {kind}:{id}"))?;
                let is_support = kind == "support" || meta.is_support.unwrap_or(false);
                let pob_id = meta.pob_id.as_deref().map(ToOwned::to_owned);
                let is_meta = is_meta_gem(&meta);

                if let Some(ref pid) = pob_id
                    && pid != &id
                {
                    pob_id_to_game_id.insert(pid.clone(), id.clone());
                }

                gems_by_id.insert(
                    id.clone(),
                    GemDbRecord {
                        id,
                        pob_id,
                        name,
                        is_support,
                        is_meta,
                    },
                );
            }
        }

        let mut inventory_slots = HashMap::with_capacity(32);
        let mut inventory_slots_lower = HashMap::with_capacity(32);
        {
            let mut stmt =
                conn.prepare_cached("SELECT id, json FROM entities WHERE kind = 'inventory_slot'")?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (slot_name, json_str) = row?;
                let slot: LeanInventorySlot<'_> = serde_json::from_str(&json_str)
                    .with_context(|| format!("invalid JSON for inventory_slot:{slot_name}"))?;
                let inventory_id = slot.id.map(Cow::into_owned).unwrap_or_default();
                let slot_x = slot.slot_x.unwrap_or(0) as u32;
                if !inventory_id.is_empty() {
                    let mapping = InventorySlotMapping {
                        slot_name: slot_name.clone(),
                        inventory_id,
                        slot_x,
                    };
                    inventory_slots_lower.insert(slot_name.to_ascii_lowercase(), mapping.clone());
                    inventory_slots.insert(slot_name, mapping);
                }
            }
        }

        let mut bases_lower = HashSet::with_capacity(4096);
        let mut base_names_set = BTreeSet::new();
        {
            let mut stmt =
                conn.prepare_cached("SELECT id, name FROM entities WHERE kind = 'base'")?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, name) = row?;
                bases_lower.insert(id.to_ascii_lowercase());
                let name_lower = name.trim().to_ascii_lowercase();
                if !name_lower.is_empty() {
                    bases_lower.insert(name_lower.clone());
                    base_names_set.insert(name_lower);
                }
            }
        }
        let mut base_names_lower: Vec<String> = base_names_set.into_iter().collect();
        base_names_lower.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));

        let mut uniques_lower = HashSet::with_capacity(4096);
        {
            let mut stmt = conn.prepare_cached(
                "SELECT id, name, json_extract(json, '$.full_name') \
                 FROM entities WHERE kind = 'unique'",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?;
            for row in rows {
                let (id, name, full_name) = row?;
                uniques_lower.insert(id.to_ascii_lowercase());
                uniques_lower.insert(name.to_ascii_lowercase());
                if let Some(full) = full_name {
                    uniques_lower.insert(full.to_ascii_lowercase());
                }
            }
        }

        Ok(Self {
            passives,
            ascendancies,
            gems_by_id,
            pob_id_to_game_id,
            inventory_slots,
            inventory_slots_lower,
            bases_lower,
            base_names_lower,
            uniques_lower,
        })
    }

    /// Resolve a gem by its canonical GGG `gameId` or fallback PoB2 table `pob_id`.
    pub fn resolve_gem(&self, id: &str) -> Option<&GemDbRecord> {
        if let Some(rec) = self.gems_by_id.get(id) {
            return Some(rec);
        }
        let canonical = self.pob_id_to_game_id.get(id)?;
        self.gems_by_id.get(canonical)
    }

    /// Resolve a PoB2 slot name (e.g. `"Weapon 1"`, `"Charm 2"`) to its GGG `.build` mapping.
    pub fn resolve_inventory_slot(&self, slot_name: &str) -> Option<&InventorySlotMapping> {
        let trimmed = slot_name.trim();
        self.inventory_slots.get(trimmed).or_else(|| {
            self.inventory_slots_lower
                .get(&trimmed.to_ascii_lowercase())
        })
    }

    pub fn has_base(&self, base_name: &str) -> bool {
        self.bases_lower
            .contains(&base_name.trim().to_ascii_lowercase())
    }

    /// Resolve a Magic item's full name (e.g. `"Bubbling Ultimate Life Flask of the Brewer"`)
    /// to its underlying PoE 2 base name via longest word-bounded match.
    pub fn resolve_magic_base(&self, magic_name: &str) -> Option<&str> {
        let trimmed = magic_name.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        let stripped = lower.strip_prefix("superior ").unwrap_or(&lower);
        if let Some(exact) = self.bases_lower.get(stripped) {
            return Some(exact.as_str());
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
        let mut best: Option<&str> = None;
        for i in 0..spans.len() {
            let start = spans[i].0;
            for j in (i..spans.len()).rev() {
                let end = spans[j].1;
                let cand = &stripped[start..end];
                if best.is_some_and(|b| cand.len() < b.len()) {
                    break;
                }
                if let Some(found) = self.bases_lower.get(cand) {
                    if best.is_none_or(|b| {
                        found.len() > b.len() || (found.len() == b.len() && found.as_str() < b)
                    }) {
                        best = Some(found.as_str());
                    }
                    break;
                }
            }
        }
        best
    }

    /// Resolve an item's base name taking its `rarity` into account (exact match for Rare/Unique,
    /// `"Superior "` stripping for Normal/Magic, and longest word-bounded match for Magic).
    pub fn resolve_base(&self, rarity: &str, base_name: &str) -> Option<&str> {
        let trimmed = base_name.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(exact) = self.bases_lower.get(&lower) {
            return Some(exact.as_str());
        }
        if let Some(no_paren) = strip_trailing_paren(&lower)
            && let Some(exact) = self.bases_lower.get(no_paren)
        {
            return Some(exact.as_str());
        }
        if rarity.eq_ignore_ascii_case("NORMAL") || rarity.eq_ignore_ascii_case("MAGIC") {
            let no_sup = lower.strip_prefix("superior ").unwrap_or(&lower);
            if let Some(exact) = self.bases_lower.get(no_sup) {
                return Some(exact.as_str());
            }
            if let Some(no_paren) = strip_trailing_paren(no_sup)
                && let Some(exact) = self.bases_lower.get(no_paren)
            {
                return Some(exact.as_str());
            }
        }
        if rarity.eq_ignore_ascii_case("MAGIC") {
            return self.resolve_magic_base(trimmed);
        }
        None
    }

    pub fn has_unique(&self, unique_name: &str) -> bool {
        self.uniques_lower
            .contains(&unique_name.trim().to_ascii_lowercase())
    }
}

fn is_meta_gem(meta: &LeanGemMeta<'_>) -> bool {
    if meta
        .gem_type
        .as_deref()
        .is_some_and(|gt| gt.eq_ignore_ascii_case("Meta"))
    {
        return true;
    }
    if meta.tags.as_ref().is_some_and(|arr| {
        arr.iter()
            .any(|v| v.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("meta")))
    }) {
        return true;
    }
    if meta.skill_types.as_ref().is_some_and(|arr| {
        arr.iter()
            .any(|v| v.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("Meta")))
    }) {
        return true;
    }
    if meta.tag_string.as_deref().is_some_and(|ts| {
        ts.split(',')
            .any(|part| part.trim().eq_ignore_ascii_case("meta"))
    }) {
        return true;
    }
    false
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
            bases_lower,
            base_names_lower: bases.iter().map(|s| (*s).to_string()).collect(),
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
}
