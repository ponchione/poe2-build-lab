use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::ingest::fold_diacritics_lower;

use super::export_index::{ExportIndex, GemDbRecord, InventorySlotMapping, PassiveDbRecord};
use super::{ENTITY_FLAG_META_GEM, ENTITY_FLAG_PROSPEROS_COIN_BASE, IndexDb};

#[derive(Default, Deserialize)]
#[serde(default)]
struct LeanInventorySlot {
    id: String,
    slot_x: u32,
}

impl ExportIndex {
    /// Load all entity lookup tables required for staging and `.build` export from `data/poe2.db`.
    pub fn load(db: &IndexDb) -> Result<Self> {
        let ascendancies = db
            .rows(
                "SELECT id, name FROM entities WHERE kind = 'ascendancy'",
                [],
            )?
            .into_iter()
            .collect();

        let mut inventory_slots_lower = HashMap::with_capacity(32);
        let slot_rows: Vec<(String, String)> = db.rows(
            "SELECT id, json FROM entities WHERE kind = 'inventory_slot'",
            [],
        )?;
        for (slot_name, json_str) in slot_rows {
            let slot: LeanInventorySlot = serde_json::from_str(&json_str)
                .with_context(|| format!("invalid JSON for inventory_slot:{slot_name}"))?;
            if !slot.id.is_empty() {
                let mapping = InventorySlotMapping {
                    inventory_id: slot.id,
                    slot_x: slot.slot_x,
                };
                inventory_slots_lower.insert(slot_name.to_ascii_lowercase(), mapping);
            }
        }

        let mut renamed_bases_lower = HashMap::new();
        let renamed_bases: Vec<(String,)> = db.rows(
            "SELECT value FROM meta WHERE key = 'renamed_bases_json'",
            [],
        )?;
        for (json_str,) in renamed_bases {
            let map: BTreeMap<String, String> = serde_json::from_str(&json_str).unwrap_or_default();
            for (old_name, new_name) in map {
                renamed_bases_lower.insert(
                    old_name.trim().to_ascii_lowercase(),
                    new_name.trim().to_ascii_lowercase(),
                );
            }
        }

        let mut passives = HashMap::with_capacity(5600);
        let passive_rows: Vec<(String, String, String)> = db.rows(
            "SELECT id, name, pob_id FROM entities WHERE kind = 'passive' AND scope = ''",
            [],
        )?;
        for (id_str, name, string_id) in passive_rows {
            if let Ok(skill_id) = id_str.parse()
                && !string_id.is_empty()
            {
                passives.insert(skill_id, PassiveDbRecord { string_id, name });
            }
        }

        let mut gems_by_id = HashMap::with_capacity(1400);
        let mut pob_id_to_game_id = HashMap::with_capacity(1400);
        let gem_rows: Vec<(String, String, String, String, i64)> = db.rows(
            "SELECT kind, id, name, pob_id, flags FROM entities WHERE kind IN ('gem', 'support')",
            [],
        )?;
        for (kind, id, name, pob_id, flags) in gem_rows {
            if !pob_id.is_empty() && pob_id != id {
                pob_id_to_game_id.insert(pob_id, id.clone());
            }
            gems_by_id.insert(
                id.clone(),
                GemDbRecord {
                    id,
                    name,
                    is_support: kind == "support",
                    is_meta: (flags & ENTITY_FLAG_META_GEM) != 0,
                },
            );
        }

        let mut bases_lower = HashSet::with_capacity(4096);
        let mut magic_bases_lower = HashSet::with_capacity(4096);
        let base_rows: Vec<(String, String, i64)> = db.rows(
            "SELECT id, name, flags FROM entities WHERE kind = 'base'",
            [],
        )?;
        for (id, name, flags) in base_rows {
            for key in [id.as_str(), name.trim()] {
                if key.is_empty() {
                    continue;
                }
                let lower = key.to_ascii_lowercase();
                if (flags & ENTITY_FLAG_PROSPEROS_COIN_BASE) == 0 {
                    magic_bases_lower.insert(lower.clone());
                }
                bases_lower.insert(lower);
            }
        }

        let mut uniques_lower = HashSet::with_capacity(4096);
        let unique_rows: Vec<(String, String, String)> = db.rows(
            "SELECT id, name, full_name FROM entities WHERE kind = 'unique'",
            [],
        )?;
        for (id, name, full_name) in unique_rows {
            for key in [id, name, full_name] {
                if !key.is_empty() {
                    uniques_lower.insert(fold_diacritics_lower(&key));
                    uniques_lower.insert(key.to_ascii_lowercase());
                }
            }
        }

        Ok(Self {
            passives,
            ascendancies,
            gems_by_id,
            pob_id_to_game_id,
            inventory_slots_lower,
            bases_lower,
            magic_bases_lower,
            renamed_bases_lower,
            uniques_lower,
        })
    }
}
