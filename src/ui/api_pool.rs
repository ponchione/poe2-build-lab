use std::collections::BTreeMap;
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use anyhow::Result;

use crate::buildspec::{LoadedBuildSpec, load_buildspec_input};
use crate::config::WorkspacePaths;
use crate::db::IndexDb;
use crate::guardrails::{MilestoneProfile, has_sibling_milestone_override};

const MAX_IDLE_DB_CONNS: usize = 8;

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

pub(super) fn load_overview_spec(
    spec_path: &Path,
    effective_milestone: &str,
    ms_profile: &MilestoneProfile,
    paths: &WorkspacePaths,
) -> Result<LoadedBuildSpec> {
    let spec_path_str = spec_path.display().to_string();
    let has_override = has_sibling_milestone_override(spec_path, effective_milestone);
    let mut loaded = load_buildspec_input(
        &spec_path_str,
        has_override.then_some(effective_milestone),
        Some(paths),
    )?;
    if !has_override {
        loaded.milestone = effective_milestone.to_string();
        loaded.milestone_context = ms_profile.to_milestone_context();
    }
    Ok(loaded)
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

pub(super) fn strip_braces_prefix(mut s: &str) -> &str {
    while s.starts_with('{') {
        let Some(end) = s.find('}') else {
            break;
        };
        s = s[end + 1..].trim_start();
    }
    s
}
