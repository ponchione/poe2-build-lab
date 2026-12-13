use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use anyhow::Result;
use serde::Deserialize;

use crate::db::IndexDb;

#[derive(Debug, Clone)]
pub(crate) struct DbBaseEntry {
    pub(crate) name: String,
    pub(crate) name_lower: String,
    pub(crate) item_type: String,
    pub(crate) sub_type: Option<String>,
    pub(crate) req_level: u32,
    pub(crate) hidden: bool,
    pub(crate) tags: HashSet<String>,
    pub(crate) implicit_lines: Vec<String>,
    pub(crate) unparsed_implicit_count: usize,
    pub(crate) is_selectable: bool,
    pub(crate) is_clean: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct DbModEntry {
    pub(crate) id: String,
    pub(crate) is_prefix: bool,
    pub(crate) level: u32,
    pub(crate) weight_key: Vec<String>,
    pub(crate) weight_val: Vec<i64>,
    pub(crate) lines: Vec<String>,
    pub(crate) max_roll_upper: f64,
}

impl DbModEntry {
    /// Mirrors PoB2 `ItemClass:GetModSpawnWeight` (`Classes/Item.lua:1990`): first matching tag
    /// in `weight_key` that appears in `base_tags` determines the spawn weight.
    pub(crate) fn spawn_weight(&self, base_tags: &HashSet<String>) -> i64 {
        for (key, &val) in self.weight_key.iter().zip(self.weight_val.iter()) {
            if base_tags.contains(key) {
                return val;
            }
        }
        0
    }
}

/// Pre-indexed, pre-sorted immutable catalog of PoE 2 bases and full-coverage item mods
/// loaded from `data/poe2.db` for deterministic Pass 3 starter-gear generation.
#[derive(Debug)]
pub(crate) struct StarterGearCatalog {
    pub(crate) bases: Vec<DbBaseEntry>,
    bases_by_lower_name: HashMap<String, Vec<usize>>,
    bases_by_type: HashMap<String, Vec<usize>>,
    pub(crate) mods_by_group: HashMap<String, Vec<DbModEntry>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DbCacheKey {
    path: String,
    file_len: u64,
    mtime_nanos: u128,
}

type CachedCatalogEntry = (DbCacheKey, Arc<StarterGearCatalog>);

static CATALOG_CACHE: OnceLock<Mutex<Option<CachedCatalogEntry>>> = OnceLock::new();

#[derive(Deserialize)]
struct LeanBaseReq {
    #[serde(default)]
    level: Option<u64>,
}

#[derive(Deserialize)]
struct LeanCoverageEntry<'a> {
    #[serde(default, borrow)]
    status: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct LeanBaseJson<'a> {
    #[serde(rename = "type", default, borrow)]
    item_type: Option<Cow<'a, str>>,
    #[serde(default, borrow)]
    sub_type: Option<Cow<'a, str>>,
    #[serde(default)]
    req: Option<LeanBaseReq>,
    #[serde(default)]
    hidden: Option<bool>,
    #[serde(default, borrow)]
    tags: Option<Vec<Option<Cow<'a, str>>>>,
    #[serde(default, borrow)]
    implicit_lines: Option<Vec<Option<Cow<'a, str>>>>,
    #[serde(default, borrow)]
    coverage_lines: Option<Vec<LeanCoverageEntry<'a>>>,
}

#[derive(Deserialize)]
struct LeanModJson<'a> {
    #[serde(default, borrow)]
    group: Option<Cow<'a, str>>,
    #[serde(default, borrow)]
    mod_type: Option<Cow<'a, str>>,
    #[serde(default)]
    level: Option<u64>,
    #[serde(default, borrow)]
    weight_key: Option<Vec<Option<Cow<'a, str>>>>,
    #[serde(default)]
    weight_val: Option<Vec<Option<i64>>>,
    #[serde(default, borrow)]
    lines: Option<Vec<Option<Cow<'a, str>>>>,
    #[serde(default, borrow)]
    coverage_lines: Option<Vec<LeanCoverageEntry<'a>>>,
}

