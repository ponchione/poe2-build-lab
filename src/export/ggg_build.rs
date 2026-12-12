use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::buildspec::{BuildSpec, GemSpec, ItemSpec, lookup_ascendancy, lookup_class};
use crate::db::IndexDb;
use crate::guardrails::types::parse_charm_slot_index;
use crate::tree::PassiveGraph;

// ---------------------------------------------------------------------------
// Strict GGG `.build` v1 Schema (`docs/SPEC.md` §2.6)
//
// Every struct uses `#[serde(deny_unknown_fields)]` and omits `None` optionals
// so serialized JSON matches GGG's BuildPlanner v1 specification with zero
// unknown fields and deserialization strictly validates external `.build` files.
// ---------------------------------------------------------------------------

/// Top-level GGG PoE 2 `.build` v1 JSON document (§2.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Build {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passives: Option<Vec<BuildPassiveEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<BuildSkillEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory_slots: Option<Vec<BuildInventorySlot>>,
}

/// Passive entry in `.build` `passives`: either a bare string ID or a full [`BuildPassive`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BuildPassiveEntry {
    Id(String),
    Object(BuildPassive),
}

impl BuildPassiveEntry {
    pub fn id(&self) -> &str {
        match self {
            Self::Id(id) => id,
            Self::Object(obj) => &obj.id,
        }
    }

    pub fn weapon_set(&self) -> u8 {
        match self {
            Self::Id(_) => 0,
            Self::Object(obj) => obj.weapon_set.unwrap_or(0),
        }
    }

    pub fn additional_text(&self) -> Option<&str> {
        match self {
            Self::Id(_) => None,
            Self::Object(obj) => obj.additional_text.as_deref(),
        }
    }

    pub fn level_interval(&self) -> Option<[u8; 2]> {
        match self {
            Self::Id(_) => None,
            Self::Object(obj) => obj.level_interval,
        }
    }

    pub fn as_object(&self) -> Option<&BuildPassive> {
        match self {
            Self::Id(_) => None,
            Self::Object(obj) => Some(obj),
        }
    }
}

/// Structured passive allocation entry (`BuildPassive`, §2.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildPassive {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_interval: Option<[u8; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_set: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_text: Option<String>,
}

/// Skill entry in `.build` `skills`: either a bare gem `gameId` or a full [`BuildSkill`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BuildSkillEntry {
    Id(String),
    Object(BuildSkill),
}

impl BuildSkillEntry {
    pub fn id(&self) -> &str {
        match self {
            Self::Id(id) => id,
            Self::Object(obj) => &obj.id,
        }
    }

    pub fn support_ids(&self) -> Vec<&str> {
        match self {
            Self::Id(_) => Vec::new(),
            Self::Object(obj) => obj
                .support_skills
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(BuildSupportEntry::id)
                .collect(),
        }
    }

    pub fn as_object(&self) -> Option<&BuildSkill> {
        match self {
            Self::Id(_) => None,
            Self::Object(obj) => Some(obj),
        }
    }
}

/// Structured active skill entry (`BuildSkill`, §2.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildSkill {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_interval: Option<[u8; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support_skills: Option<Vec<BuildSupportEntry>>,
}

/// Support gem entry in `BuildSkill.support_skills`: either a bare `gameId` or [`BuildSupport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BuildSupportEntry {
    Id(String),
    Object(BuildSupport),
}

impl BuildSupportEntry {
    pub fn id(&self) -> &str {
        match self {
            Self::Id(id) => id,
            Self::Object(obj) => &obj.id,
        }
    }

    pub fn additional_text(&self) -> Option<&str> {
        match self {
            Self::Id(_) => None,
            Self::Object(obj) => obj.additional_text.as_deref(),
        }
    }
}

/// Structured support gem entry (`BuildSupport`, §2.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildSupport {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_interval: Option<[u8; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_text: Option<String>,
}

/// Inventory slot hint entry (`BuildInventorySlot`, §2.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildInventorySlot {
    pub inventory_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_x: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_y: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_interval: Option<[u8; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unique_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_text: Option<String>,
}

/// Strictly parses and validates a GGG `.build` v1 JSON document against §2.6 constraints.
pub fn validate_ggg_build_json(raw_json: &str) -> Result<Build> {
    let parsed: Build = serde_json::from_str(raw_json)
        .context("failed strict GGG .build v1 schema deserialization")?;
    validate_ggg_build(&parsed)?;
    Ok(parsed)
}

