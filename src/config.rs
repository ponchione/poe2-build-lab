use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VendorLock {
    pub pob2: RepoPin,
    pub skilltree: RepoPin,
    pub luajit: RepoPin,
    pub luautf8: RepoPin,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepoPin {
    pub repo: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    pub rev: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamPins {
    pub pob2_rev: String,
    pub skilltree_rev: String,
    pub luajit_rev: String,
    pub luautf8_rev: String,
}

impl UpstreamPins {
    pub fn from_lock(lock: &VendorLock) -> Self {
        Self {
            pob2_rev: lock.pob2.rev.clone(),
            skilltree_rev: lock.skilltree.rev.clone(),
            luajit_rev: lock.luajit.rev.clone(),
            luautf8_rev: lock.luautf8.rev.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RuntimeManifest {
    pub luajit_rev: String,
    pub luautf8_rev: String,
    #[serde(default)]
    pub luautf8_tag: Option<String>,
    pub luajit_version: String,
    pub built_at: String,
}

#[derive(Debug, Clone)]
pub struct WorkspacePaths {
    pub root: PathBuf,
}

impl WorkspacePaths {
    pub fn discover(explicit_root: Option<&Path>) -> Result<Self> {
        if let Some(root) = explicit_root {
            let abs = fs::canonicalize(root)
                .with_context(|| format!("failed to resolve workspace root {}", root.display()))?;
            return Ok(Self { root: abs });
        }

        let mut dir = std::env::current_dir().context("failed to read current directory")?;
        loop {
            if dir.join("vendor.lock").is_file() {
                return Ok(Self { root: dir });
            }
            if !dir.pop() {
                break;
            }
        }
        bail!("could not find vendor.lock in current directory or any parent directory");
    }

    pub fn vendor_lock(&self) -> PathBuf {
        self.root.join("vendor.lock")
    }

    pub fn luajit_bin(&self) -> PathBuf {
        self.root.join(".runtime/bin/luajit")
    }

    pub fn luautf8_lib_dir(&self) -> PathBuf {
        self.root.join(".runtime/lib")
    }

    pub fn luautf8_lib(&self) -> PathBuf {
        self.luautf8_lib_dir().join("lua-utf8.so")
    }

    pub fn pob2_dir(&self) -> PathBuf {
        self.root.join("vendor").join("PathOfBuilding-PoE2")
    }

    pub fn pob2_src_dir(&self) -> PathBuf {
        self.pob2_dir().join("src")
    }

    pub fn skilltree_dir(&self) -> PathBuf {
        self.root.join("vendor").join("poe2-skilltree-export")
    }

    pub fn worker_script(&self) -> PathBuf {
        self.root.join("lua").join("pob2_worker.lua")
    }

    pub fn builds_dir(&self) -> PathBuf {
        self.root.join("builds")
    }

    pub fn web_dir(&self) -> PathBuf {
        self.root.join("web")
    }

    pub fn load_vendor_lock(&self) -> Result<VendorLock> {
        let path = self.vendor_lock();
        let text = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))
    }

    pub fn load_runtime_manifest(&self) -> Result<RuntimeManifest> {
        let path = self.root.join(".runtime/manifest.json");
        let text = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))
    }
}

/// A candidate Windows `BuildPlanner` directory discovered via WSL2 interop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WslBuildPlannerCandidate {
    pub label: String,
    pub windows_path: String,
    pub wsl_path: Option<PathBuf>,
    pub exists: bool,
    pub poe2_parent_exists: bool,
}

/// Result of probing WSL2 PowerShell interop for Windows `BuildPlanner` directories.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WslBuildPlannerDiscovery {
    pub powershell_reachable: bool,
    pub windows_user_profile: Option<String>,
    pub windows_documents: Option<String>,
    pub candidates: Vec<WslBuildPlannerCandidate>,
    pub selected: Option<WslBuildPlannerCandidate>,
    pub build_planner_exists: bool,
    pub error: Option<String>,
}

/// Pure-Rust conversion of a Windows drive path (`X:\...` or `X:/...`) into its WSL `/mnt/<x>/...`
/// mount path (deterministic and testable without `wslpath`).
pub fn pure_windows_to_wsl_path(win_path: &str) -> Option<PathBuf> {
    let trimmed = win_path.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let rest = trimmed[3..].replace('\\', "/");
        let rest = rest.trim_start_matches('/');
        let path = if rest.is_empty() {
            format!("/mnt/{drive}")
        } else {
            format!("/mnt/{drive}/{rest}")
        };
        return Some(PathBuf::from(path));
    }
    None
}

