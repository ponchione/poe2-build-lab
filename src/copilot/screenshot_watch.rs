use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};

use crate::character::store::is_windows_reserved_device_name;
use crate::character::{character_dir, validate_slug};
use crate::config::{
    WorkspacePaths, build_planner_candidates_from_roots, discover_wsl_build_planner_dir,
    pure_windows_to_wsl_path, select_best_build_planner_candidate,
};

pub const SCREENSHOTS_DIR_ENV: &str = "POE2LAB_SCREENSHOTS_DIR";
pub const MAX_DEATH_SCREENSHOT_BYTES: u64 = 16 * 1024 * 1024;
pub const DEATH_SCREENSHOT_WINDOW_SECS: u64 = 60;
pub const DEATH_SCREENSHOTS_SUBDIR: &str = "death_screenshots";

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const PNG_IEND_TAG: &[u8; 4] = b"IEND";

/// Captured `F8` Death Summary screenshot copied into `builds/<slug>/death_screenshots/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedDeathScreenshot {
    pub slug: String,
    pub death_id: String,
    pub screenshot_file: String,
    pub stored_path: PathBuf,
    pub source_path: PathBuf,
    pub bytes: usize,
}

/// Validate a PoE 2 `F8` screenshot filename (`screenshot-*.png`, single segment, no traversal).
pub fn is_poe2_screenshot_filename(name: &str) -> bool {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    lower.starts_with("screenshot-")
        && lower.ends_with(".png")
        && lower.len() > "screenshot-.png".len()
}

/// Strictly validate a `death_id` before using it as a single-segment PNG filename stem.
pub fn validate_death_id_filename(death_id: &str) -> Result<String> {
    let trimmed = death_id.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        bail!("invalid death_id '{death_id}': must be 1..=128 characters");
    }
    if trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        bail!("invalid death_id '{death_id}': path traversal is forbidden");
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        bail!("invalid death_id '{death_id}': contains unsupported characters");
    }
    if is_windows_reserved_device_name(trimmed) {
        bail!("invalid death_id '{death_id}': Windows reserved name");
    }
    Ok(trimmed.to_string())
}

/// Verify PNG signature, complete `IEND` chunk trailer, and size ceiling.
pub fn validate_png_bytes(bytes: &[u8]) -> Result<()> {
    if bytes.len() < 20 {
        bail!("screenshot PNG is truncated ({} bytes)", bytes.len());
    }
    if bytes.len() as u64 > MAX_DEATH_SCREENSHOT_BYTES {
        bail!(
            "screenshot PNG exceeds maximum size ({} > {} bytes)",
            bytes.len(),
            MAX_DEATH_SCREENSHOT_BYTES
        );
    }
    if !bytes.starts_with(PNG_MAGIC) {
        bail!("file is not a valid PNG image (bad magic header)");
    }
    let iend_start = bytes.len() - 8;
    if &bytes[iend_start..iend_start + 4] != PNG_IEND_TAG {
        bail!("screenshot PNG is incomplete (missing IEND trailer)");
    }
    Ok(())
}

/// Directory storing captured Death Recap screenshots for `slug` (`builds/<slug>/death_screenshots`).
pub fn death_screenshots_dir(paths: &WorkspacePaths, slug: &str) -> Result<PathBuf> {
    let clean_slug = validate_slug(slug)?;
    Ok(character_dir(paths, &clean_slug)?.join(DEATH_SCREENSHOTS_SUBDIR))
}

/// Resolve and containment-check an existing stored PNG screenshot for `(slug, death_id)`.
pub fn resolve_safe_death_screenshot_path(
    paths: &WorkspacePaths,
    slug: &str,
    death_id: &str,
) -> Result<PathBuf> {
    let clean_slug = validate_slug(slug)?;
    let clean_id = validate_death_id_filename(death_id)?;
    let dir = death_screenshots_dir(paths, &clean_slug)?;
    let candidate = dir.join(format!("{clean_id}.png"));
    if !candidate.is_file() {
        bail!("death screenshot not found for '{clean_slug}/{clean_id}'");
    }
    let canon_dir = fs::canonicalize(&dir)
        .with_context(|| format!("failed to canonicalize {}", dir.display()))?;
    let canon_file = fs::canonicalize(&candidate)
        .with_context(|| format!("failed to canonicalize {}", candidate.display()))?;
    if !canon_file.starts_with(&canon_dir) {
        bail!("refusing to access screenshot outside {}", dir.display());
    }
    Ok(canon_file)
}

/// Copy and validate a PoE 2 `F8` screenshot PNG into `builds/<slug>/death_screenshots/<death_id>.png`.
pub fn capture_screenshot_file_for_death(
    paths: &WorkspacePaths,
    slug: &str,
    death_id: &str,
    src_path: &Path,
) -> Result<CapturedDeathScreenshot> {
    let clean_slug = validate_slug(slug)?;
    let clean_id = validate_death_id_filename(death_id)?;
    let meta = fs::metadata(src_path)
        .with_context(|| format!("failed to stat screenshot {}", src_path.display()))?;
    if !meta.is_file() {
        bail!(
            "screenshot path {} is not a regular file",
            src_path.display()
        );
    }
    if meta.len() > MAX_DEATH_SCREENSHOT_BYTES {
        bail!(
            "screenshot {} exceeds maximum size ({} > {} bytes)",
            src_path.display(),
            meta.len(),
            MAX_DEATH_SCREENSHOT_BYTES
        );
    }
    let bytes = fs::read(src_path)
        .with_context(|| format!("failed to read screenshot {}", src_path.display()))?;
    validate_png_bytes(&bytes)?;

    let dest_dir = death_screenshots_dir(paths, &clean_slug)?;
    fs::create_dir_all(&dest_dir)
        .with_context(|| format!("failed to create {}", dest_dir.display()))?;
    let filename = format!("{clean_id}.png");
    let dest_path = dest_dir.join(&filename);
    let tmp_path = dest_dir.join(format!(".{clean_id}.{}.tmp", std::process::id()));
    fs::write(&tmp_path, &bytes)
        .with_context(|| format!("failed to write temp screenshot {}", tmp_path.display()))?;
    fs::rename(&tmp_path, &dest_path).with_context(|| {
        let _ = fs::remove_file(&tmp_path);
        format!("failed to finalize screenshot {}", dest_path.display())
    })?;

    Ok(CapturedDeathScreenshot {
        slug: clean_slug,
        death_id: clean_id,
        screenshot_file: filename,
        stored_path: dest_path,
        source_path: src_path.to_path_buf(),
        bytes: bytes.len(),
    })
}