/// Validates domain invariants on a [`Build`] document per §2.6:
/// - non-empty `name`
/// - `weapon_set` strictly within `0..=2`
/// - `level_interval` `[lo, hi]` with `lo <= hi <= 100`
/// - non-empty IDs for every passive, skill, support, and inventory slot.
pub fn validate_ggg_build(build: &Build) -> Result<()> {
    if build.name.trim().is_empty() {
        bail!("GGG .build `name` must not be empty");
    }

    if let Some(passives) = &build.passives {
        for (idx, entry) in passives.iter().enumerate() {
            if entry.id().trim().is_empty() {
                bail!("passives[{idx}] has an empty `id`");
            }
            if let Some(obj) = entry.as_object() {
                if let Some(ws) = obj.weapon_set
                    && ws > 2
                {
                    bail!(
                        "passives[{idx}] (`{}`) has weapon_set={ws}, outside GGG .build v1 range 0..=2",
                        obj.id
                    );
                }
                if let Some([lo, hi]) = obj.level_interval
                    && (lo > hi || hi > 100)
                {
                    bail!(
                        "passives[{idx}] (`{}`) has invalid level_interval [{lo}, {hi}]",
                        obj.id
                    );
                }
            }
        }
    }

    if let Some(skills) = &build.skills {
        for (idx, entry) in skills.iter().enumerate() {
            if entry.id().trim().is_empty() {
                bail!("skills[{idx}] has an empty `id`");
            }
            if let Some(obj) = entry.as_object() {
                if let Some([lo, hi]) = obj.level_interval
                    && (lo > hi || hi > 100)
                {
                    bail!(
                        "skills[{idx}] (`{}`) has invalid level_interval [{lo}, {hi}]",
                        obj.id
                    );
                }
                if let Some(supports) = &obj.support_skills {
                    for (sidx, sup) in supports.iter().enumerate() {
                        if sup.id().trim().is_empty() {
                            bail!("skills[{idx}].support_skills[{sidx}] has an empty `id`");
                        }
                        if let BuildSupportEntry::Object(sobj) = sup
                            && let Some([lo, hi]) = sobj.level_interval
                            && (lo > hi || hi > 100)
                        {
                            bail!(
                                "skills[{idx}].support_skills[{sidx}] (`{}`) has invalid level_interval [{lo}, {hi}]",
                                sobj.id
                            );
                        }
                    }
                }
            }
        }
    }

    if let Some(slots) = &build.inventory_slots {
        for (idx, slot) in slots.iter().enumerate() {
            if slot.inventory_id.trim().is_empty() {
                bail!("inventory_slots[{idx}] has an empty `inventory_id`");
            }
            if let Some([lo, hi]) = slot.level_interval
                && (lo > hi || hi > 100)
            {
                bail!(
                    "inventory_slots[{idx}] (`{}`) has invalid level_interval [{lo}, {hi}]",
                    slot.inventory_id
                );
            }
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Structured Export Warnings (§6.7 — never silently drop unsupported items)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExportWarningCode {
    MetaGemUnsupported,
    WeaponSet3Passive,
    CharmBeyondMappedSlots,
    UnknownPassiveId,
    UnknownAscendancyId,
    UnknownGemId,
    UnknownInventorySlot,
    UnknownItemBase,
    UnknownUniqueItem,
    UnknownVariantEffect,
    UnknownJewelItem,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportWarning {
    pub code: ExportWarningCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_name: Option<String>,
    /// True when the item/node/gem was omitted from the `.build` file to keep it valid under §2.6.
    pub dropped: bool,
    pub message: String,
}

// ---------------------------------------------------------------------------
// Index Cache Loaded from `data/poe2.db`
// ---------------------------------------------------------------------------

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

/// Pre-loaded lookup tables from `data/poe2.db` used by the `.build` serializer and stager.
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
    /// Load all entity lookup tables required for `.build` export from `data/poe2.db`.
    pub fn load(db: &IndexDb) -> Result<Self> {
        let conn = db.connection();

        // 1. Base passives (`scope = ''`) — `json.id` is the authoritative base string ID from `data.json`.
        let mut passives = HashMap::new();
        {
            let mut stmt = conn.prepare(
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

        // 2. Named ascendancies.
        let mut ascendancies = HashMap::new();
        {
            let mut stmt = conn.prepare("SELECT id, name FROM entities WHERE kind = 'ascendancy'")?;
            let rows = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (id, name) = row?;
                ascendancies.insert(id, name);
            }
        }

        // 3. Gems & supports (with Meta detection and `pob_id -> gameId` alias table).
        let mut gems_by_id = HashMap::new();
        let mut pob_id_to_game_id = HashMap::new();
        {
            let mut stmt = conn.prepare(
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
                let val: JsonValue = serde_json::from_str(&json_str)
                    .with_context(|| format!("invalid JSON for {kind}:{id}"))?;
                let is_support = kind == "support"
                    || val
                        .get("is_support")
                        .and_then(JsonValue::as_bool)
                        .unwrap_or(false);
                let pob_id = val
                    .get("pob_id")
                    .and_then(JsonValue::as_str)
                    .map(ToOwned::to_owned);
                let is_meta = is_meta_gem_json(&val);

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

        // 4. Inventory slots from `Data/InventorySlots.lua`.
        let mut inventory_slots = HashMap::new();
        let mut inventory_slots_lower = HashMap::new();
        {
            let mut stmt =
                conn.prepare("SELECT id, json FROM entities WHERE kind = 'inventory_slot'")?;
            let rows = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (slot_name, json_str) = row?;
                let val: JsonValue = serde_json::from_str(&json_str)
                    .with_context(|| format!("invalid JSON for inventory_slot:{slot_name}"))?;
                let inventory_id = val
                    .get("id")
                    .and_then(JsonValue::as_str)
                    .unwrap_or_default()
                    .to_string();
                let slot_x = val.get("slot_x").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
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

        // 5. Item bases.
        let mut bases_lower = HashSet::new();
        let mut base_names_set = BTreeSet::new();
        {
            let mut stmt = conn.prepare("SELECT id, name FROM entities WHERE kind = 'base'")?;
            let rows = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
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
        // Longest-first order ensures longest word-bounded Magic base match wins (M15).
        let mut base_names_lower: Vec<String> = base_names_set.into_iter().collect();
        base_names_lower.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));

        // 6. Unique items.
        let mut uniques_lower = HashSet::new();
        {
            let mut stmt = conn.prepare(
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
        self.inventory_slots
            .get(trimmed)
            .or_else(|| self.inventory_slots_lower.get(&trimmed.to_ascii_lowercase()))
    }

    pub fn has_base(&self, base_name: &str) -> bool {
        self.bases_lower
            .contains(&base_name.trim().to_ascii_lowercase())
    }

    /// Resolve a Magic item's full name (e.g. `"Bubbling Ultimate Life Flask of the Brewer"`)
    /// to its underlying PoE 2 base name via longest word-bounded match (`docs/AUDIT.md` M15).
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
        for base in &self.base_names_lower {
            if contains_word_bounded(stripped, base) {
                return Some(base.as_str());
            }
        }
        None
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
        // Same-named bases saved with a parenthetical variant, e.g. `"Shrine Sceptre (Purity of Fire)"`.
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

fn is_meta_gem_json(val: &JsonValue) -> bool {
    if val
        .get("gem_type")
        .and_then(JsonValue::as_str)
        .is_some_and(|gt| gt.eq_ignore_ascii_case("Meta"))
    {
        return true;
    }
    if val
        .get("tags")
        .and_then(JsonValue::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("meta")))
        })
    {
        return true;
    }
    if val
        .get("skill_types")
        .and_then(JsonValue::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("Meta")))
        })
    {
        return true;
    }
    if val
        .get("tag_string")
        .and_then(JsonValue::as_str)
        .is_some_and(|ts| {
            ts.split(',')
                .any(|part| part.trim().eq_ignore_ascii_case("meta"))
        })
    {
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// Options & Output of Direct Rust `.build` Serialization
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct SerializeBuildOptions {
    /// Override `.build` `name` field (defaults to `spec.meta.slug` or `"Unnamed Build"`).
    pub name: Option<String>,
    /// Optional `link` field (§2.6 `?link`).
    pub link: Option<String>,
    /// Optional milestone label attached to emitted warnings.
    pub milestone_label: Option<String>,
    /// Optional uniform `level_interval` applied to entries (None for per-milestone files).
    pub level_interval: Option<[u8; 2]>,
    /// Whether to include implied class & ascendancy start nodes (default `true`, matching PoB2).
    pub include_start_nodes: bool,
}

impl SerializeBuildOptions {
    pub fn for_milestone(name: String, milestone_label: Option<String>) -> Self {
        Self {
            name: Some(name),
            link: None,
            milestone_label,
            level_interval: None,
            include_start_nodes: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SerializedGggBuild {
    pub build: Build,
    pub json: String,
    pub warnings: Vec<ExportWarning>,
}

/// Serialize a [`BuildSpec`] directly into a strict GGG `.build` v1 document (§2.6, §6.7).
pub fn serialize_ggg_build(
    spec: &BuildSpec,
    graph: &PassiveGraph,
    index: &ExportIndex,
    opts: &SerializeBuildOptions,
) -> Result<SerializedGggBuild> {
    let mut warnings = Vec::new();
    let milestone_label = opts.milestone_label.clone();

    let name = opts
        .name
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            let s = spec.meta.slug.trim();
            if s.is_empty() {
                None
            } else {
                Some(s.to_string())
            }
        })
        .unwrap_or_else(|| "Unnamed Build".to_string());

    let author = spec
        .meta
        .author
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let description = spec
        .meta
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let link = opts
        .link
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    // 1. Validate ascendancy ID against `poe2.db`.
    let ascendancy = if spec.character.ascendancy.trim().is_empty() {
        None
    } else {
        let asc_id = spec.character.ascendancy.trim();
        if index.ascendancies.contains_key(asc_id) {
            Some(asc_id.to_string())
        } else {
            warnings.push(ExportWarning {
                code: ExportWarningCode::UnknownAscendancyId,
                milestone: milestone_label.clone(),
                entity_id: Some(asc_id.to_string()),
                entity_name: None,
                dropped: true,
                message: format!(
                    "ascendancy `{asc_id}` was not found in data/poe2.db; omitted `ascendancy` field from .build"
                ),
            });
            None
        }
    };

    // Index items by key for jewel socket resolution.
    let items_by_key: HashMap<&str, &ItemSpec> = spec
        .items
        .iter()
        .map(|it| (it.key.as_str(), it))
        .collect();

    // 2. Passives (base `data.json` `id` strings, WS 0..=2, attribute/variant/jewel notes, WS3 warnings).
    let passives = build_passives(
        spec,
        graph,
        index,
        ascendancy.as_deref(),
        &items_by_key,
        opts,
        &mut warnings,
    );

    // 3. Skills & supports (`gameId`, Meta gem warnings, unknown ID warnings).
    let skills = build_skills(spec, index, opts, &mut warnings);

    // 4. Inventory slots (`Data/InventorySlots.lua`, charm > 3 warnings, PoE 2 short markup).
    let inventory_slots = build_inventory_slots(spec, index, opts, &mut warnings);

    let build = Build {
        name,
        author,
        link,
        description,
        ascendancy,
        passives: Some(passives),
        skills: Some(skills),
        inventory_slots: Some(inventory_slots),
    };

    validate_ggg_build(&build)?;
    let json = serde_json::to_string_pretty(&build)
        .context("failed to serialize GGG .build JSON")?;

    Ok(SerializedGggBuild {
        build,
        json,
        warnings,
    })
}

fn build_passives(
    spec: &BuildSpec,
    graph: &PassiveGraph,
    index: &ExportIndex,
    valid_ascendancy: Option<&str>,
    items_by_key: &HashMap<&str, &ItemSpec>,
    opts: &SerializeBuildOptions,
    warnings: &mut Vec<ExportWarning>,
) -> Vec<BuildPassiveEntry> {
    let milestone_label = opts.milestone_label.clone();

    // Attribute choice lookup: node_id -> attribute name.
    let mut attr_choice_by_node: HashMap<u32, &'static str> = HashMap::new();
    for &nid in &spec.tree.attributes.str {
        attr_choice_by_node.insert(nid, "Strength");
    }
    for &nid in &spec.tree.attributes.dex {
        attr_choice_by_node.insert(nid, "Dexterity");
    }
    for &nid in &spec.tree.attributes.int {
        attr_choice_by_node.insert(nid, "Intelligence");
    }

    // Collect (node_id -> weapon_set) for WS 0, 1, 2 (preserving first occurrence).
    let mut alloc_ws: BTreeMap<u32, u8> = BTreeMap::new();

    if opts.include_start_nodes {
        let class_start = graph
            .class(&spec.character.class)
            .map(|c| c.start_node_id)
            .or_else(|| lookup_class(&spec.character.class).map(|c| c.start_node_id));
        if let Some(start_id) = class_start {
            alloc_ws.insert(start_id, 0);
        }

        if let Some(asc_id) = valid_ascendancy {
            let asc_start = graph
                .ascendancy(asc_id)
                .map(|a| a.start_node_id)
                .or_else(|| lookup_ascendancy(asc_id).map(|a| a.start_node_id));
            if let Some(start_id) = asc_start {
                alloc_ws.insert(start_id, 0);
            }
        }
    }

    for (ws, list) in [
        (0u8, &spec.tree.nodes),
        (1u8, &spec.tree.weapon_set_1),
        (2u8, &spec.tree.weapon_set_2),
    ] {
        for &nid in list {
            alloc_ws.entry(nid).or_insert(ws);
        }
    }

    // Warn on every Weapon Set 3 passive and omit from `.build` (`weapon_set` is 0..=2 in §2.6).
    let mut seen_ws3 = BTreeSet::new();
    for &nid in &spec.tree.weapon_set_3 {
        if !seen_ws3.insert(nid) {
            continue;
        }
        if let Some(rec) = index.passives.get(&nid) {
            warnings.push(ExportWarning {
                code: ExportWarningCode::WeaponSet3Passive,
                milestone: milestone_label.clone(),
                entity_id: Some(rec.string_id.clone()),
                entity_name: Some(rec.name.clone()),
                dropped: true,
                message: format!(
                    "passive node {nid} (`{}`, '{}') is allocated in Weapon Set 3, which GGG .build v1 (`weapon_set` 0..=2) cannot represent; omitted from .build",
                    rec.string_id, rec.name
                ),
            });
        } else {
            warnings.push(ExportWarning {
                code: ExportWarningCode::UnknownPassiveId,
                milestone: milestone_label.clone(),
                entity_id: Some(nid.to_string()),
                entity_name: None,
                dropped: true,
                message: format!(
                    "Weapon Set 3 passive node {nid} was not found in data/poe2.db; omitted from .build"
                ),
            });
            warnings.push(ExportWarning {
                code: ExportWarningCode::WeaponSet3Passive,
                milestone: milestone_label.clone(),
                entity_id: Some(nid.to_string()),
                entity_name: None,
                dropped: true,
                message: format!(
                    "passive node {nid} is allocated in Weapon Set 3, which GGG .build v1 (`weapon_set` 0..=2) cannot represent; omitted from .build"
                ),
            });
        }
    }

    let mut out: Vec<BuildPassive> = Vec::with_capacity(alloc_ws.len());
    for (nid, ws) in alloc_ws {
        let Some(rec) = index.passives.get(&nid) else {
            warnings.push(ExportWarning {
                code: ExportWarningCode::UnknownPassiveId,
                milestone: milestone_label.clone(),
                entity_id: Some(nid.to_string()),
                entity_name: None,
                dropped: true,
                message: format!(
                    "passive node {nid} was not found in data/poe2.db; omitted from .build"
                ),
            });
            continue;
        };

        let mut note_parts: Vec<String> = Vec::new();

        // Attribute choice note (§6.7).
        if let Some(&attr_name) = attr_choice_by_node.get(&nid) {
            note_parts.push(format!("Attribute: <b>{{{attr_name}}}"));
        }

        // Variant choice note (§6.7).
        if let Some(&effect_id) = spec.tree.variants.get(&nid) {
            let resolved = graph.resolve_node(
                nid,
                Some(spec.character.class.as_str()),
                valid_ascendancy,
            );
            if let Some(eff) = resolved
                .as_ref()
                .and_then(|n| n.variant_effect(effect_id))
            {
                let mut lines = vec![format!("Variant: <b>{{{}}}", strip_braces(&eff.name))];
                for st in &eff.clean_stats {
                    for sub in st.lines() {
                        let cleaned = strip_braces(sub.trim());
                        if !cleaned.is_empty() {
                            lines.push(format!("<i>{{{cleaned}}}"));
                        }
                    }
                }
                note_parts.push(lines.join("\n"));
            } else {
                warnings.push(ExportWarning {
                    code: ExportWarningCode::UnknownVariantEffect,
                    milestone: milestone_label.clone(),
                    entity_id: Some(format!("{nid}:{effect_id}")),
                    entity_name: Some(rec.name.clone()),
                    dropped: false,
                    message: format!(
                        "variant effect {effect_id} on passive node {nid} (`{}`) was not found in skilltree data",
                        rec.string_id
                    ),
                });
                note_parts.push(format!("Variant: <b>{{Effect {effect_id}}}"));
            }
        }

        // Jewel socket recommendation note (§6.7).
        if let Some(item_key) = spec.tree.jewels.get(&nid) {
            if let Some(item) = items_by_key.get(item_key.as_str()) {
                let jewel_text = format_item_additional_text(item, &[]);
                note_parts.push(format!("<b>{{Jewel:}}\n{jewel_text}"));
            } else {
                warnings.push(ExportWarning {
                    code: ExportWarningCode::UnknownJewelItem,
                    milestone: milestone_label.clone(),
                    entity_id: Some(item_key.clone()),
                    entity_name: Some(rec.name.clone()),
                    dropped: false,
                    message: format!(
                        "jewel socket {nid} (`{}`) references item key `{item_key}` which is missing from BuildSpec.items",
                        rec.string_id
                    ),
                });
            }
        }

        let additional_text = if note_parts.is_empty() {
            None
        } else {
            Some(note_parts.join("\n"))
        };

        out.push(BuildPassive {
            id: rec.string_id.clone(),
            level_interval: opts.level_interval,
            weapon_set: Some(ws),
            additional_text,
        });
    }

    // Deterministic canonical ordering by passive string ID then weapon set.
    out.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.weapon_set.cmp(&b.weapon_set)));
    out.into_iter().map(BuildPassiveEntry::Object).collect()
}

fn build_skills(
    spec: &BuildSpec,
    index: &ExportIndex,
    opts: &SerializeBuildOptions,
    warnings: &mut Vec<ExportWarning>,
) -> Vec<BuildSkillEntry> {
    let milestone_label = opts.milestone_label.clone();
    let mut out = Vec::new();

    for (group_idx, group) in spec.skills.iter().enumerate() {
        if !group.enabled || group.gems.is_empty() {
            continue;
        }
        let group_label = group
            .label
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("group #{}", group_idx + 1));

        // Resolve all enabled gems in this socket group against `data/poe2.db`, preserving
        // active-skill slot positions so skipping an unknown active gem never shifts
        // `main_active_skill` (`docs/AUDIT.md` L4).
        let mut active_candidates: Vec<Option<(&GemSpec, &GemDbRecord)>> = Vec::new();
        let mut support_candidates: Vec<(&GemSpec, &GemDbRecord)> = Vec::new();
        let mut unknown_active_present = false;

        for gem in &group.gems {
            if !gem.enabled {
                continue;
            }
            let Some(rec) = index.resolve_gem(&gem.id) else {
                warnings.push(ExportWarning {
                    code: ExportWarningCode::UnknownGemId,
                    milestone: milestone_label.clone(),
                    entity_id: Some(gem.id.clone()),
                    entity_name: None,
                    dropped: true,
                    message: format!(
                        "gem `{}` in skill group '{group_label}' was not found in data/poe2.db; omitted from .build",
                        gem.id
                    ),
                });
                if !looks_like_support_gem_spec(gem) {
                    active_candidates.push(None);
                    unknown_active_present = true;
                }
                continue;
            };

            if rec.is_support {
                if rec.is_meta {
                    warnings.push(ExportWarning {
                        code: ExportWarningCode::MetaGemUnsupported,
                        milestone: milestone_label.clone(),
                        entity_id: Some(rec.id.clone()),
                        entity_name: Some(rec.name.clone()),
                        dropped: true,
                        message: format!(
                            "Meta support gem `{}` ('{}') in skill group '{group_label}' is not supported by GGG .build v1; omitted",
                            rec.id, rec.name
                        ),
                    });
                    continue;
                }
                support_candidates.push((gem, rec));
            } else {
                active_candidates.push(Some((gem, rec)));
            }
        }

        if !active_candidates.iter().any(Option::is_some) {
            continue;
        }

        // Select the primary active gem via 1-based `main_active_skill` (matching BuildExportPoE2.lua:138).
        let active_idx = (group.main_active_skill.saturating_sub(1)) as usize;
        let selected_slot = if active_idx < active_candidates.len() {
            active_candidates[active_idx]
        } else {
            active_candidates.iter().flatten().copied().next()
        };

        let Some((primary_gem, primary_rec)) = selected_slot else {
            if unknown_active_present {
                for (_, sibling_rec) in active_candidates.iter().flatten() {
                    warnings.push(ExportWarning {
                        code: ExportWarningCode::UnknownGemId,
                        milestone: milestone_label.clone(),
                        entity_id: Some(sibling_rec.id.clone()),
                        entity_name: Some(sibling_rec.name.clone()),
                        dropped: true,
                        message: format!(
                            "sibling active gem `{}` ('{}') in skill group '{group_label}' was dropped because primary active gem slot (main_active_skill={}) is unknown",
                            sibling_rec.id, sibling_rec.name, group.main_active_skill
                        ),
                    });
                }
            }
            continue;
        };

        // Emit structured Meta gem warnings for every Meta active gem in the group.
        for &(_gem, rec) in active_candidates.iter().flatten() {
            if rec.is_meta {
                warnings.push(ExportWarning {
                    code: ExportWarningCode::MetaGemUnsupported,
                    milestone: milestone_label.clone(),
                    entity_id: Some(rec.id.clone()),
                    entity_name: Some(rec.name.clone()),
                    dropped: true,
                    message: format!(
                        "Meta gem `{}` ('{}') in skill group '{group_label}' is not supported by GGG .build v1; omitted from .build",
                        rec.id, rec.name
                    ),
                });
            }
        }

        // If the group's primary active skill is a Meta gem, omit this BuildSkill entry AND emit
        // explicit warnings for every non-meta sibling active gem dropped with the group (`L4`).
        if primary_rec.is_meta {
            for &(_gem, sibling_rec) in active_candidates.iter().flatten() {
                if !sibling_rec.is_meta {
                    warnings.push(ExportWarning {
                        code: ExportWarningCode::MetaGemUnsupported,
                        milestone: milestone_label.clone(),
                        entity_id: Some(sibling_rec.id.clone()),
                        entity_name: Some(sibling_rec.name.clone()),
                        dropped: true,
                        message: format!(
                            "sibling active gem `{}` ('{}') in Meta skill group '{group_label}' (primary `{}` '{}') was dropped because GGG .build v1 does not support Meta-gem groups",
                            sibling_rec.id, sibling_rec.name, primary_rec.id, primary_rec.name
                        ),
                    });
                }
            }
            continue;
        }

        let active_text = format_gem_additional_text(primary_gem, false);

        let mut supports: Vec<BuildSupportEntry> = Vec::with_capacity(support_candidates.len());
        for (sup_gem, sup_rec) in support_candidates {
            let sup_text = format_gem_additional_text(sup_gem, true);
            if sup_text.is_some() || opts.level_interval.is_some() {
                supports.push(BuildSupportEntry::Object(BuildSupport {
                    id: sup_rec.id.clone(),
                    level_interval: opts.level_interval,
                    additional_text: sup_text,
                }));
            } else {
                // Bare-string shorthand matching §2.6 and BuildExportPoE2.lua:163.
                supports.push(BuildSupportEntry::Id(sup_rec.id.clone()));
            }
        }

        out.push(BuildSkillEntry::Object(BuildSkill {
            id: primary_rec.id.clone(),
            level_interval: opts.level_interval,
            additional_text: active_text,
            support_skills: if supports.is_empty() {
                None
            } else {
                Some(supports)
            },
        }));
    }

    out
}

/// Mirror `BuildExportPoE2.lua:101-116` gem additional_text convention, preserving valid
/// PoE 2 markup tags in user notes while stripping stray braces (`L4`).
fn format_gem_additional_text(gem: &GemSpec, is_support: bool) -> Option<String> {
    if let Some(note) = gem.note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let sanitized = sanitize_note_preserving_markup(note);
        if !sanitized.is_empty() {
            return Some(sanitized);
        }
    }
    if gem.level == 0 {
        return None;
    }
    if is_support && gem.level == 1 && gem.quality == 0 {
        return None;
    }
    if gem.quality > 0 {
        Some(format!("Level {}, {}% Quality", gem.level, gem.quality))
    } else {
        Some(format!("Level {}", gem.level))
    }
}

fn build_inventory_slots(
    spec: &BuildSpec,
    index: &ExportIndex,
    opts: &SerializeBuildOptions,
    warnings: &mut Vec<ExportWarning>,
) -> Vec<BuildInventorySlot> {
    let milestone_label = opts.milestone_label.clone();

    let socketed_jewel_keys: HashSet<&str> = spec
        .tree
        .jewels
        .values()
        .map(String::as_str)
        .collect();

    // Map `spec.runes` entries like `"Helmet Rune #1" -> "Desert Rune"` onto their slot name.
    let mut runes_by_slot: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (rune_slot_key, rune_name) in &spec.runes {
        let trimmed_name = rune_name.trim();
        if trimmed_name.is_empty() {
            continue;
        }
        if let Some(slot_prefix) = rune_slot_key.split(" Rune").next() {
            runes_by_slot
                .entry(slot_prefix.trim().to_ascii_lowercase())
                .or_default()
                .push(trimmed_name.to_string());
        }
    }

    let mut out = Vec::new();
    for item in &spec.items {
        if socketed_jewel_keys.contains(item.key.as_str()) {
            continue;
        }
        let Some(slot_name) = item
            .slot
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };

        let Some(mapping) = index.resolve_inventory_slot(slot_name) else {
            if parse_charm_slot_index(slot_name).is_some()
                || slot_name.to_ascii_lowercase().contains("charm")
            {
                warnings.push(ExportWarning {
                    code: ExportWarningCode::CharmBeyondMappedSlots,
                    milestone: milestone_label.clone(),
                    entity_id: Some(slot_name.to_string()),
                    entity_name: Some(item.key.clone()),
                    dropped: true,
                    message: format!(
                        "charm item '{}' in slot '{slot_name}' exceeds PoB2/GGG mapped charm slots (Charm 1..3 in Data/InventorySlots.lua); omitted from .build",
                        item.key
                    ),
                });
            } else {
                warnings.push(ExportWarning {
                    code: ExportWarningCode::UnknownInventorySlot,
                    milestone: milestone_label.clone(),
                    entity_id: Some(slot_name.to_string()),
                    entity_name: Some(item.key.clone()),
                    dropped: true,
                    message: format!(
                        "inventory slot '{slot_name}' for item '{}' was not found in Data/InventorySlots.lua (data/poe2.db); omitted from .build",
                        item.key
                    ),
                });
            }
            continue;
        };

        let parsed = parse_item_text(&item.raw);
        let unique_name = if parsed.rarity == "UNIQUE" {
            let uname = parsed.title.clone().or_else(|| parsed.base_name.clone());
            if let Some(ref u) = uname
                && !index.has_unique(u)
            {
                warnings.push(ExportWarning {
                    code: ExportWarningCode::UnknownUniqueItem,
                    milestone: milestone_label.clone(),
                    entity_id: Some(u.clone()),
                    entity_name: Some(item.key.clone()),
                    dropped: false,
                    message: format!(
                        "unique item '{u}' (slot '{slot_name}', key '{}') was not found in data/poe2.db",
                        item.key
                    ),
                });
            }
            uname
        } else {
            None
        };

        if let Some(ref base) = parsed.base_name
            && index.resolve_base(&parsed.rarity, base).is_none()
        {
            warnings.push(ExportWarning {
                code: ExportWarningCode::UnknownItemBase,
                milestone: milestone_label.clone(),
                entity_id: Some(base.clone()),
                entity_name: Some(item.key.clone()),
                dropped: false,
                message: format!(
                    "item base '{base}' (slot '{slot_name}', key '{}') was not found in data/poe2.db",
                    item.key
                ),
            });
        }

        let slot_runes = runes_by_slot
            .get(&slot_name.to_ascii_lowercase())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let additional_text = format_item_additional_text(item, slot_runes);

        out.push(BuildInventorySlot {
            inventory_id: mapping.inventory_id.clone(),
            slot_x: Some(mapping.slot_x),
            slot_y: None,
            level_interval: opts.level_interval,
            unique_name,
            additional_text: Some(additional_text),
        });
    }

    // Deterministic ordering by `(inventory_id, slot_x, slot_y)`.
    out.sort_by(|a, b| {
        a.inventory_id
            .cmp(&b.inventory_id)
            .then_with(|| a.slot_x.cmp(&b.slot_x))
            .then_with(|| a.slot_y.cmp(&b.slot_y))
    });

    out
}

// ---------------------------------------------------------------------------
// PoE 2 Short Markup Formatting & Stray-Brace Sanitization (§2.6, §6.7)
// ---------------------------------------------------------------------------

/// Strip stray `{` and `}` characters so mod/note text can never corrupt PoE 2's
/// `<tag>{...}` markup parser (`BuildExportPoE2.lua:185-188`).
pub fn strip_braces(s: &str) -> String {
    s.chars().filter(|&c| c != '{' && c != '}').collect()
}

/// Preserve valid PoE 2 short markup tags (`<b>{...}`, `<i>{...}`, `<red>{...}`,
/// `<rgb(R, G, B)>{...}`) in user-authored `note` fields while stripping stray or unbalanced
/// `{` / `}` characters (`docs/SPEC.md` §2.6, `docs/AUDIT.md` L4).
pub fn sanitize_note_preserving_markup(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut open_tag_brace_positions: Vec<usize> = Vec::new();

    for ch in s.chars() {
        match ch {
            '{' => {
                if ends_with_valid_poe2_markup_tag(&out) {
                    open_tag_brace_positions.push(out.len());
                    out.push('{');
                }
            }
            '}' => {
                if open_tag_brace_positions.pop().is_some() {
                    out.push('}');
                }
            }
            _ => out.push(ch),
        }
    }

    for pos in open_tag_brace_positions.into_iter().rev() {
        out.remove(pos);
    }
    out
}

fn ends_with_valid_poe2_markup_tag(prefix: &str) -> bool {
    if !prefix.ends_with('>') {
        return false;
    }
    let Some(lt_idx) = prefix.rfind('<') else {
        return false;
    };
    let tag = &prefix[lt_idx + 1..prefix.len() - 1];
    is_valid_poe2_markup_tag(tag)
}

fn is_valid_poe2_markup_tag(tag: &str) -> bool {
    let trimmed = tag.trim();
    if trimmed.is_empty() || trimmed != tag {
        return false;
    }
    if let Some(inner) = trimmed
        .strip_prefix("rgb(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let nums: Vec<&str> = inner.split(',').collect();
        return nums.len() == 3
            && nums
                .iter()
                .all(|n| !n.trim().is_empty() && n.trim().chars().all(|c| c.is_ascii_digit()));
    }
    if let Some(inner) = trimmed
        .strip_prefix("rgba(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let nums: Vec<&str> = inner.split(',').collect();
        return nums.len() == 4
            && nums
                .iter()
                .all(|n| !n.trim().is_empty() && n.trim().chars().all(|c| c.is_ascii_digit()));
    }
    let mut chars = trimmed.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn looks_like_support_gem_spec(gem: &GemSpec) -> bool {
    gem.skill_id.is_none() && gem.id.to_ascii_lowercase().contains("support")
}

fn strip_trailing_paren(s: &str) -> Option<&str> {
    let trimmed = s.trim_end();
    if !trimmed.ends_with(')') {
        return None;
    }
    let open = trimmed.rfind(" (")?;
    Some(trimmed[..open].trim_end())
}

fn contains_word_bounded(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    let mut offset = 0;
    while let Some(rel) = haystack[offset..].find(needle) {
        let start = offset + rel;
        let end = start + needle.len();
        let left_ok = start == 0
            || haystack[..start]
                .chars()
                .next_back()
                .is_some_and(is_base_word_boundary);
        let right_ok = end == haystack.len()
            || haystack[end..]
                .chars()
                .next()
                .is_some_and(is_base_word_boundary);
        if left_ok && right_ok {
            return true;
        }
        let step = haystack[start..].chars().next().map_or(1, char::len_utf8);
        offset = start + step;
    }
    false
}

fn is_base_word_boundary(c: char) -> bool {
    !c.is_alphanumeric() && c != '-' && c != '\'' && c != '_'
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedItemText {
    rarity: String,
    title: Option<String>,
    base_name: Option<String>,
    implicits: Vec<String>,
    explicits: Vec<String>,
}

fn is_known_pob_mod_tag(tag_lower: &str) -> bool {
    matches!(
        tag_lower,
        "crafted"
            | "enchant"
            | "fractured"
            | "desecrated"
            | "rune"
            | "custom"
            | "scourge"
            | "crucible"
            | "mutated"
            | "exarch"
            | "eater"
            | "synthesis"
            | "implicit"
            | "unscalable"
    ) || tag_lower.starts_with("range:")
        || tag_lower.starts_with("variant:")
        || tag_lower.starts_with("tags:")
        || tag_lower.starts_with("radius:")
        || tag_lower.starts_with("mod:")
}

fn is_known_clipboard_line_flag(flag_lower: &str) -> bool {
    matches!(
        flag_lower,
        "crafted"
            | "enchant"
            | "fractured"
            | "desecrated"
            | "rune"
            | "custom"
            | "scourge"
            | "crucible"
            | "mutated"
            | "exarch"
            | "eater"
            | "synthesis"
            | "implicit"
            | "unscalable"
    )
}

fn is_italic_pob_mod_tag(tag_lower: &str) -> bool {
    matches!(tag_lower, "enchant" | "rune" | "implicit" | "crafted")
}

/// Strip leading PoB2 internal mod metadata tags (`{crafted}`, `{enchant}`, `{range:0.5}`,
/// `{variant:1}`, `{tags:...}`, `{fractured}`, `{rune}`, `{desecrated}`, `{custom}`, `{mutated}`)
/// and trailing PoE 2 clipboard suffixes (`(implicit)`, `(enchant)`, `(rune)`, `(crafted)`,
/// `(fractured)`, `(desecrated)`, `(mutated)`), returning `(is_special_italic, cleaned_text)`.
fn clean_pob_mod_line(raw_line: &str) -> (bool, String) {
    let mut s = raw_line.trim();
    let mut is_italic_kind = false;

    while s.starts_with('{') {
        let Some(close_idx) = s.find('}') else {
            break;
        };
        let tag = &s[1..close_idx];
        let tag_lower = tag.to_ascii_lowercase();
        if !is_known_pob_mod_tag(&tag_lower) {
            break;
        }
        if is_italic_pob_mod_tag(&tag_lower) {
            is_italic_kind = true;
        }
        s = s[close_idx + 1..].trim_start();
    }

    loop {
        let trimmed = s.trim_end();
        if !trimmed.ends_with(')') {
            break;
        }
        let Some(open_idx) = trimmed.rfind('(') else {
            break;
        };
        if open_idx == 0
            || !trimmed[..open_idx]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace)
        {
            break;
        }
        let flag = &trimmed[open_idx + 1..trimmed.len() - 1];
        let flag_lower = flag.to_ascii_lowercase();
        if !is_known_clipboard_line_flag(&flag_lower) {
            break;
        }
        if is_italic_pob_mod_tag(&flag_lower) {
            is_italic_kind = true;
        }
        s = trimmed[..open_idx].trim_end();
    }

    // Strip any PoB2 `^xRRGGBB` or `^N` color escape sequences before stripping braces.
    let without_escapes = strip_pob_color_escapes(s);
    (is_italic_kind, strip_braces(without_escapes.trim()))
}

fn strip_pob_color_escapes(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'^' {
            if i + 7 < bytes.len()
                && bytes[i + 1] == b'x'
                && bytes[i + 2..i + 8]
                    .iter()
                    .all(|b| b.is_ascii_hexdigit())
            {
                i += 8;
                continue;
            }
            if i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                i += 2;
                continue;
            }
        }
        if let Some(ch) = s[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn is_item_header_metadata_line(line: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "Item Class:",
        "Rarity:",
        "Unique ID:",
        "Base Type Id:",
        "Item Level:",
        "LevelReq:",
        "Level:",
        "Requirements:",
        "Requires:",
        "Requires Level ",
        "Requires Class ",
        "Str:",
        "Dex:",
        "Int:",
        "Strength:",
        "Dexterity:",
        "Intelligence:",
        "Quality:",
        "Quality (",
        "Armour:",
        "Evasion Rating:",
        "Evasion:",
        "Energy Shield:",
        "Ward:",
        "Runic Ward:",
        "Block:",
        "Block chance:",
        "Chance to Block:",
        "Physical Damage:",
        "Elemental Damage:",
        "Chaos Damage:",
        "Fire Damage:",
        "Cold Damage:",
        "Lightning Damage:",
        "Critical Hit Chance:",
        "Critical Strike Chance:",
        "Critical Hit Range:",
        "Attacks per Second:",
        "Reload Time:",
        "Weapon Range:",
        "Spirit:",
        "Sockets:",
        "Rune:",
        "Charm Slots:",
        "Radius:",
        "Limited to:",
        "Memory Strands:",
        "Talisman Tier:",
        "Variant:",
        "Base Variant:",
        "Version:",
        "Selected Variant:",
        "Selected Version:",
        "Selected Base Variant:",
        "Selected Variant Group:",
        "Has Alt Variant:",
        "Selected Alt Variant:",
        "Has Alt Variant Two:",
        "Selected Alt Variant Two:",
        "Has Alt Variant Three:",
        "Selected Alt Variant Three:",
        "Has Alt Variant Four:",
        "Selected Alt Variant Four:",
        "Has Alt Variant Five:",
        "Selected Alt Variant Five:",
        "Allow Duplicate Variants:",
        "Catalyst:",
        "CatalystQuality:",
        "Prefix:",
        "Prefixes:",
        "Suffix:",
        "Suffixes:",
        "Crafted:",
        "Implicit:",
        "League:",
        "Source:",
        "Upgrade:",
        "Unreleased:",
        "Note:",
    ];
    if line == "--------" || PREFIXES.iter().any(|p| line.starts_with(p)) {
        return true;
    }
    if let Some(rest) = line.strip_prefix("Requires ")
        && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
    {
        return true;
    }
    // PoE 2 flask state & base recovery lines (`Item.lua:744-748`), guarded against
    // real unique flask mods such as `"Consumes Frenzy Charges on use"`.
    if let Some(rest) = line.strip_prefix("Recovers ")
        && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
        && rest.contains(" over ")
        && rest.contains(" Second")
    {
        return true;
    }
    if let Some(rest) = line.strip_prefix("Consumes ")
        && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
        && rest.contains(" of ")
        && rest.ends_with(" Charges on use")
    {
        return true;
    }
    if let Some(rest) = line.strip_prefix("Currently has ")
        && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
        && rest.ends_with(" Charges")
    {
        return true;
    }
    matches!(
        line,
        "Corrupted"
            | "Twice Corrupted"
            | "Mirrored"
            | "Unidentified"
            | "Sanctified"
            | "Desecrated Prefix"
            | "Desecrated Suffix"
            | "Synthesised Item"
            | "Split"
            | "Foil Unique"
            | "Scourged"
            | "Shaper Item"
            | "Elder Item"
            | "Warlord Item"
            | "Hunter Item"
            | "Crusader Item"
            | "Redeemer Item"
            | "Searing Exarch Item"
            | "Eater of Worlds Item"
    )
}

fn parse_item_text(raw: &str) -> ParsedItemText {
    let mut rarity = String::new();
    let mut name_lines: Vec<String> = Vec::new();
    let mut implicits: Vec<String> = Vec::new();
    let mut explicits: Vec<String> = Vec::new();

    let mut in_mods = false;
    let mut remaining_implicits: usize = 0;

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("Rarity:") {
            rarity = rest.trim().to_ascii_uppercase();
            continue;
        }
        if line.starts_with("Item Class:") {
            continue;
        }
        if let Some(rest) = line.strip_prefix("Implicits:") {
            remaining_implicits = rest.trim().parse::<usize>().unwrap_or(0);
            in_mods = true;
            continue;
        }

        if !in_mods {
            if is_item_header_metadata_line(line) {
                if !name_lines.is_empty() {
                    in_mods = true;
                }
                continue;
            }
            // Before `Implicits:` (or for Normal items without `Implicits:`), up to 2 lines are title/base.
            if name_lines.len() < 2
                && !(rarity == "NORMAL" && name_lines.len() == 1)
                && !(rarity == "MAGIC" && name_lines.len() == 1)
            {
                name_lines.push(line.to_string());
                continue;
            }
            in_mods = true;
        }

        if is_item_header_metadata_line(line) {
            continue;
        }

        let (is_italic_tag, cleaned) = clean_pob_mod_line(line);
        if cleaned.is_empty() {
            continue;
        }
        if remaining_implicits > 0 {
            remaining_implicits -= 1;
            implicits.push(cleaned);
        } else if is_italic_tag {
            implicits.push(cleaned);
        } else {
            explicits.push(cleaned);
        }
    }

    let (title, base_name) = match name_lines.len() {
        0 => (None, None),
        1 => (None, Some(name_lines[0].clone())),
        _ => (Some(name_lines[0].clone()), Some(name_lines[1].clone())),
    };

    ParsedItemText {
        rarity,
        title,
        base_name,
        implicits,
        explicits,
    }
}

fn rarity_rgb_tag(rarity: &str) -> &'static str {
    // Matches `vendor/PathOfBuilding-PoE2/src/Data/Global.lua:7-12`.
    match rarity {
        "MAGIC" => "<rgb(136, 136, 255)>",
        "RARE" => "<rgb(255, 255, 119)>",
        "UNIQUE" => "<rgb(175, 96, 37)>",
        "RELIC" => "<rgb(96, 192, 96)>",
        _ => "<rgb(200, 200, 200)>",
    }
}

