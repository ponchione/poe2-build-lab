use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use serde::Deserialize;

use crate::db::{DbCacheKey, IndexDb};

use super::skill_roadmap_meta::GemMeta;

#[derive(Deserialize)]
#[serde(untagged)]
enum GemFamilyField {
    Single(String),
    List(Vec<String>),
}

#[derive(Deserialize)]
struct LeanGemLevel1 {
    #[serde(rename = "spiritReservationFlat", default)]
    spirit_reservation_flat: Option<f64>,
}

#[derive(Deserialize)]
struct LeanGemMetaJson {
    #[serde(default)]
    is_support: bool,
    #[serde(default)]
    color: u64,
    #[serde(default)]
    tier: Option<f64>,
    #[serde(default)]
    level_1: Option<LeanGemLevel1>,
    #[serde(default)]
    tag_string: Option<String>,
    #[serde(default)]
    gem_type: Option<String>,
    #[serde(default)]
    gem_family: Option<GemFamilyField>,
}

pub(crate) struct GemMetaDbIndex {
    rows: Vec<GemMeta>,
    by_id: HashMap<String, usize>,
    by_pob_id: HashMap<String, usize>,
    by_id_lower: HashMap<String, usize>,
    by_pob_id_lower: HashMap<String, usize>,
    by_name_lower: HashMap<String, usize>,
}

impl GemMetaDbIndex {
    fn load(db: &IndexDb) -> Self {
        let mut rows = Vec::new();
        let mut by_id = HashMap::new();
        let mut by_pob_id = HashMap::new();
        let mut by_id_lower = HashMap::new();
        let mut by_pob_id_lower = HashMap::new();
        let mut by_name_lower = HashMap::new();

        let Ok(mut stmt) = db.connection().prepare_cached(
            "SELECT id, pob_id, kind, name, json FROM entities \
             WHERE kind IN ('gem', 'support', 'skill') AND scope = '' \
             ORDER BY CASE kind WHEN 'gem' THEN 0 WHEN 'support' THEN 1 ELSE 2 END, id",
        ) else {
            return Self {
                rows,
                by_id,
                by_pob_id,
                by_id_lower,
                by_pob_id_lower,
                by_name_lower,
            };
        };

        let Ok(iter) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        }) else {
            return Self {
                rows,
                by_id,
                by_pob_id,
                by_id_lower,
                by_pob_id_lower,
                by_name_lower,
            };
        };

        for item in iter.flatten() {
            let (db_id, pob_id, kind, name, raw_json) = item;
            let parsed = serde_json::from_str::<LeanGemMetaJson>(&raw_json).ok();
            let is_support = kind == "support" || parsed.as_ref().is_some_and(|p| p.is_support);
            let attr = match parsed.as_ref().map_or(0, |p| p.color) {
                1 => "str",
                2 => "dex",
                3 => "int",
                _ => "neutral",
            }
            .to_string();
            let tier = parsed
                .as_ref()
                .and_then(|p| p.tier)
                .map(|t| t.round().max(0.0) as u32)
                .unwrap_or(0);
            let spirit_cost = parsed
                .as_ref()
                .and_then(|p| p.level_1.as_ref())
                .and_then(|l| l.spirit_reservation_flat)
                .map(|v| v.round().max(0.0) as u32)
                .unwrap_or(0);
            let tag_str = parsed
                .as_ref()
                .and_then(|p| p.tag_string.as_deref())
                .unwrap_or("")
                .to_ascii_lowercase();
            let gem_type = parsed
                .as_ref()
                .and_then(|p| p.gem_type.as_deref())
                .unwrap_or("")
                .to_ascii_lowercase();
            let is_spirit = spirit_cost > 0
                || (!is_support
                    && (tag_str.contains("persistent")
                        || tag_str.contains("herald")
                        || (gem_type == "buff" && tag_str.contains("aura"))));
            let gem_family = parsed
                .and_then(|p| p.gem_family)
                .and_then(|f| match f {
                    GemFamilyField::Single(s) => Some(s),
                    GemFamilyField::List(mut v) => v.drain(..).next(),
                })
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            let idx = rows.len();
            let id_lower = db_id.to_ascii_lowercase();
            by_id.entry(db_id.clone()).or_insert(idx);
            by_id_lower.entry(id_lower).or_insert(idx);
            if !pob_id.is_empty() {
                let pob_lower = pob_id.to_ascii_lowercase();
                by_pob_id.entry(pob_id).or_insert(idx);
                by_pob_id_lower.entry(pob_lower).or_insert(idx);
            }
            if !name.is_empty() {
                by_name_lower
                    .entry(name.to_ascii_lowercase())
                    .or_insert(idx);
            }
            rows.push(GemMeta {
                canonical_id: db_id,
                name,
                is_support,
                attr,
                tier,
                spirit_cost,
                is_spirit,
                gem_family,
            });
        }

        Self {
            rows,
            by_id,
            by_pob_id,
            by_id_lower,
            by_pob_id_lower,
            by_name_lower,
        }
    }

    pub(crate) fn lookup(&self, key: &str) -> Option<&GemMeta> {
        let idx = self
            .by_id
            .get(key)
            .or_else(|| self.by_pob_id.get(key))
            .copied()
            .or_else(|| {
                let lower = key.to_ascii_lowercase();
                self.by_id_lower
                    .get(&lower)
                    .or_else(|| self.by_pob_id_lower.get(&lower))
                    .or_else(|| self.by_name_lower.get(&lower))
                    .copied()
            })?;
        self.rows.get(idx)
    }
}

pub(crate) fn load_or_cache_gem_meta_index(db: &IndexDb) -> Arc<GemMetaDbIndex> {
    type CachedGemIndex = (DbCacheKey, Arc<GemMetaDbIndex>);
    static CACHE: OnceLock<Mutex<Option<CachedGemIndex>>> = OnceLock::new();
    let Some(key) = db.readonly_cache_key() else {
        return Arc::new(GemMetaDbIndex::load(db));
    };
    let slot = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = slot.lock()
        && let Some((cached_key, cached)) = guard.as_ref()
        && cached_key == key
    {
        return Arc::clone(cached);
    }
    let fresh = Arc::new(GemMetaDbIndex::load(db));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some((key.clone(), Arc::clone(&fresh)));
    }
    fresh
}

pub(crate) fn prewarm_gem_meta_index(db: &IndexDb) {
    let _ = load_or_cache_gem_meta_index(db);
}
