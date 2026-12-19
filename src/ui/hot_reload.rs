use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tracing::{debug, info, warn};

use crate::db::skilltree_data_path;
use crate::ingest::default_game_assets_dir;

use super::api::AppState;

const HOT_RELOAD_POLL_MS: u64 = 250;
const HOT_RELOAD_SLEEP_STEP_MS: u64 = 50;

static BOOT_SEQ: AtomicU64 = AtomicU64::new(1);

/// SSE payload emitted on `hot_reload` when watched frontend, build, or game asset files change.
#[derive(Debug, Clone, Serialize)]
pub struct HotReloadEvent {
    pub kind: String,
    pub rev: u64,
    pub boot_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
}

pub(crate) fn generate_boot_id() -> (String, u64) {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(1);
    let seq = BOOT_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let boot_id = format!("b-{millis:x}-{pid:x}-{seq:x}");
    let rev = millis.max(1);
    (boot_id, rev)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
}

fn stamp_file(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let (mtime_secs, mtime_nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
    Some(FileStamp {
        len: meta.len(),
        mtime_secs,
        mtime_nanos,
    })
}

fn scan_web_dir(root: &Path, dir: &Path, out: &mut BTreeMap<String, FileStamp>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            scan_web_dir(root, &path, out);
        } else if ft.is_file() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if name_str.ends_with(".test.mjs") || name_str.starts_with('.') {
                continue;
            }
            if let Ok(rel) = path.strip_prefix(root)
                && let Some(stamp) = stamp_file(&path)
            {
                out.insert(rel.to_string_lossy().replace('\\', "/"), stamp);
            }
        }
    }
}

fn snapshot_web(web_dir: &Path) -> BTreeMap<String, FileStamp> {
    let mut out = BTreeMap::new();
    if web_dir.is_dir() {
        scan_web_dir(web_dir, web_dir, &mut out);
    }
    out
}

fn snapshot_builds(builds_dir: &Path) -> BTreeMap<String, FileStamp> {
    let mut out = BTreeMap::new();
    if !builds_dir.is_dir() {
        return out;
    }
    let active_file = builds_dir.join(".active");
    if let Some(stamp) = stamp_file(&active_file) {
        out.insert(".active".to_string(), stamp);
    }
    let Ok(entries) = fs::read_dir(builds_dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let slug = entry.file_name().to_string_lossy().into_owned();
        if slug.starts_with('.') {
            continue;
        }
        let Ok(files) = fs::read_dir(entry.path()) else {
            continue;
        };
        for file in files.flatten() {
            let fname = file.file_name().to_string_lossy().into_owned();
            let lower = fname.to_ascii_lowercase();
            if !(lower.ends_with(".toml") || lower.ends_with(".json") || lower.ends_with(".jsonl"))
            {
                continue;
            }
            if let Some(stamp) = stamp_file(&file.path()) {
                out.insert(format!("{slug}/{fname}"), stamp);
            }
        }
    }
    out
}

fn snapshot_assets_and_profiles(state: &AppState) -> BTreeMap<String, FileStamp> {
    let mut out = BTreeMap::new();
    let manifest = default_game_assets_dir(&state.paths).join("manifest.json");
    if let Some(stamp) = stamp_file(&manifest) {
        out.insert("game-assets/manifest.json".to_string(), stamp);
    }
    let tree_json = skilltree_data_path(&state.paths);
    if let Some(stamp) = stamp_file(&tree_json) {
        out.insert("skilltree/data.json".to_string(), stamp);
    }
    let profiles_dir = state.paths.root.join("profiles");
    if let Ok(entries) = fs::read_dir(&profiles_dir) {
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().into_owned();
            if fname.ends_with(".toml")
                && let Some(stamp) = stamp_file(&entry.path())
            {
                out.insert(format!("profiles/{fname}"), stamp);
            }
        }
    }
    out
}

fn classify_web_changes(diff: &[String]) -> &'static str {
    if diff.iter().all(|p| p.ends_with(".css")) {
        "css"
    } else {
        "web"
    }
}

fn diff_snapshots(
    prev: &BTreeMap<String, FileStamp>,
    next: &BTreeMap<String, FileStamp>,
) -> Vec<String> {
    let mut changed = Vec::new();
    for (k, v) in next {
        if prev.get(k) != Some(v) {
            changed.push(k.clone());
        }
    }
    for k in prev.keys() {
        if !next.contains_key(k) {
            changed.push(k.clone());
        }
    }
    changed
}

