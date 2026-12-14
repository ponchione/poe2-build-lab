use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use anyhow::Result;

use crate::db::IndexDb;

use super::playability_caps::{
    GroupDbCapabilities, merge_active_capabilities, merge_support_capabilities,
};

#[derive(Debug, Clone)]
pub(crate) struct QuestOptionSpec {
    pub(crate) act: u8,
    pub(crate) valid_options: BTreeSet<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct CachedEntityCaps {
    pub(crate) is_support: bool,
    pub(crate) caps: GroupDbCapabilities,
    pub(crate) granted_effect_id_lower: Option<String>,
}

#[derive(Debug)]
pub(crate) struct GuardrailDbCache {
    pub(crate) quest_options: BTreeMap<String, QuestOptionSpec>,
    pub(crate) timeless_uniques_lower: HashSet<String>,
    pub(crate) support_ids_lower: HashSet<String>,
    pub(crate) gem_caps_by_id_lower: HashMap<String, CachedEntityCaps>,
    pub(crate) skill_caps_by_id_lower: HashMap<String, CachedEntityCaps>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DbCacheKey {
    path: String,
    file_len: u64,
    mtime_nanos: u128,
}

type CachedEntry = (DbCacheKey, Arc<GuardrailDbCache>);
static GUARDRAIL_DB_CACHE: OnceLock<Mutex<Option<CachedEntry>>> = OnceLock::new();

impl GuardrailDbCache {
    pub(crate) fn load_or_cached(db: &IndexDb) -> Result<Arc<Self>> {
        let key = readonly_db_cache_key(db);
        if let Some(ref k) = key {
            let guard = GUARDRAIL_DB_CACHE
                .get_or_init(|| Mutex::new(None))
                .lock()
                .expect("guardrail db cache mutex poisoned");
            if let Some((ck, cv)) = guard.as_ref()
                && ck == k
            {
                return Ok(Arc::clone(cv));
            }
        }
        let loaded = Arc::new(Self::load(db)?);
        if let Some(k) = key {
            let mut guard = GUARDRAIL_DB_CACHE
                .get_or_init(|| Mutex::new(None))
                .lock()
                .expect("guardrail db cache mutex poisoned");
            *guard = Some((k, Arc::clone(&loaded)));
        }
        Ok(loaded)
    }

    fn load(db: &IndexDb) -> Result<Self> {
        let conn = db.connection();

        let mut quest_options = BTreeMap::new();
        {
            let mut stmt =
                conn.prepare_cached("SELECT json FROM entities WHERE kind = 'quest_reward'")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for row in rows {
                let raw = row?;
                let val: serde_json::Value = serde_json::from_str(&raw)?;
                let Some(var) = val.get("config_var").and_then(serde_json::Value::as_str) else {
                    continue;
                };
                let Some(opts) = val.get("options").and_then(serde_json::Value::as_array) else {
                    continue;
                };
                if opts.is_empty() {
                    continue;
                }
                let act = val
                    .get("act")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0) as u8;
                let mut valid_options = BTreeSet::new();
                valid_options.insert("None".to_string());
                for opt in opts {
                    if let Some(s) = opt.as_str() {
                        valid_options.insert(s.to_string());
                    }
                }
                quest_options.insert(var.to_string(), QuestOptionSpec { act, valid_options });
            }
        }

        let mut timeless_uniques_lower = HashSet::new();
        {
            let mut stmt = conn.prepare_cached(
                "SELECT name FROM entities WHERE kind = 'unique' \
                 AND json_extract(json, '$.base_name') = 'Timeless Jewel' COLLATE NOCASE",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for row in rows {
                timeless_uniques_lower.insert(row?.to_ascii_lowercase());
            }
        }

        let mut support_ids_lower = HashSet::new();
        let mut gem_caps_by_id_lower = HashMap::new();
        let mut skill_caps_by_id_lower = HashMap::new();
        {
            let mut stmt = conn.prepare_cached(
                "SELECT kind, id, pob_id, json FROM entities \
                 WHERE kind IN ('gem', 'support', 'skill') AND scope = ''",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?;
            for row in rows {
                let (kind, id, pob_id, json_str) = row?;
                let val: serde_json::Value = serde_json::from_str(&json_str)?;
                let is_support = kind == "support"
                    || val
                        .get("is_support")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                let mut caps = GroupDbCapabilities::default();
                if is_support {
                    merge_support_capabilities(&val, &mut caps);
                } else {
                    merge_active_capabilities(&val, &mut caps);
                }
                let granted_effect_id_lower = val
                    .get("granted_effect_id")
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_ascii_lowercase());
                let id_lower = id.to_ascii_lowercase();
                if is_support && kind != "skill" {
                    support_ids_lower.insert(id_lower.clone());
                    if let Some(ref pid) = pob_id
                        && !pid.is_empty()
                    {
                        support_ids_lower.insert(pid.to_ascii_lowercase());
                    }
                }
                let entry = CachedEntityCaps {
                    is_support,
                    caps,
                    granted_effect_id_lower,
                };
                if kind == "skill" {
                    skill_caps_by_id_lower.insert(id_lower, entry);
                } else {
                    if let Some(ref pid) = pob_id
                        && !pid.is_empty()
                    {
                        gem_caps_by_id_lower.insert(pid.to_ascii_lowercase(), entry.clone());
                    }
                    gem_caps_by_id_lower.insert(id_lower, entry);
                }
            }
        }

        Ok(Self {
            quest_options,
            timeless_uniques_lower,
            support_ids_lower,
            gem_caps_by_id_lower,
            skill_caps_by_id_lower,
        })
    }

    pub(crate) fn is_timeless_unique(&self, title: &str) -> bool {
        self.timeless_uniques_lower
            .contains(&title.trim().to_ascii_lowercase())
    }

    pub(crate) fn is_support_gem_id(&self, gem_id: &str) -> Option<bool> {
        let lower = gem_id.trim().to_ascii_lowercase();
        if self.support_ids_lower.contains(&lower) {
            return Some(true);
        }
        self.gem_caps_by_id_lower.get(&lower).map(|c| c.is_support)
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
