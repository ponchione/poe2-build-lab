use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::UNIX_EPOCH;

use anyhow::Result;
use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use crate::copilot::{DeathLogEntry, LootEvalRecord};
use crate::db::IndexDb;
use crate::synergy::SynergyReport;
use crate::tree::TreeViolation;

const MAX_IDLE_DB_CONNS: usize = 8;
const MAX_SYNERGY_CACHE_ENTRIES: usize = 32;
const MAX_COPILOT_LOGS_CACHE_ENTRIES: usize = 32;

#[derive(Debug, Clone)]
pub(crate) struct LoggedApiError {
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug)]
pub enum ApiError {
    BadRequest(String),
    NotFound(String),
    Conflict(String),
    TreeIllegal {
        message: String,
        violations: Vec<TreeViolation>,
    },
    Internal(anyhow::Error),
}

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> Self {
        Self::Internal(err)
    }
}

fn json_error_response(status: StatusCode, code: &'static str, message: String) -> Response {
    let mut resp = (
        status,
        Json(serde_json::json!({ "error": message, "code": code })),
    )
        .into_response();
    resp.extensions_mut()
        .insert(LoggedApiError { code, message });
    resp
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            Self::BadRequest(msg) => {
                json_error_response(StatusCode::BAD_REQUEST, "BAD_REQUEST", msg)
            }
            Self::NotFound(msg) => json_error_response(StatusCode::NOT_FOUND, "NOT_FOUND", msg),
            Self::Conflict(msg) => json_error_response(StatusCode::CONFLICT, "CONFLICT", msg),
            Self::TreeIllegal {
                message,
                violations,
            } => {
                let mut resp = (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(serde_json::json!({ "error": message, "code": "TREE_ILLEGAL", "legal": false, "violations": violations })),
                )
                    .into_response();
                resp.extensions_mut().insert(LoggedApiError {
                    code: "TREE_ILLEGAL",
                    message,
                });
                resp
            }
            Self::Internal(err) => json_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                format!("{err:#}"),
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct SynergyCacheKey {
    pub(super) mechanic: Option<String>,
    pub(super) include_unverified: bool,
    pub(super) limit: usize,
    pub(super) milestone: Option<String>,
}

pub(super) struct SynergyResponseCache {
    entries: RwLock<HashMap<SynergyCacheKey, Arc<SynergyReport>>>,
}

impl SynergyResponseCache {
    pub(super) fn new() -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
        }
    }

    pub(super) fn get(&self, key: &SynergyCacheKey) -> Option<Arc<SynergyReport>> {
        self.entries
            .read()
            .ok()
            .and_then(|guard| guard.get(key).cloned())
    }

    pub(super) fn insert(&self, key: SynergyCacheKey, report: Arc<SynergyReport>) {
        if let Ok(mut guard) = self.entries.write() {
            if guard.len() >= MAX_SYNERGY_CACHE_ENTRIES {
                guard.clear();
            }
            guard.insert(key, report);
        }
    }

    pub(super) fn clear(&self) {
        if let Ok(mut guard) = self.entries.write() {
            guard.clear();
        }
    }
}

#[derive(Clone)]
struct CachedCopilotLogs {
    deaths_sig: Option<FileSig>,
    loot_sig: Option<FileSig>,
    deaths: Arc<Vec<DeathLogEntry>>,
    loot_evals: Arc<Vec<LootEvalRecord>>,
}

pub(super) struct CopilotLogsCache {
    entries: RwLock<HashMap<String, CachedCopilotLogs>>,
}

pub(super) type CopilotLogsPair = (Arc<Vec<DeathLogEntry>>, Arc<Vec<LootEvalRecord>>);

