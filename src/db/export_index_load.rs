use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Context, Result};
use rusqlite::{OptionalExtension, params_from_iter};
use serde::Deserialize;

use crate::ingest::fold_diacritics_lower;

use super::export_index::{ExportIndex, GemDbRecord, InventorySlotMapping, PassiveDbRecord};
use super::{ENTITY_FLAG_META_GEM, ENTITY_FLAG_PROSPEROS_COIN_BASE, IndexDb};

#[derive(Deserialize)]
struct LeanInventorySlot<'a> {
    #[serde(default, borrow)]
    id: Option<Cow<'a, str>>,
    #[serde(default)]
    slot_x: Option<u64>,
}

struct CommonExportTables {
    ascendancies: HashMap<String, String>,
    inventory_slots: HashMap<String, InventorySlotMapping>,
    inventory_slots_lower: HashMap<String, InventorySlotMapping>,
    renamed_bases_lower: HashMap<String, String>,
}

fn load_common_tables(db: &IndexDb) -> Result<CommonExportTables> {
    let conn = db.connection();
    let mut ascendancies = HashMap::with_capacity(48);
    {
        let mut stmt =
            conn.prepare_cached("SELECT id, name FROM entities WHERE kind = 'ascendancy'")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (id, name) = row?;
            ascendancies.insert(id, name);
        }
    }
    let mut inventory_slots = HashMap::with_capacity(32);
    let mut inventory_slots_lower = HashMap::with_capacity(32);
    {
        let mut stmt =
            conn.prepare_cached("SELECT id, json FROM entities WHERE kind = 'inventory_slot'")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (slot_name, json_str) = row?;
            let slot: LeanInventorySlot<'_> = serde_json::from_str(&json_str)
                .with_context(|| format!("invalid JSON for inventory_slot:{slot_name}"))?;
            let inventory_id = slot.id.map(Cow::into_owned).unwrap_or_default();
            if !inventory_id.is_empty() {
                let mapping = InventorySlotMapping {
                    inventory_id,
                    slot_x: slot.slot_x.unwrap_or(0) as u32,
                };
                inventory_slots_lower.insert(slot_name.to_ascii_lowercase(), mapping.clone());
                inventory_slots.insert(slot_name, mapping);
            }
        }
    }
    let mut renamed_bases_lower = HashMap::new();
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'renamed_bases_json'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(json_str) = raw
        && let Ok(map) = serde_json::from_str::<BTreeMap<String, String>>(&json_str)
    {
        for (old_name, new_name) in map {
            renamed_bases_lower.insert(
                old_name.trim().to_ascii_lowercase(),
                new_name.trim().to_ascii_lowercase(),
            );
        }
    }
    Ok(CommonExportTables {
        ascendancies,
        inventory_slots,
        inventory_slots_lower,
        renamed_bases_lower,
    })
}

fn push_gem_row(
    gems_by_id: &mut HashMap<String, GemDbRecord>,
    pob_id_to_game_id: &mut HashMap<String, String>,
    kind: String,
    id: String,
    name: String,
    pob_id: String,
    flags: i64,
) {
    let is_support = kind == "support";
    let is_meta = (flags & ENTITY_FLAG_META_GEM) != 0;
    if !pob_id.is_empty() && pob_id != id {
        pob_id_to_game_id.insert(pob_id, id.clone());
    }
    gems_by_id.insert(
        id.clone(),
        GemDbRecord {
            id,
            name,
            is_support,
            is_meta,
        },
    );
}

fn insert_unique_key(set: &mut HashSet<String>, raw: &str) {
    let lower = raw.to_ascii_lowercase();
    let folded = fold_diacritics_lower(raw);
    if folded != lower {
        set.insert(folded);
    }
    set.insert(lower);
}