fn mnt_drive_exists(drive: char) -> bool {
    static CACHE: [OnceLock<bool>; 26] = [const { OnceLock::new() }; 26];
    let idx = (drive.to_ascii_lowercase() as u8).wrapping_sub(b'a') as usize;
    let Some(slot) = CACHE.get(idx) else {
        return false;
    };
    *slot.get_or_init(|| {
        let mount = [b'/', b'm', b'n', b't', b'/', b'a' + idx as u8];
        std::str::from_utf8(&mount).is_ok_and(|p| Path::new(p).is_dir())
    })
}

fn windows_to_wsl_path_with(
    win_path: &str,
    drive_mounted: impl FnOnce(char) -> bool,
    run_wslpath: impl FnOnce(&str) -> Option<PathBuf>,
) -> Option<PathBuf> {
    let trimmed = win_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let pure = pure_windows_to_wsl_path(trimmed);
    if let Some(ref candidate) = pure
        && drive_mounted((trimmed.as_bytes()[0] as char).to_ascii_lowercase())
    {
        return Some(candidate.clone());
    }
    run_wslpath(trimmed).or(pure)
}

fn run_wslpath_u(trimmed: &str) -> Option<PathBuf> {
    let out = Command::new("wslpath")
        .args(["-u", trimmed])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let converted = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!converted.is_empty()).then(|| PathBuf::from(converted))
}

/// Convert a Windows path (e.g. `C:\Users\name\Documents\My Games\Path of Exile 2\BuildPlanner`)
/// into its WSL `/mnt/<drive>/...` path, using the zero-subprocess [`pure_windows_to_wsl_path`]
/// fast path whenever `/mnt/<drive>` is mounted and falling back to `wslpath -u` otherwise.
pub fn windows_to_wsl_path(win_path: &str) -> Option<PathBuf> {
    windows_to_wsl_path_with(win_path, mnt_drive_exists, run_wslpath_u)
}

/// Formats a Unix timestamp (seconds since 1970-01-01T00:00:00Z) as ISO-8601 UTC
/// (`YYYY-MM-DDTHH:MM:SSZ`) using Howard Hinnant's civil-from-days conversion.
pub fn format_unix_secs_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (hour, minute, second) = (rem / 3_600, (rem % 3_600) / 60, rem % 60);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Returns the current UTC wall-clock timestamp formatted as ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn utc_now_iso8601() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_unix_secs_utc(secs)
}

/// Build deduplicated Windows `BuildPlanner` candidate paths from `%USERPROFILE%` and `MyDocuments`.
pub fn build_planner_candidates_from_roots(
    user_profile: Option<&str>,
    documents: Option<&str>,
) -> Vec<WslBuildPlannerCandidate> {
    const SUFFIX: &str = r"\My Games\Path of Exile 2\BuildPlanner";
    let mut raw: Vec<(&str, String)> = Vec::new();
    let mut push = |label, path: String| {
        if !raw.iter().any(|(_, p)| p.eq_ignore_ascii_case(&path)) {
            raw.push((label, path));
        }
    };
    if let Some(docs) = documents.map(str::trim).filter(|s| !s.is_empty()) {
        push("MyDocuments", format!("{docs}{SUFFIX}"));
    }
    if let Some(prof) = user_profile.map(str::trim).filter(|s| !s.is_empty()) {
        push(
            r"UserProfile\Documents",
            format!(r"{prof}\Documents{SUFFIX}"),
        );
        push(
            r"OneDrive\Documents",
            format!(r"{prof}\OneDrive\Documents{SUFFIX}"),
        );
    }

    raw.into_iter()
        .map(|(label, win_path)| {
            let wsl_path = windows_to_wsl_path(&win_path);
            let exists = wsl_path.as_deref().is_some_and(Path::is_dir);
            let poe2_parent_exists = wsl_path
                .as_deref()
                .and_then(Path::parent)
                .is_some_and(Path::is_dir);
            WslBuildPlannerCandidate {
                label: label.to_string(),
                windows_path: win_path,
                wsl_path,
                exists,
                poe2_parent_exists,
            }
        })
        .collect()
}

/// Select the preferred `BuildPlanner` candidate:
/// 1. First existing `BuildPlanner` directory
/// 2. First candidate whose `Path of Exile 2` parent directory exists
/// 3. First candidate with a resolved WSL path
pub fn select_best_build_planner_candidate(
    candidates: &[WslBuildPlannerCandidate],
) -> Option<&WslBuildPlannerCandidate> {
    candidates
        .iter()
        .find(|c| c.exists && c.wsl_path.is_some())
        .or_else(|| {
            candidates
                .iter()
                .find(|c| c.poe2_parent_exists && c.wsl_path.is_some())
        })
        .or_else(|| candidates.iter().find(|c| c.wsl_path.is_some()))
}