impl StarterGearCatalog {
    /// Returns a cached [`StarterGearCatalog`] for read-only file-backed DBs, or loads a fresh
    /// catalog for read-write / in-memory databases.
    pub(crate) fn load_or_cached(db: &IndexDb) -> Result<Arc<Self>> {
        let cache_key = readonly_db_cache_key(db);
        if let Some(ref key) = cache_key {
            let guard = CATALOG_CACHE
                .get_or_init(|| Mutex::new(None))
                .lock()
                .expect("starter catalog cache mutex poisoned");
            if let Some((cached_key, cached_val)) = guard.as_ref()
                && cached_key == key
            {
                return Ok(Arc::clone(cached_val));
            }
        }

        let loaded = Arc::new(Self::load(db)?);
        if let Some(key) = cache_key {
            let mut guard = CATALOG_CACHE
                .get_or_init(|| Mutex::new(None))
                .lock()
                .expect("starter catalog cache mutex poisoned");
            *guard = Some((key, Arc::clone(&loaded)));
        }
        Ok(loaded)
    }

    pub(crate) fn load(db: &IndexDb) -> Result<Self> {
        let bases = load_bases_from_db(db)?;
        let mut bases_by_lower_name: HashMap<String, Vec<usize>> =
            HashMap::with_capacity(bases.len());
        let mut bases_by_type: HashMap<String, Vec<usize>> = HashMap::with_capacity(64);
        for (idx, b) in bases.iter().enumerate() {
            bases_by_lower_name
                .entry(b.name_lower.clone())
                .or_default()
                .push(idx);
            bases_by_type
                .entry(b.item_type.clone())
                .or_default()
                .push(idx);
        }

        let mods_by_group = load_full_coverage_item_mods_from_db(db)?;
        Ok(Self {
            bases,
            bases_by_lower_name,
            bases_by_type,
            mods_by_group,
        })
    }

    pub(crate) fn find_base_by_name(&self, name: &str) -> Option<&DbBaseEntry> {
        let lower = name.to_ascii_lowercase();
        let indices = self.bases_by_lower_name.get(&lower)?;
        indices
            .iter()
            .map(|&i| &self.bases[i])
            .find(|b| !b.hidden && !b.tags.contains("not_for_sale"))
            .or_else(|| indices.first().map(|&i| &self.bases[i]))
    }

    pub(crate) fn bases_of_type(&self, item_type: &str) -> impl Iterator<Item = &DbBaseEntry> {
        self.bases_by_type
            .get(item_type)
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .map(|&i| &self.bases[i])
    }

    pub(crate) fn mods_for_group(&self, group: &str) -> Option<&[DbModEntry]> {
        self.mods_by_group.get(group).map(Vec::as_slice)
    }

    pub(crate) fn resolve_special_base_entry(
        &self,
        raw_base: Option<&str>,
        item_type: &str,
    ) -> Option<&DbBaseEntry> {
        let bn = raw_base?.trim();
        if bn.is_empty() {
            return None;
        }
        let lower = bn.to_ascii_lowercase();
        if let Some(indices) = self.bases_by_lower_name.get(&lower)
            && let Some(exact) = indices
                .iter()
                .map(|&i| &self.bases[i])
                .find(|b| !b.hidden && !b.tags.contains("not_for_sale") && b.item_type == item_type)
        {
            return Some(exact);
        }
        self.bases_of_type(item_type)
            .filter(|b| !b.hidden && !b.tags.contains("not_for_sale"))
            .filter(|b| contains_word_bounded(&lower, &b.name_lower))
            .max_by(|a, b| {
                a.name
                    .len()
                    .cmp(&b.name.len())
                    .then_with(|| b.name.cmp(&a.name))
            })
    }
}

fn readonly_db_cache_key(db: &IndexDb) -> Option<DbCacheKey> {
    let conn = db.connection();
    let query_only: i64 = conn
        .query_row("PRAGMA query_only", [], |r| r.get(0))
        .unwrap_or(0);
    if query_only == 0 {
        return None;
    }
    let path_str = conn.path()?;
    if path_str.is_empty() {
        return None;
    }
    let meta = std::fs::metadata(Path::new(path_str)).ok()?;
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some(DbCacheKey {
        path: path_str.to_string(),
        file_len: meta.len(),
        mtime_nanos,
    })
}