impl ExportIndex {
    /// Load all entity lookup tables required for staging and `.build` export from `data/poe2.db`.
    pub fn load(db: &IndexDb) -> Result<Self> {
        let conn = db.connection();
        let CommonExportTables {
            ascendancies,
            inventory_slots,
            inventory_slots_lower,
            renamed_bases_lower,
        } = load_common_tables(db)?;

        let mut passives = HashMap::with_capacity(5600);
        {
            let mut stmt = conn.prepare_cached(
                "SELECT id, name, pob_id FROM entities WHERE kind = 'passive' AND scope = ''",
            )?;
            for row in stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })? {
                let (id_str, name, string_id) = row?;
                if let Ok(skill_id) = id_str.parse::<u32>()
                    && !string_id.is_empty()
                {
                    passives.insert(skill_id, PassiveDbRecord { string_id, name });
                }
            }
        }

        let mut gems_by_id = HashMap::with_capacity(1400);
        let mut pob_id_to_game_id = HashMap::with_capacity(1400);
        {
            let mut stmt = conn.prepare_cached(
                "SELECT kind, id, name, pob_id, flags FROM entities WHERE kind IN ('gem', 'support')",
            )?;
            for row in stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })? {
                let (kind, id, name, pob_id, flags) = row?;
                push_gem_row(
                    &mut gems_by_id,
                    &mut pob_id_to_game_id,
                    kind,
                    id,
                    name,
                    pob_id,
                    flags,
                );
            }
        }

        let mut bases_lower = HashSet::with_capacity(4096);
        let mut magic_bases_lower = HashSet::with_capacity(4096);
        {
            let mut stmt =
                conn.prepare_cached("SELECT id, name, flags FROM entities WHERE kind = 'base'")?;
            for row in stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })? {
                let (id, name, flags) = row?;
                let is_coin = (flags & ENTITY_FLAG_PROSPEROS_COIN_BASE) != 0;
                let id_lower = id.to_ascii_lowercase();
                let name_lower = name.trim().to_ascii_lowercase();
                if !is_coin {
                    magic_bases_lower.insert(id_lower.clone());
                    if !name_lower.is_empty() {
                        magic_bases_lower.insert(name_lower.clone());
                    }
                }
                bases_lower.insert(id_lower);
                if !name_lower.is_empty() {
                    bases_lower.insert(name_lower);
                }
            }
        }

        let mut uniques_lower = HashSet::with_capacity(4096);
        {
            let mut stmt = conn
                .prepare_cached("SELECT id, name, full_name FROM entities WHERE kind = 'unique'")?;
            for row in stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })? {
                let (id, name, full_name) = row?;
                insert_unique_key(&mut uniques_lower, &id);
                insert_unique_key(&mut uniques_lower, &name);
                if !full_name.is_empty() {
                    insert_unique_key(&mut uniques_lower, &full_name);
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
            magic_bases_lower,
            renamed_bases_lower,
            uniques_lower,
        })
    }

    /// Targeted single-spec lookup loader avoiding full-table scans on CLI one-shot `export`.
    pub fn load_targeted(
        db: &IndexDb,
        passive_ids: &[u32],
        gem_ids: &[&str],
        need_bases_and_uniques: bool,
    ) -> Result<Self> {
        if need_bases_and_uniques {
            return Self::load(db);
        }
        let conn = db.connection();
        let CommonExportTables {
            ascendancies,
            inventory_slots,
            inventory_slots_lower,
            renamed_bases_lower,
        } = load_common_tables(db)?;

        let mut passives = HashMap::with_capacity(passive_ids.len());
        for chunk in passive_ids.chunks(256) {
            let ph = (1..=chunk.len())
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!(
                "SELECT id, name, pob_id FROM entities WHERE kind = 'passive' AND scope = '' AND id IN ({ph})"
            );
            let bind: Vec<rusqlite::types::Value> = chunk
                .iter()
                .map(|id| rusqlite::types::Value::Text(id.to_string()))
                .collect();
            let mut stmt = conn.prepare(&sql)?;
            for row in stmt.query_map(params_from_iter(bind), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })? {
                let (id_str, name, string_id) = row?;
                if let Ok(skill_id) = id_str.parse::<u32>()
                    && !string_id.is_empty()
                {
                    passives.insert(skill_id, PassiveDbRecord { string_id, name });
                }
            }
        }

        let mut gems_by_id = HashMap::with_capacity(gem_ids.len());
        let mut pob_id_to_game_id = HashMap::with_capacity(gem_ids.len());
        for chunk in gem_ids.chunks(256) {
            let ph = (1..=chunk.len())
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!(
                "SELECT kind, id, name, pob_id, flags FROM entities WHERE kind IN ('gem', 'support') AND (id IN ({ph}) OR pob_id IN ({ph}))"
            );
            let bind: Vec<rusqlite::types::Value> = chunk
                .iter()
                .map(|s| rusqlite::types::Value::Text((*s).to_string()))
                .collect();
            let mut stmt = conn.prepare(&sql)?;
            for row in stmt.query_map(params_from_iter(bind), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })? {
                let (kind, id, name, pob_id, flags) = row?;
                push_gem_row(
                    &mut gems_by_id,
                    &mut pob_id_to_game_id,
                    kind,
                    id,
                    name,
                    pob_id,
                    flags,
                );
            }
        }

        Ok(Self {
            passives,
            ascendancies,
            gems_by_id,
            pob_id_to_game_id,
            inventory_slots,
            inventory_slots_lower,
            bases_lower: HashSet::new(),
            magic_bases_lower: HashSet::new(),
            renamed_bases_lower,
            uniques_lower: HashSet::new(),
        })
    }
}
