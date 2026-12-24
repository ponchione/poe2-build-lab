use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::config::WorkspacePaths;
use crate::db::IndexDb;

const TIERS_FILE: &str = "profiles/loot_tiers.toml";

/// Item value tiers from trade prices, and the drop levels the game client uses.
#[derive(Debug, Clone, Deserialize)]
pub struct LootTiers {
    pub league: String,
    pub priced_on: String,
    pub(super) client: ClientFacts,
    pub(super) items: PriceTiers,
    pub(super) unique_bases: PriceTiers,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct ClientFacts {
    pub(super) first_map_area_level: u8,
    pub(super) waystone_tiers: u8,
    pub(super) uncut_skill_gem_drop_levels: Vec<u8>,
    pub(super) uncut_support_gem_drop_levels: Vec<u8>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct PriceTiers {
    pub(super) top: BTreeSet<String>,
    pub(super) high: BTreeSet<String>,
    #[serde(default)]
    pub(super) mid: BTreeSet<String>,
}

impl LootTiers {
    pub fn load_from_workspace(paths: &WorkspacePaths) -> Result<Self> {
        let path = paths.root.join(TIERS_FILE);
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("invalid {}", path.display()))
    }
}

#[derive(Debug, Clone)]
pub(super) struct DbBaseRow {
    pub(super) name: String,
    pub(super) item_type: String,
    pub(super) sub_type: Option<String>,
    req_level: u8,
    /// Not a drop: hidden in PoB2, or an event trophy the game tags `not_for_sale`.
    excluded: bool,
}

const CRAFTED_PREFIXES: [&str; 2] = ["Runeforged ", "Runemastered "];

pub(super) struct DbFilterCatalog {
    bases: Vec<DbBaseRow>,
    by_name_lower: HashMap<String, usize>,
    unique_to_base: HashMap<String, String>,
}

impl DbFilterCatalog {
    pub(super) fn load(db: &IndexDb) -> Result<Self> {
        let mut catalog = Self {
            bases: Vec::new(),
            by_name_lower: HashMap::new(),
            unique_to_base: HashMap::new(),
        };
        let mut stmt = db.connection().prepare(
            "SELECT kind, \
                    COALESCE(json_extract(json, '$.name'), ''), \
                    COALESCE(json_extract(json, '$.type'), ''), \
                    json_extract(json, '$.sub_type'), \
                    COALESCE(json_extract(json, '$.req.level'), 1), \
                    COALESCE(json_extract(json, '$.hidden'), 0), \
                    json_extract(json, '$.base_name'), \
                    COALESCE(json_extract(json, '$.tags'), '') LIKE '%not_for_sale%' \
             FROM entities WHERE kind IN ('base', 'unique')",
        )?;
        let mut trophies = BTreeSet::new();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(1)?;
            let key = name.trim().to_ascii_lowercase();
            if row.get::<_, String>(0)? == "base" {
                catalog.by_name_lower.insert(key, catalog.bases.len());
                if row.get(7)? {
                    trophies.insert(name.clone());
                }
                catalog.bases.push(DbBaseRow {
                    name,
                    item_type: row.get(2)?,
                    sub_type: row.get(3)?,
                    req_level: row.get(4)?,
                    excluded: row.get(5)?,
                });
            } else if let Some(base) = row.get::<_, Option<String>>(6)? {
                catalog.unique_to_base.insert(key, base);
            }
        }
        for base in &mut catalog.bases {
            base.excluded |= trophies.contains(&base.name)
                || CRAFTED_PREFIXES.iter().any(|p| base.name.starts_with(p));
        }
        Ok(catalog)
    }

    pub(super) fn base(&self, name: &str) -> Option<&DbBaseRow> {
        let idx = self.by_name_lower.get(&name.trim().to_ascii_lowercase())?;
        self.bases.get(*idx)
    }

    /// The base a unique drops on, from its own base line or its name.
    pub(super) fn unique_drop_base(&self, base: Option<&str>, title: Option<&str>) -> Option<&str> {
        let named = title.and_then(|t| self.unique_to_base.get(&t.trim().to_ascii_lowercase()));
        let found = base
            .filter(|b| !b.trim().is_empty())
            .or(named.map(String::as_str))?;
        let plain = CRAFTED_PREFIXES
            .iter()
            .find_map(|prefix| found.trim().strip_prefix(prefix));
        self.base(plain.unwrap_or(found)).map(|b| b.name.as_str())
    }

    /// Droppable bases of one kind, grouped by the level where `better_bases` higher tiers of the
    /// same kind can be worn. `None` holds the bases that never fall that far behind, which include
    /// every base from `endgame_level` up.
    pub(super) fn by_outgrown_level(
        &self,
        item_type: &str,
        sub_type: Option<&str>,
        better_bases: usize,
        endgame_level: u8,
    ) -> BTreeMap<Option<u8>, BTreeSet<&str>> {
        let kind: Vec<&DbBaseRow> = self
            .bases
            .iter()
            .filter(|b| {
                !b.excluded && b.item_type == item_type && b.sub_type.as_deref() == sub_type
            })
            .collect();
        let levels: Vec<u8> = kind
            .iter()
            .map(|b| b.req_level)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut out: BTreeMap<Option<u8>, BTreeSet<&str>> = BTreeMap::new();
        for base in kind {
            let rank = levels.partition_point(|&l| l < base.req_level);
            let outgrown = levels
                .get(rank + better_bases)
                .filter(|_| base.req_level < endgame_level);
            out.entry(outgrown.copied()).or_default().insert(&base.name);
        }
        out
    }
}

/// The item class the game client uses in filters for a PoB2 base type.
pub(super) fn filter_class(item_type: &str, sub_type: Option<&str>) -> Option<&'static str> {
    Some(match item_type {
        "Amulet" => "Amulets",
        "Belt" => "Belts",
        "Body Armour" => "Body Armours",
        "Boots" => "Boots",
        "Bow" => "Bows",
        "Charm" => "Charms",
        "Claw" => "Claws",
        "Crossbow" => "Crossbows",
        "Dagger" => "Daggers",
        "Flail" => "Flails",
        "Flask" if sub_type == Some("Life") => "Life Flasks",
        "Flask" => "Mana Flasks",
        "Focus" => "Foci",
        "Gloves" => "Gloves",
        "Helmet" => "Helmets",
        "One Hand Axe" => "One Hand Axes",
        "One Hand Mace" => "One Hand Maces",
        "One Hand Sword" => "One Hand Swords",
        "Quiver" => "Quivers",
        "Ring" => "Rings",
        "Sceptre" => "Sceptres",
        "Shield" => match sub_type {
            Some("Evasion") => "Bucklers",
            Some("Armour/Evasion") => "Targes",
            Some("Armour/Energy Shield") => "Crest Shields",
            _ => "Tower Shields",
        },
        "Spear" => "Spears",
        "Staff" if sub_type == Some("Warstaff") => "Quarterstaves",
        "Staff" => "Staves",
        "Talisman" => "Talismans",
        "Trap" => "Traps",
        "Two Hand Axe" => "Two Hand Axes",
        "Two Hand Mace" => "Two Hand Maces",
        "Two Hand Sword" => "Two Hand Swords",
        "Wand" => "Wands",
        _ => return None,
    })
}