impl CopilotLogsCache {
    pub(super) fn new() -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
        }
    }

    pub(super) fn get(
        &self,
        slug: &str,
        deaths_sig: &Option<FileSig>,
        loot_sig: &Option<FileSig>,
    ) -> Option<CopilotLogsPair> {
        self.entries.read().ok().and_then(|guard| {
            let entry = guard.get(slug)?;
            (entry.deaths_sig == *deaths_sig && entry.loot_sig == *loot_sig)
                .then(|| (Arc::clone(&entry.deaths), Arc::clone(&entry.loot_evals)))
        })
    }

    pub(super) fn insert(
        &self,
        slug: String,
        deaths_sig: Option<FileSig>,
        loot_sig: Option<FileSig>,
        deaths: Arc<Vec<DeathLogEntry>>,
        loot_evals: Arc<Vec<LootEvalRecord>>,
    ) {
        if let Ok(mut guard) = self.entries.write() {
            if guard.len() >= MAX_COPILOT_LOGS_CACHE_ENTRIES {
                guard.clear();
            }
            guard.insert(
                slug,
                CachedCopilotLogs {
                    deaths_sig,
                    loot_sig,
                    deaths,
                    loot_evals,
                },
            );
        }
    }

    pub(super) fn clear(&self) {
        if let Ok(mut guard) = self.entries.write() {
            guard.clear();
        }
    }
}

fn fnv1a_feed_u64(hash: &mut u64, value: u64) {
    for b in value.to_le_bytes() {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(0x00000100000001b3);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct FileSig {
    len: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
    #[cfg(unix)]
    ino: u64,
}

pub(super) fn file_sig(path: &Path) -> Option<FileSig> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let (mtime_secs, mtime_nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
    #[cfg(unix)]
    let ino = std::os::unix::fs::MetadataExt::ino(&meta);
    Some(FileSig {
        len: meta.len(),
        mtime_secs,
        mtime_nanos,
        #[cfg(unix)]
        ino,
    })
}

pub(super) fn sibling_overrides_sig(char_dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(char_dir) else {
        return 0;
    };
    let mut items: Vec<(String, FileSig)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if matches!(name_str, "character.toml" | "spec.toml" | "live.toml") {
            continue;
        }
        let lower = name_str.to_ascii_lowercase();
        if !lower.ends_with(".toml") && !lower.ends_with(".json") {
            continue;
        }
        if let Some(sig) = file_sig(&entry.path()) {
            items.push((name_str.to_string(), sig));
        }
    }
    if items.is_empty() {
        return 0;
    }
    items.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hash: u64 = 0xcbf29ce484222325;
    for (name, sig) in items {
        for &b in name.as_bytes() {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x00000100000001b3);
        }
        fnv1a_feed_u64(&mut hash, sig.len);
        fnv1a_feed_u64(&mut hash, sig.mtime_secs);
        fnv1a_feed_u64(&mut hash, u64::from(sig.mtime_nanos));
        #[cfg(unix)]
        fnv1a_feed_u64(&mut hash, sig.ino);
    }
    hash
}

/// Lightweight checkout pool of read-only [`IndexDb`] handles eliminating SQLite mutex contention.
pub(crate) struct IndexDbPool {
    path: PathBuf,
    idle: Mutex<Vec<IndexDb>>,
}

impl IndexDbPool {
    pub(super) fn with_initial(path: PathBuf, initial: IndexDb) -> Self {
        let mut idle = Vec::with_capacity(MAX_IDLE_DB_CONNS);
        idle.push(initial);
        Self {
            path,
            idle: Mutex::new(idle),
        }
    }

    pub(crate) fn checkout(self: &Arc<Self>) -> Result<PooledIndexDb> {
        let reused = self.idle.lock().ok().and_then(|mut guard| guard.pop());
        let db = match reused {
            Some(existing) => existing,
            None => IndexDb::open_readonly(&self.path)?,
        };
        Ok(PooledIndexDb {
            pool: Arc::clone(self),
            db: Some(db),
        })
    }
}

pub(crate) struct PooledIndexDb {
    pool: Arc<IndexDbPool>,
    db: Option<IndexDb>,
}

impl Deref for PooledIndexDb {
    type Target = IndexDb;

    fn deref(&self) -> &Self::Target {
        self.db.as_ref().expect("pooled IndexDb present until Drop")
    }
}

