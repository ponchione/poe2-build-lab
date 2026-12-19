use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use serde::Deserialize;

use crate::db::{DbCacheKey, IndexDb};

#[derive(Deserialize)]
struct LeanLevel1 {
    #[serde(rename = "spiritReservationFlat", default)]
    spirit_reservation_flat: Option<f64>,
}

#[derive(Deserialize)]
struct LeanStatSetLines {
    #[serde(default)]
    described_lines: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LeanCatalogGemJson {
    is_support: bool,
    hidden: bool,
    legacy: bool,
    from_tree: bool,
    unique_triggered: bool,
    color: u64,
    tier: Option<f64>,
    gem_type: Option<String>,
    tag_string: Option<String>,
    tags: Vec<String>,
    skill_types: Vec<String>,
    weapon_types: Vec<String>,
    req_str: f64,
    req_dex: f64,
    req_int: f64,
    description: Option<String>,
    level_1: Option<LeanLevel1>,
    stat_sets: Vec<LeanStatSetLines>,
}

#[derive(Deserialize)]
struct LeanBaseTypeJson {
    #[serde(rename = "type", default)]
    item_type: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct CatalogGem {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) name_lower: String,
    pub(crate) attr: String,
    pub(crate) tier: u32,
    pub(crate) gem_type: String,
    pub(crate) weapon_types: BTreeSet<String>,
    pub(crate) skill_types: BTreeSet<String>,
    pub(crate) tags: BTreeSet<String>,
    pub(crate) req_str: f64,
    pub(crate) req_dex: f64,
    pub(crate) req_int: f64,
    pub(crate) spirit_cost: u32,
    pub(crate) is_spirit: bool,
    pub(crate) summary_sentence: String,
    pub(crate) blob_lower: String,
    pub(crate) cov_full: u32,
    pub(crate) cov_partial: u32,
    pub(crate) cov_none: u32,
}

pub(crate) struct OptionalGemCatalog {
    pub(crate) gems: Vec<CatalogGem>,
    by_id: HashMap<String, usize>,
    by_pob_id: HashMap<String, usize>,
    by_name_lower: HashMap<String, usize>,
    pub(crate) base_types: HashMap<String, String>,
}

impl OptionalGemCatalog {
    fn load(db: &IndexDb) -> Self {
        let mut gems = Vec::new();
        let mut by_id = HashMap::new();
        let mut by_pob_id = HashMap::new();
        let mut by_name_lower = HashMap::new();
        let mut base_types = HashMap::new();

        if let Ok(mut stmt) = db.connection().prepare_cached(
            "SELECT id, pob_id, name, json, cov_full, cov_partial, cov_none \
             FROM entities WHERE kind = 'gem' AND scope = '' ORDER BY id",
        ) && let Ok(iter) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, u32>(4)?,
                r.get::<_, u32>(5)?,
                r.get::<_, u32>(6)?,
            ))
        }) {
            for row in iter.flatten() {
                let (id, pob_id, name, raw_json, cov_full, cov_partial, cov_none) = row;
                let Ok(parsed) = serde_json::from_str::<LeanCatalogGemJson>(&raw_json) else {
                    continue;
                };
                if parsed.is_support || parsed.hidden || parsed.legacy {
                    continue;
                }
                let tier = parsed.tier.map(|t| t.round().max(0.0) as u32).unwrap_or(0);
                if parsed.from_tree || parsed.unique_triggered {
                    continue;
                }
                let spirit_cost = parsed
                    .level_1
                    .as_ref()
                    .and_then(|l| l.spirit_reservation_flat)
                    .map(|v| v.round().max(0.0) as u32)
                    .unwrap_or(0);
                let tag_str = parsed
                    .tag_string
                    .as_deref()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let gem_type = parsed
                    .gem_type
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                let is_spirit = spirit_cost > 0
                    || tag_str.contains("persistent")
                    || tag_str.contains("herald")
                    || (gem_type == "buff" && tag_str.contains("aura"));
                let attr = match parsed.color {
                    1 => "str",
                    2 => "dex",
                    3 => "int",
                    _ => "neutral",
                }
                .to_string();
                let description = parsed.description.unwrap_or_default().trim().to_string();
                let summary_sentence = first_sentence(&description);
                let mut blob = String::with_capacity(description.len() + name.len() + 128);
                blob.push_str(&description.to_ascii_lowercase());
                for ss in &parsed.stat_sets {
                    for line in &ss.described_lines {
                        let low = line.to_ascii_lowercase();
                        if !is_negative_stat_line(&low) {
                            blob.push(' ');
                            blob.push_str(&low);
                        }
                    }
                }
                let tags: BTreeSet<String> = parsed
                    .tags
                    .into_iter()
                    .map(|t| t.trim().to_ascii_lowercase())
                    .filter(|t| !t.is_empty())
                    .collect();
                let skill_types: BTreeSet<String> = parsed
                    .skill_types
                    .into_iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                let weapon_types: BTreeSet<String> = parsed
                    .weapon_types
                    .into_iter()
                    .map(|w| w.trim().to_string())
                    .filter(|w| !w.is_empty())
                    .collect();
                let name_lower = name.to_ascii_lowercase();
                let idx = gems.len();
                by_id.entry(id.to_ascii_lowercase()).or_insert(idx);
                if !pob_id.is_empty() {
                    by_pob_id.entry(pob_id.to_ascii_lowercase()).or_insert(idx);
                }
                if !name_lower.is_empty() {
                    by_name_lower.entry(name_lower.clone()).or_insert(idx);
                }
                gems.push(CatalogGem {
                    id,
                    name,
                    name_lower,
                    attr,
                    tier,
                    gem_type,
                    weapon_types,
                    skill_types,
                    tags,
                    req_str: parsed.req_str,
                    req_dex: parsed.req_dex,
                    req_int: parsed.req_int,
                    spirit_cost,
                    is_spirit,
                    summary_sentence,
                    blob_lower: blob,
                    cov_full,
                    cov_partial,
                    cov_none,
                });
            }
        }

        if let Ok(mut stmt) = db
            .connection()
            .prepare_cached("SELECT name, json FROM entities WHERE kind = 'base' AND scope = ''")
            && let Ok(iter) =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        {
            for (name, raw_json) in iter.flatten() {
                if let Ok(parsed) = serde_json::from_str::<LeanBaseTypeJson>(&raw_json)
                    && let Some(item_type) = parsed.item_type
                {
                    let clean_type = item_type.trim().to_string();
                    let clean_name = name.trim().to_ascii_lowercase();
                    if !clean_name.is_empty() && !clean_type.is_empty() {
                        base_types.entry(clean_name).or_insert(clean_type);
                    }
                }
            }
        }

        Self {
            gems,
            by_id,
            by_pob_id,
            by_name_lower,
            base_types,
        }
    }

    pub(crate) fn lookup(&self, key: &str) -> Option<&CatalogGem> {
        let lower = key.trim().to_ascii_lowercase();
        let idx = self
            .by_id
            .get(&lower)
            .or_else(|| self.by_pob_id.get(&lower))
            .or_else(|| self.by_name_lower.get(&lower))
            .copied()?;
        self.gems.get(idx)
    }

    pub(crate) fn detect_item_base_type(&self, raw: &str) -> Option<String> {
        let mut non_header: Vec<&str> = Vec::new();
        for line in raw.lines() {
            let t = line.trim();
            if t.is_empty() || t == "--------" {
                if !non_header.is_empty() {
                    break;
                }
                continue;
            }
            if let Some(rest) = t.strip_prefix("Item Class:") {
                let cls = rest.trim();
                if !cls.is_empty() {
                    return Some(normalize_item_class(cls).to_string());
                }
            }
            if t.starts_with("Rarity:") {
                continue;
            }
            non_header.push(t);
        }
        for candidate in non_header.iter().rev() {
            let low = candidate.to_ascii_lowercase();
            if let Some(bt) = self.base_types.get(&low) {
                return Some(bt.clone());
            }
            if let Some((_, bt)) = self
                .base_types
                .iter()
                .filter(|(k, _)| k.len() >= 4 && low.contains(k.as_str()))
                .max_by_key(|(k, _)| k.len())
            {
                return Some(bt.clone());
            }
        }
        None
    }
}