fn sleep_interruptible(stop_flag: &std::sync::atomic::AtomicBool, total_ms: u64) -> bool {
    let mut slept = 0u64;
    while slept < total_ms {
        if stop_flag.load(Ordering::Relaxed) {
            return false;
        }
        let step = HOT_RELOAD_SLEEP_STEP_MS.min(total_ms - slept);
        thread::sleep(Duration::from_millis(step));
        slept += step;
    }
    !stop_flag.load(Ordering::Relaxed)
}

/// Tracks server-initiated `builds/` mutations so the hot-reload file watcher only emits
/// `hot_reload` (`kind: "data"`) events for external edits and never races with API handlers.
pub(crate) struct HotReloadBuildsGate {
    builds_dir: PathBuf,
    in_flight: AtomicUsize,
    snapshot: Mutex<BTreeMap<String, FileStamp>>,
}

pub(crate) struct InternalBuildWriteGuard {
    gate: Arc<HotReloadBuildsGate>,
}

impl HotReloadBuildsGate {
    pub(crate) fn new(builds_dir: PathBuf) -> Self {
        let initial = snapshot_builds(&builds_dir);
        Self {
            builds_dir,
            in_flight: AtomicUsize::new(0),
            snapshot: Mutex::new(initial),
        }
    }

    pub(crate) fn begin_internal_write(self: &Arc<Self>) -> InternalBuildWriteGuard {
        self.in_flight.fetch_add(1, Ordering::AcqRel);
        let _barrier = self.snapshot.lock();
        InternalBuildWriteGuard {
            gate: Arc::clone(self),
        }
    }

    fn poll_external_diff(&self) -> Vec<String> {
        let Ok(mut snap) = self.snapshot.lock() else {
            return Vec::new();
        };
        if self.in_flight.load(Ordering::Acquire) > 0 {
            return Vec::new();
        }
        let next = snapshot_builds(&self.builds_dir);
        let diff = diff_snapshots(&snap, &next);
        if !diff.is_empty() {
            *snap = next;
        }
        diff
    }

    fn reset_snapshot(&self) {
        if let Ok(mut snap) = self.snapshot.lock() {
            *snap = snapshot_builds(&self.builds_dir);
        }
    }
}

impl Drop for InternalBuildWriteGuard {
    fn drop(&mut self) {
        if let Ok(mut snap) = self.gate.snapshot.lock() {
            *snap = snapshot_builds(&self.gate.builds_dir);
        }
        self.gate.in_flight.fetch_sub(1, Ordering::Release);
    }
}