/// Probe Windows `%USERPROFILE%` and `MyDocuments` through `powershell.exe` to discover the
/// PoE 2 `BuildPlanner` directory on WSL2 hosts (shared by `doctor` and `export --install`, L3).
pub fn discover_wsl_build_planner_dir() -> WslBuildPlannerDiscovery {
    let fail = |error| WslBuildPlannerDiscovery {
        error: Some(error),
        ..Default::default()
    };
    let ps_cmd = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$u=$env:USERPROFILE; $d=[Environment]::GetFolderPath('MyDocuments'); Write-Output \"$u|$d\"",
        ])
        .output();

    let Ok(output) = ps_cmd else {
        return fail("powershell.exe not found on PATH".to_string());
    };
    if !output.status.success() {
        return fail(format!(
            "powershell.exe exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    let raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let mut parts = raw
        .splitn(2, '|')
        .map(|s| (!s.trim().is_empty()).then(|| s.trim().to_string()));
    let user_profile = parts.next().flatten();
    let documents = parts.next().flatten();

    let candidates =
        build_planner_candidates_from_roots(user_profile.as_deref(), documents.as_deref());
    let selected = select_best_build_planner_candidate(&candidates).cloned();
    let build_planner_exists = selected.as_ref().is_some_and(|c| c.exists);

    WslBuildPlannerDiscovery {
        powershell_reachable: true,
        windows_user_profile: user_profile,
        windows_documents: documents,
        candidates,
        selected,
        build_planner_exists,
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_pins_from_lock_preserves_all_revisions() {
        let pin = |rev: &str| RepoPin {
            repo: "https://example.invalid/repo.git".to_string(),
            branch: Some("main".to_string()),
            tag: None,
            rev: rev.to_string(),
        };
        let lock = VendorLock {
            pob2: pin("pob2-sha-111"),
            skilltree: pin("tree-sha-222"),
            luajit: pin("luajit-sha-333"),
            luautf8: pin("utf8-sha-444"),
        };

        let pins = UpstreamPins::from_lock(&lock);
        assert_eq!(pins.pob2_rev, "pob2-sha-111");
        assert_eq!(pins.skilltree_rev, "tree-sha-222");
        assert_eq!(pins.luajit_rev, "luajit-sha-333");
        assert_eq!(pins.luautf8_rev, "utf8-sha-444");

        let json = serde_json::to_string(&pins).expect("serialize UpstreamPins");
        let parsed: UpstreamPins = serde_json::from_str(&json).expect("deserialize UpstreamPins");
        assert_eq!(parsed, pins);
    }

    #[test]
    fn windows_to_wsl_path_uses_fast_path_for_mounted_drives_and_falls_back_cleanly() {
        let fast = windows_to_wsl_path_with(
            r"C:\Users\mitch\Documents\My Games\Path of Exile 2\BuildPlanner",
            |drive| drive == 'c',
            |_| panic!("wslpath must not run when /mnt/<drive> is mounted"),
        );
        assert_eq!(
            fast,
            Some(PathBuf::from(
                "/mnt/c/Users/mitch/Documents/My Games/Path of Exile 2/BuildPlanner"
            ))
        );

        let unmounted_with_wslpath = windows_to_wsl_path_with(
            r"D:\Games\PoE2",
            |_| false,
            |raw| {
                assert_eq!(raw, r"D:\Games\PoE2");
                Some(PathBuf::from("/custom/d/Games/PoE2"))
            },
        );
        assert_eq!(
            unmounted_with_wslpath,
            Some(PathBuf::from("/custom/d/Games/PoE2"))
        );

        let unmounted_no_wslpath = windows_to_wsl_path_with("E:/Builds", |_| false, |_| None);
        assert_eq!(unmounted_no_wslpath, Some(PathBuf::from("/mnt/e/Builds")));

        let unc = windows_to_wsl_path_with(
            r"\\wsl.localhost\Ubuntu\home\mitch",
            |_| true,
            |_| Some(PathBuf::from("/home/mitch")),
        );
        assert_eq!(unc, Some(PathBuf::from("/home/mitch")));
        assert_eq!(windows_to_wsl_path("   "), None);
        assert_eq!(format_unix_secs_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_unix_secs_utc(1_709_210_096), "2024-02-29T12:34:56Z");
    }
}