fn normalize_item_class(raw: &str) -> &str {
    match raw.trim() {
        "Staves" | "Quarterstaves" => "Staff",
        "Shields" | "Bucklers" => "Shield",
        s => s.strip_suffix('s').unwrap_or(s),
    }
}

pub(crate) fn load_or_cache_optional_catalog(db: &IndexDb) -> Arc<OptionalGemCatalog> {
    type CachedCatalog = (DbCacheKey, Arc<OptionalGemCatalog>);
    static CACHE: OnceLock<Mutex<Option<CachedCatalog>>> = OnceLock::new();
    let Some(key) = db.readonly_cache_key() else {
        return Arc::new(OptionalGemCatalog::load(db));
    };
    let slot = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = slot.lock()
        && let Some((cached_key, cached)) = guard.as_ref()
        && cached_key == key
    {
        return Arc::clone(cached);
    }
    let fresh = Arc::new(OptionalGemCatalog::load(db));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some((key.clone(), Arc::clone(&fresh)));
    }
    fresh
}

pub(crate) fn prewarm_optional_catalog(db: &IndexDb) {
    let _ = load_or_cache_optional_catalog(db);
}

const MECH_NEEDLES: &[(&str, &[&str])] = &[
    ("poison", &["poison", "poisoned", "poisoning"]),
    ("bleed", &["bleed", "bleeding", "blood"]),
    ("ignite", &["ignite", "ignited", "igniting", "burning"]),
    (
        "freeze",
        &["freeze", "frozen", "chill", "chilled", "shatter"],
    ),
    (
        "shock",
        &[
            "shock",
            "shocked",
            "shocking",
            "electrocute",
            "electrocuted",
        ],
    ),
    (
        "armour_break",
        &[
            "broken armour",
            "break armour",
            "breaks armour",
            "breaking armour",
        ],
    ),
    ("stun", &["heavy stun", "primed for stun", "stun buildup"]),
    ("pin", &["pin", "pinned", "pinning"]),
    ("frenzy", &["frenzy charge", "frenzy charges"]),
    ("power", &["power charge", "power charges"]),
    ("endurance", &["endurance charge", "endurance charges"]),
    ("rage", &["rage"]),
    ("wither", &["wither", "withered", "withers"]),
    (
        "minion",
        &["minion", "minions", "skeleton", "skeletal", "zombie"],
    ),
    ("totem", &["totem", "totems", "ballista"]),
    ("grenade", &["grenade", "grenades", "trap", "traps"]),
    ("plant", &["plant", "plants", "pustule", "pustules"]),
    ("corpse", &["corpse", "corpses"]),
    ("infusion", &["infusion"]),
    ("darkness", &["darkness"]),
    ("parry", &["parry", "parried"]),
    ("impale", &["impale", "impales"]),
    ("stealth", &["stealth"]),
];