/// Spawn a lightweight background file-watcher thread that invalidates server caches and pushes
/// `hot_reload` SSE events whenever `web/`, `builds/`, `profiles/`, or game assets change.
pub(crate) fn start_hot_reload_watcher(state: Arc<AppState>) {
    let stop_flag = state.companion.stop_flag();
    let web_dir = state.paths.web_dir();

    let mut prev_web = snapshot_web(&web_dir);
    state.builds_gate.reset_snapshot();
    let mut prev_assets = snapshot_assets_and_profiles(&state);

    let state_bg = Arc::clone(&state);
    let handle = thread::Builder::new()
        .name("poe2lab-hot-reload".to_string())
        .spawn(move || {
            while sleep_interruptible(&stop_flag, HOT_RELOAD_POLL_MS) {
                let next_web = snapshot_web(&web_dir);
                let web_diff = diff_snapshots(&prev_web, &next_web);
                if !web_diff.is_empty() {
                    prev_web = next_web;
                    state_bg.web_cache.clear();
                    let rev = state_bg.companion.bump_asset_rev();
                    let kind = classify_web_changes(&web_diff);
                    debug!(target: "poe2lab::hot_reload", kind, rev, ?web_diff, "web change detected");
                    state_bg.companion.broadcast_json(
                        "hot_reload",
                        &HotReloadEvent {
                            kind: kind.to_string(),
                            rev,
                            boot_id: state_bg.companion.boot_id().to_string(),
                            slug: None,
                            paths: web_diff,
                        },
                    );
                }

                let next_assets = snapshot_assets_and_profiles(&state_bg);
                let asset_diff = diff_snapshots(&prev_assets, &next_assets);
                if !asset_diff.is_empty() {
                    prev_assets = next_assets;
                    let needs_resource_reload = asset_diff
                        .iter()
                        .any(|p| p.starts_with("profiles/") || p == "skilltree/data.json");
                    if needs_resource_reload
                        && let Err(err) = state_bg.reload_static_resources()
                    {
                        warn!(target: "poe2lab::hot_reload", error = %err, "failed to reload static resources");
                    }
                    state_bg.clear_asset_and_query_caches();
                    let rev = state_bg.companion.bump_asset_rev();
                    info!(target: "poe2lab::hot_reload", rev, ?asset_diff, "asset/profile change detected");
                    state_bg.companion.broadcast_json(
                        "hot_reload",
                        &HotReloadEvent {
                            kind: "assets".to_string(),
                            rev,
                            boot_id: state_bg.companion.boot_id().to_string(),
                            slug: None,
                            paths: asset_diff,
                        },
                    );
                }

                let build_diff = state_bg.builds_gate.poll_external_diff();
                if !build_diff.is_empty() {
                    let mut touched_slugs: BTreeSet<String> = BTreeSet::new();
                    for rel in &build_diff {
                        if let Some((slug, _)) = rel.split_once('/') {
                            touched_slugs.insert(slug.to_string());
                        }
                    }
                    for slug in &touched_slugs {
                        state_bg.invalidate_overview_cache_slug(slug);
                    }
                    state_bg.clear_preview_and_logs_caches();
                    let rev = state_bg.companion.bump_asset_rev();
                    let single_slug = (touched_slugs.len() == 1)
                        .then(|| touched_slugs.iter().next().cloned())
                        .flatten();
                    debug!(target: "poe2lab::hot_reload", rev, slug = ?single_slug, ?build_diff, "build data change detected");
                    state_bg.companion.broadcast_json(
                        "hot_reload",
                        &HotReloadEvent {
                            kind: "data".to_string(),
                            rev,
                            boot_id: state_bg.companion.boot_id().to_string(),
                            slug: single_slug,
                            paths: build_diff,
                        },
                    );
                }
            }
        });

    if let Ok(h) = handle {
        state.companion.register_thread(h);
    }
}

/// Prewarm passive tree geometry and process-wide read-only SQLite caches on a background thread.
pub fn prewarm_ui_caches(
    paths: &crate::config::WorkspacePaths,
    res: &super::api::LoadedGameResources,
    active_character: Option<String>,
) {
    let target = active_character
        .and_then(|slug| crate::character::load_character(paths, &slug).ok())
        .map(|prof| (prof.class, prof.ascendancy))
        .or_else(|| {
            crate::character::list_characters(paths, false)
                .ok()
                .and_then(|chars| chars.into_iter().next())
                .map(|summary| (summary.class, summary.ascendancy))
        });
    if let Some((class_name, asc_opt)) = target {
        let _ =
            res.geometry_cache
                .get_or_build_encoded(&res.graph, &class_name, asc_opt.as_deref());
    }
    if let Ok(db) = res.db_pool.checkout() {
        super::skill_roadmap_index::prewarm_gem_meta_index(&db);
        super::skill_roadmap_options_catalog::prewarm_optional_catalog(&db);
        let _ = super::tree_progression_schedule::load_quest_point_grants(&db);
        let _ = crate::guardrails::db_cache::prewarm_readonly_caches(&db);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hot_reload_snapshots_detect_and_classify_web_and_css_edits() {
        let dir = tempfile::TempDir::new().unwrap();
        let web_dir = dir.path().join("web");
        std::fs::create_dir_all(&web_dir).unwrap();
        std::fs::write(web_dir.join("styles.css"), "body { color: red; }").unwrap();
        std::fs::write(web_dir.join("app.js"), "export const v = 1;").unwrap();

        let snap1 = snapshot_web(&web_dir);
        assert_eq!(diff_snapshots(&snap1, &snap1), Vec::<String>::new());

        std::fs::write(
            web_dir.join("styles.css"),
            "body { color: blue; padding: 1px; }",
        )
        .unwrap();
        let snap2 = snapshot_web(&web_dir);
        let diff_css = diff_snapshots(&snap1, &snap2);
        assert_eq!(diff_css, vec!["styles.css".to_string()]);
        assert_eq!(classify_web_changes(&diff_css), "css");

        std::fs::write(web_dir.join("app.js"), "export const v = 200;").unwrap();
        let snap3 = snapshot_web(&web_dir);
        let diff_js = diff_snapshots(&snap2, &snap3);
        assert_eq!(diff_js, vec!["app.js".to_string()]);
        assert_eq!(classify_web_changes(&diff_js), "web");
    }
}