/// Auto-discover `Documents\My Games\Path of Exile 2\Screenshots` on WSL2, respecting `POE2LAB_SCREENSHOTS_DIR`.
pub fn discover_screenshots_dir(explicit: Option<&Path>) -> Option<PathBuf> {
    let env_val = std::env::var(SCREENSHOTS_DIR_ENV).ok();
    discover_screenshots_dir_with(explicit, env_val.as_deref())
}

/// Deterministic, override-injectable version of [`discover_screenshots_dir`].
pub fn discover_screenshots_dir_with(
    explicit: Option<&Path>,
    env_override: Option<&str>,
) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        return dir.is_dir().then(|| dir.to_path_buf());
    }
    if let Some(raw) = env_override.map(str::trim).filter(|s| !s.is_empty()) {
        let path = pure_windows_to_wsl_path(raw).unwrap_or_else(|| PathBuf::from(raw));
        return path.is_dir().then_some(path);
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let candidates = build_planner_candidates_from_roots(Some(&profile), None);
        if let Some(selected) = select_best_build_planner_candidate(&candidates)
            && let Some(parent) = selected.wsl_path.as_deref().and_then(Path::parent)
        {
            let shots = parent.join("Screenshots");
            if shots.is_dir() {
                return Some(shots);
            }
        }
    }
    let discovery = discover_wsl_build_planner_dir();
    if let Some(selected) = discovery.selected
        && let Some(parent) = selected.wsl_path.as_deref().and_then(Path::parent)
    {
        let shots = parent.join("Screenshots");
        if shots.is_dir() {
            return Some(shots);
        }
    }
    None
}

fn snapshot_screenshot_names(dir: &Path) -> HashSet<String> {
    let mut names = HashSet::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return names;
    };
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else {
            continue;
        };
        if is_poe2_screenshot_filename(name) {
            names.insert(name.to_ascii_lowercase());
        }
    }
    names
}

struct ArmedScreenshotWindow {
    slug: String,
    death_id: String,
    screenshots_dir: PathBuf,
    armed_at: Instant,
    armed_wall: SystemTime,
    window: Duration,
    baseline_names: HashSet<String>,
}

/// Single-slot timed watcher that captures a newly created `F8` screenshot after `PlayerSlain`.
#[derive(Default)]
pub struct DeathScreenshotWatcher {
    armed: Option<ArmedScreenshotWindow>,
}

impl DeathScreenshotWatcher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_armed(&self) -> bool {
        self.armed.is_some()
    }

    pub fn disarm(&mut self) {
        self.armed = None;
    }

    pub fn arm(
        &mut self,
        slug: String,
        death_id: String,
        screenshots_dir: PathBuf,
        window: Duration,
    ) {
        let baseline_names = snapshot_screenshot_names(&screenshots_dir);
        self.armed = Some(ArmedScreenshotWindow {
            slug,
            death_id,
            screenshots_dir,
            armed_at: Instant::now(),
            armed_wall: SystemTime::now(),
            window,
            baseline_names,
        });
    }

    /// Poll the armed `Screenshots/` folder; copies and disarms on the first valid new `screenshot-*.png`.
    pub fn poll_capture(
        &mut self,
        paths: &WorkspacePaths,
    ) -> Result<Option<CapturedDeathScreenshot>> {
        let Some(arm) = self.armed.as_ref() else {
            return Ok(None);
        };
        if arm.armed_at.elapsed() > arm.window {
            self.armed = None;
            return Ok(None);
        }

        let Ok(read_dir) = fs::read_dir(&arm.screenshots_dir) else {
            return Ok(None);
        };
        let mut candidates: Vec<(SystemTime, PathBuf)> = Vec::new();
        for entry in read_dir.flatten() {
            let fname = entry.file_name();
            let Some(name) = fname.to_str() else {
                continue;
            };
            if !is_poe2_screenshot_filename(name) {
                continue;
            }
            if arm.baseline_names.contains(&name.to_ascii_lowercase()) {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() || meta.len() < 20 || meta.len() > MAX_DEATH_SCREENSHOT_BYTES {
                continue;
            }
            let mtime = meta.modified().unwrap_or(arm.armed_wall);
            candidates.push((mtime, path));
        }

        candidates.sort_by_key(|(mtime, _)| *mtime);
        for (_, cand_path) in candidates.into_iter().rev() {
            match capture_screenshot_file_for_death(paths, &arm.slug, &arm.death_id, &cand_path) {
                Ok(captured) => {
                    self.armed = None;
                    return Ok(Some(captured));
                }
                Err(_) => continue,
            }
        }
        Ok(None)
    }
}
