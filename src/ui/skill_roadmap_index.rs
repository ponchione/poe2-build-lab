use std::collections::HashMap;
use std::sync::Arc;

use serde::Deserialize;

use crate::copilot::gem_db::{DbGemLevel1, GemFamilyField, gem_attr, is_spirit_gem, rounded_u32};
use crate::db::{IndexDb, ReadonlyDbCache};

use super::skill_roadmap_meta::GemMeta;

#[derive(Default, Deserialize)]
#[serde(default)]
struct LeanGemMetaJson {
    is_support: bool,
    color: u64,
    tier: Option<f64>,
    level_1: Option<DbGemLevel1>,
    tag_string: Option<String>,
    gem_type: Option<String>,
    gem_family: Option<GemFamilyField>,
}

#[derive(Default)]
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
        let mut idx_data = Self::default();
        let Ok(mut stmt) = db.connection().prepare_cached(
            "SELECT id, pob_id, kind, name, json FROM entities \
             WHERE kind IN ('gem', 'support', 'skill') AND scope = '' \
             ORDER BY CASE kind WHEN 'gem' THEN 0 WHEN 'support' THEN 1 ELSE 2 END, id",
        ) else {
            return idx_data;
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
            return idx_data;
        };

        for (db_id, pob_id, kind, name, raw_json) in iter.flatten() {
            let parsed = serde_json::from_str::<LeanGemMetaJson>(&raw_json).unwrap_or_default();
            let is_support = kind == "support" || parsed.is_support;
            let spirit_cost = parsed.level_1.as_ref().map_or(0, DbGemLevel1::spirit_cost);

            let idx = idx_data.rows.len();
            idx_data.by_id.entry(db_id.clone()).or_insert(idx);
            idx_data
                .by_id_lower
                .entry(db_id.to_ascii_lowercase())
                .or_insert(idx);
            if !pob_id.is_empty() {
                idx_data
                    .by_pob_id_lower
                    .entry(pob_id.to_ascii_lowercase())
                    .or_insert(idx);
                idx_data.by_pob_id.entry(pob_id).or_insert(idx);
            }
            if !name.is_empty() {
                idx_data
                    .by_name_lower
                    .entry(name.to_ascii_lowercase())
                    .or_insert(idx);
            }
            idx_data.rows.push(GemMeta {
                canonical_id: db_id,
                name,
                is_support,
                attr: gem_attr(parsed.color),
                tier: rounded_u32(parsed.tier),
                spirit_cost,
                is_spirit: is_spirit_gem(
                    spirit_cost,
                    is_support,
                    parsed.tag_string.as_deref(),
                    parsed.gem_type.as_deref(),
                ),
                gem_family: parsed.gem_family.and_then(GemFamilyField::into_name),
            });
        }
        idx_data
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
    static CACHE: ReadonlyDbCache<GemMetaDbIndex> = ReadonlyDbCache::new();
    CACHE
        .get_or_load(db, |db| Ok(GemMetaDbIndex::load(db)))
        .expect("infallible gem meta load")
}
