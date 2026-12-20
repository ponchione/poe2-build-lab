use std::collections::HashMap;
use std::sync::Arc;

use serde::Deserialize;

use crate::character::validate::non_empty_trimmed;
use crate::db::{IndexDb, ReadonlyDbCache, SkillStatSetInfo};

use super::skill_roadmap_meta::GemMeta;

#[derive(Default, Deserialize)]
#[serde(default)]
struct LeanGrantedEffect {
    id: Option<String>,
    is_support: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LeanStatSet {
    label: Option<String>,
    granted_effect_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum GemFamilyField {
    Single(String),
    List(Vec<String>),
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LeanGemLevel1 {
    #[serde(rename = "spiritReservationFlat")]
    spirit_reservation_flat: Option<f64>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LeanGemMetaJson {
    is_support: bool,
    is_lineage: bool,
    color: u64,
    tier: Option<f64>,
    level_1: Option<LeanGemLevel1>,
    tag_string: Option<String>,
    gem_type: Option<String>,
    gem_family: Option<GemFamilyField>,
    granted_effect_id: Option<String>,
    granted_effects: Vec<LeanGrantedEffect>,
    stat_sets: Vec<LeanStatSet>,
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
            let attr = match parsed.color {
                1 => "str",
                2 => "dex",
                3 => "int",
                _ => "neutral",
            }
            .to_string();
            let raw_tier = parsed.tier;
            let tier = raw_tier.map(|t| t.round().max(0.0) as u32).unwrap_or(0);
            let (primary_ge_id, stat_sets) = if is_support {
                (None, Vec::new())
            } else {
                extract_lean_stat_sets(&db_id, &parsed)
            };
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
                .to_ascii_lowercase();
            let is_spirit = spirit_cost > 0
                || (!is_support
                    && (tag_str.contains("persistent")
                        || tag_str.contains("herald")
                        || (gem_type == "buff" && tag_str.contains("aura"))));
            let gem_family = parsed
                .gem_family
                .and_then(|f| match f {
                    GemFamilyField::Single(s) => Some(s),
                    GemFamilyField::List(mut v) => v.drain(..).next(),
                })
                .and_then(|s| non_empty_trimmed(Some(&s)).map(ToOwned::to_owned));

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
                is_lineage: parsed.is_lineage,
                attr,
                tier,
                raw_tier,
                spirit_cost,
                is_spirit,
                gem_family,
                primary_ge_id,
                stat_sets,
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

fn extract_lean_stat_sets(
    entity_id: &str,
    p: &LeanGemMetaJson,
) -> (Option<String>, Vec<SkillStatSetInfo>) {
    let primary_ge_id = non_empty_trimmed(p.granted_effect_id.as_deref())
        .map(ToOwned::to_owned)
        .or_else(|| {
            p.granted_effects.iter().find_map(|ge| {
                (!ge.is_support)
                    .then(|| non_empty_trimmed(ge.id.as_deref()).map(ToOwned::to_owned))
                    .flatten()
            })
        })
        .or_else(|| {
            non_empty_trimmed(Some(entity_id))
                .filter(|s| !s.starts_with("Metadata/"))
                .map(ToOwned::to_owned)
        });

    let mut sets = Vec::new();
    for ss in &p.stat_sets {
        if let Some(ref target_ge) = primary_ge_id
            && non_empty_trimmed(ss.granted_effect_id.as_deref())
                .is_some_and(|ss_ge| ss_ge != target_ge)
        {
            continue;
        }
        let idx = (sets.len() + 1) as u32;
        let label = non_empty_trimmed(ss.label.as_deref())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("Stat Set {idx}"));
        sets.push(SkillStatSetInfo { index: idx, label });
    }
    (primary_ge_id, sets)
}

pub(crate) fn prewarm_gem_meta_index(db: &IndexDb) {
    let _ = load_or_cache_gem_meta_index(db);
}