impl Drop for PooledIndexDb {
    fn drop(&mut self) {
        if let Some(db) = self.db.take()
            && let Ok(mut guard) = self.pool.idle.lock()
            && guard.len() < MAX_IDLE_DB_CONNS
        {
            guard.push(db);
        }
    }
}

use crate::pob::OutputScalar;

use super::HeadlineStats;

pub(super) fn build_headline_stats(outputs: &BTreeMap<String, OutputScalar>) -> HeadlineStats {
    let get_f64 = |key: &str| -> Option<f64> { outputs.get(key).and_then(OutputScalar::as_f64) };
    let finite = |key: &str| -> f64 { get_f64(key).filter(|v| v.is_finite()).unwrap_or(0.0) };
    let chaos_max_hit = get_f64("ChaosMaximumHitTaken").filter(|v| v.is_finite());

    HeadlineStats {
        full_dps: finite("FullDPS"),
        total_dps: finite("TotalDPS"),
        combined_dps: finite("CombinedDPS"),
        life: finite("Life"),
        energy_shield: finite("EnergyShield"),
        mana: finite("Mana"),
        total_ehp: finite("TotalEHP"),
        phys_max_hit: finite("PhysicalMaximumHitTaken"),
        fire_max_hit: finite("FireMaximumHitTaken"),
        cold_max_hit: finite("ColdMaximumHitTaken"),
        lightning_max_hit: finite("LightningMaximumHitTaken"),
        chaos_max_hit,
        fire_res: finite("FireResist"),
        cold_res: finite("ColdResist"),
        lightning_res: finite("LightningResist"),
        chaos_res: finite("ChaosResist"),
        spirit_unreserved: finite("SpiritUnreserved"),
        mana_unreserved: finite("ManaUnreserved"),
        mana_regen: get_f64("ManaRegenRecovery")
            .or_else(|| get_f64("ManaRegen"))
            .filter(|v| v.is_finite())
            .unwrap_or(0.0),
        life_regen: get_f64("LifeRegenRecovery")
            .or_else(|| get_f64("LifeRegen"))
            .filter(|v| v.is_finite())
            .unwrap_or(0.0),
        str: finite("Str"),
        dex: finite("Dex"),
        int: finite("Int"),
        crit_chance: finite("CritChance"),
        crit_multi: finite("CritMultiplier") * 100.0,
    }
}

pub(super) fn read_recent_copilot_logs(
    paths: &crate::config::WorkspacePaths,
    cache: &CopilotLogsCache,
    clean_slug: &str,
) -> Result<(Vec<DeathLogEntry>, Vec<LootEvalRecord>)> {
    let deaths_path = crate::copilot::default_death_log_path(paths, clean_slug)?;
    let loot_path = crate::copilot::default_loot_evals_path(paths, clean_slug)?;
    let deaths_sig = file_sig(&deaths_path);
    let loot_sig = file_sig(&loot_path);
    if let Some((deaths, loot_evals)) = cache.get(clean_slug, &deaths_sig, &loot_sig) {
        return Ok(((*deaths).clone(), (*loot_evals).clone()));
    }
    let mut deaths = crate::copilot::read_death_entries(&deaths_path)?;
    deaths.reverse();
    let mut loot_evals = crate::copilot::load_loot_evals(paths, clean_slug)?;
    loot_evals.reverse();
    let deaths_arc = Arc::new(deaths);
    let loot_arc = Arc::new(loot_evals);
    cache.insert(
        clean_slug.to_string(),
        deaths_sig,
        loot_sig,
        Arc::clone(&deaths_arc),
        Arc::clone(&loot_arc),
    );
    Ok(((*deaths_arc).clone(), (*loot_arc).clone()))
}

pub(super) fn strip_braces_prefix(mut s: &str) -> &str {
    while s.starts_with('{') {
        let Some(end) = s.find('}') else {
            break;
        };
        s = s[end + 1..].trim_start();
    }
    s
}