/// Format an item's `additional_text` using PoE 2 short markup tags (`<b>{...}`, `<i>{...}`,
/// `<rgb(R, G, B)>{...}`) with all stray braces stripped (§2.6, §6.7).
pub fn format_item_additional_text(item: &ItemSpec, slot_runes: &[String]) -> String {
    let parsed = parse_item_text(&item.raw);
    let mut parts: Vec<String> = Vec::new();

    // 1. Coloured bold header matching `BuildExportPoE2.lua:194-199`.
    let color_tag = rarity_rgb_tag(&parsed.rarity);
    let header_name = match (&parsed.title, &parsed.base_name) {
        (Some(t), Some(b)) => format!("{}\n{}", strip_braces(t), strip_braces(b)),
        (Some(t), None) => strip_braces(t),
        (None, Some(b)) => strip_braces(b),
        (None, None) => strip_braces(&item.key),
    };
    parts.push(format!("{color_tag}{{<b>{{{header_name}}}}}"));

    // 2. Author note if provided (preserving valid PoE 2 markup tags while stripping stray braces).
    if let Some(note) = item.note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let sanitized = sanitize_note_preserving_markup(note);
        if !sanitized.is_empty() {
            parts.push(format!("<i>{{{sanitized}}}"));
        }
    }

    // 3. Socketed runes for this slot (italicised light-blue, matching enchanted/rune mods).
    for rune in slot_runes {
        let cleaned = strip_braces(rune.trim());
        if !cleaned.is_empty() {
            parts.push(format!("<rgb(184, 218, 241)>{{<i>{{Rune: {cleaned}}}}}"));
        }
    }

    // 4. Implicit / enchant / crafted mods (italicised).
    for imp in &parsed.implicits {
        parts.push(format!("<rgb(184, 218, 241)>{{<i>{{{imp}}}}}"));
    }

    // 5. Explicit mods (standard PoE mod blue `#8888FF`).
    for exp in &parsed.explicits {
        parts.push(format!("<rgb(136, 136, 255)>{{{exp}}}"));
    }

    parts.join("\n")
}