const ELEMENTS: &[(&str, &str)] = &[
    ("fire", "Fire"),
    ("cold", "Cold"),
    ("lightning", "Lightning"),
    ("chaos", "Chaos"),
    ("physical", "Physical"),
];

pub(crate) fn has_cue(blob: &str, needle: &str) -> bool {
    if needle.contains(' ') {
        blob.contains(needle)
    } else {
        contains_word(blob, needle)
    }
}

pub(crate) fn extract_mechs(gem: &CatalogGem) -> BTreeSet<&'static str> {
    MECH_NEEDLES
        .iter()
        .filter(|&&(m, ns)| gem.tags.contains(m) || ns.iter().any(|n| has_cue(&gem.blob_lower, n)))
        .map(|&(m, _)| m)
        .collect()
}

pub(crate) fn extract_elems(gem: &CatalogGem) -> BTreeSet<&'static str> {
    let mut out: BTreeSet<&'static str> = ELEMENTS
        .iter()
        .filter(|&&(el, cap)| gem.tags.contains(el) || gem.skill_types.contains(cap))
        .map(|&(el, _)| el)
        .collect();
    if has_cue(&gem.blob_lower, "poison") {
        out.extend(["chaos", "physical"]);
    }
    out
}

pub(crate) fn contains_word(haystack: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = haystack[start..].find(word) {
        let pos = start + rel;
        let end = pos + word.len();
        let left_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = pos + 1;
    }
    false
}

fn is_negative_stat_line(low: &str) -> bool {
    low.contains("cannot ")
        || low.contains("never ")
        || low.contains("less stun buildup")
        || low.contains("reduced stun buildup")
        || low.contains("deal no ")
        || low.contains("deals no ")
}

fn first_sentence(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let candidate = trimmed
        .split_once(". ")
        .map(|(a, _)| format!("{a}."))
        .unwrap_or_else(|| trimmed.to_string());
    if candidate.chars().count() <= 135 {
        candidate
    } else {
        let cut: String = candidate.chars().take(132).collect();
        format!("{}…", cut.trim_end())
    }
}
