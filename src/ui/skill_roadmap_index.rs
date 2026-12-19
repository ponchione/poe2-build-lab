use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use serde::Deserialize;

use crate::db::{DbCacheKey, IndexDb, SkillStatSetInfo};

use super::skill_roadmap_meta::GemMeta;

#[derive(Deserialize)]
struct LeanGrantedEffect {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    is_support: bool,
}

#[derive(Deserialize)]
struct LeanStatSet {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    granted_effect_id: Option<String>,
}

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
    is_lineage: bool,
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
    #[serde(default)]
    granted_effect_id: Option<String>,
    #[serde(default)]
    granted_effects: Option<Vec<LeanGrantedEffect>>,
    #[serde(default)]
    stat_sets: Option<Vec<LeanStatSet>>,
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
            let is_lineage = parsed.as_ref().is_some_and(|p| p.is_lineage);
            let attr = match parsed.as_ref().map_or(0, |p| p.color) {
                1 => "str",
                2 => "dex",
                3 => "int",
                _ => "neutral",
            }
            .to_string();
            let raw_tier = parsed.as_ref().and_then(|p| p.tier);
            let tier = raw_tier.map(|t| t.round().max(0.0) as u32).unwrap_or(0);
            let (primary_ge_id, stat_sets) = if is_support {
                (None, Vec::new())
            } else {
                extract_lean_stat_sets(&db_id, parsed.as_ref())
            };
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
                is_lineage,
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

fn extract_lean_stat_sets(
    entity_id: &str,
    parsed: Option<&LeanGemMetaJson>,
) -> (Option<String>, Vec<SkillStatSetInfo>) {
    let Some(p) = parsed else {
        return (None, Vec::new());
    };
    let primary_ge_id = p
        .granted_effect_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            p.granted_effects.as_ref().and_then(|arr| {
                arr.iter().find_map(|ge| {
                    (!ge.is_support)
                        .then(|| {
                            ge.id
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToOwned::to_owned)
                        })
                        .flatten()
                })
            })
        })
        .or_else(|| {
            let trimmed = entity_id.trim();
            (!trimmed.is_empty() && !trimmed.starts_with("Metadata/")).then(|| trimmed.to_string())
        });

    let mut sets = Vec::new();
    if let Some(arr) = p.stat_sets.as_ref() {
        for ss in arr {
            if let Some(ref target_ge) = primary_ge_id
                && let Some(ss_ge) = ss
                    .granted_effect_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                && ss_ge != target_ge
            {
                continue;
            }
            let idx = (sets.len() + 1) as u32;
            let label = ss
                .label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("Stat Set {idx}"));
            sets.push(SkillStatSetInfo { index: idx, label });
        }
    }
    (primary_ge_id, sets)
}

pub(crate) fn prewarm_gem_meta_index(db: &IndexDb) {
    let _ = load_or_cache_gem_meta_index(db);
}