fn load_bases_from_db(db: &IndexDb) -> Result<Vec<DbBaseEntry>> {
    let mut stmt = db
        .connection()
        .prepare_cached("SELECT name, json FROM entities WHERE kind = 'base' ORDER BY name")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = Vec::with_capacity(2048);
    for row in rows {
        let (name, json_str) = row?;
        let val: LeanBaseJson<'_> = serde_json::from_str(&json_str)?;
        let item_type = val.item_type.map(Cow::into_owned).unwrap_or_default();
        let sub_type = val.sub_type.map(Cow::into_owned);
        let req_level = val.req.and_then(|r| r.level).unwrap_or(0) as u32;
        let hidden = val.hidden.unwrap_or(false);
        let tags: HashSet<String> = val
            .tags
            .map(|arr| arr.into_iter().flatten().map(Cow::into_owned).collect())
            .unwrap_or_default();
        let implicit_lines: Vec<String> = val
            .implicit_lines
            .map(|arr| arr.into_iter().flatten().map(Cow::into_owned).collect())
            .unwrap_or_default();
        let unparsed_implicit_count = val
            .coverage_lines
            .map(|arr| {
                arr.into_iter()
                    .filter(|c| c.status.as_deref() != Some("full"))
                    .count()
            })
            .unwrap_or(0);
        let is_selectable = !hidden
            && !tags.contains("not_for_sale")
            && !tags.contains("demigods")
            && !tags.contains("runeforged")
            && !implicit_lines.iter().any(|l| l.contains("{variant:"));
        let is_clean = is_selectable && unparsed_implicit_count == 0;
        let name_lower = name.to_ascii_lowercase();
        out.push(DbBaseEntry {
            name,
            name_lower,
            item_type,
            sub_type,
            req_level,
            hidden,
            tags,
            implicit_lines,
            unparsed_implicit_count,
            is_selectable,
            is_clean,
        });
    }
    Ok(out)
}

fn load_full_coverage_item_mods_from_db(db: &IndexDb) -> Result<HashMap<String, Vec<DbModEntry>>> {
    let mut stmt = db.connection().prepare_cached(
        "SELECT id, json FROM entities WHERE kind = 'mod' AND scope = 'Item' ORDER BY id",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out: HashMap<String, Vec<DbModEntry>> = HashMap::with_capacity(512);
    for row in rows {
        let (id, json_str) = row?;
        let val: LeanModJson<'_> = serde_json::from_str(&json_str)?;
        let Some(group) = val.group else {
            continue;
        };
        let all_full = val.coverage_lines.as_ref().is_some_and(|arr| {
            !arr.is_empty() && arr.iter().all(|c| c.status.as_deref() == Some("full"))
        });
        if !all_full {
            continue;
        }
        let weight_val: Vec<i64> = val
            .weight_val
            .map(|arr| arr.into_iter().flatten().collect())
            .unwrap_or_default();
        if !weight_val.iter().any(|&v| v > 0) {
            continue;
        }
        let lines: Vec<String> = val
            .lines
            .map(|arr| arr.into_iter().flatten().map(Cow::into_owned).collect())
            .unwrap_or_default();
        if lines.is_empty() {
            continue;
        }
        let weight_key: Vec<String> = val
            .weight_key
            .map(|arr| arr.into_iter().flatten().map(Cow::into_owned).collect())
            .unwrap_or_default();
        let is_prefix = val
            .mod_type
            .as_deref()
            .unwrap_or("Prefix")
            .eq_ignore_ascii_case("Prefix");
        let level = val.level.unwrap_or(1) as u32;
        let max_roll_upper = max_line_roll_upper(&lines);

        out.entry(group.into_owned()).or_default().push(DbModEntry {
            id,
            is_prefix,
            level,
            weight_key,
            weight_val,
            lines,
            max_roll_upper,
        });
    }
    for mods in out.values_mut() {
        mods.sort_by(|a, b| {
            a.level
                .cmp(&b.level)
                .then_with(|| a.max_roll_upper.total_cmp(&b.max_roll_upper))
                .then_with(|| a.id.cmp(&b.id))
        });
    }
    Ok(out)
}

fn contains_word_bounded(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let idx = start + rel;
        let end = idx + needle.len();
        let left_ok = haystack[..idx]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        let right_ok = haystack[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        if left_ok && right_ok {
            return true;
        }
        start = idx + needle.len().max(1);
    }
    false
}

pub(crate) fn max_line_roll_upper(lines: &[String]) -> f64 {
    let mut best = 0.0_f64;
    for line in lines {
        let mut rest = line.as_str();
        while let Some(open) = rest.find('(') {
            let after = &rest[open + 1..];
            let Some(close) = after.find(')') else {
                break;
            };
            let inner = &after[..close];
            if let Some(dash) = inner.find('-')
                && let Ok(upper) = inner[dash + 1..].trim().parse::<f64>()
            {
                best = best.max(upper);
            }
            rest = &after[close + 1..];
        }
    }
    best
}
