use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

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

    pub fn runtime_dir(&self) -> PathBuf {
        self.root.join(".runtime")
    }

    pub fn luajit_bin(&self) -> PathBuf {
        self.runtime_dir().join("bin").join("luajit")
    }

    pub fn luautf8_lib_dir(&self) -> PathBuf {
        self.runtime_dir().join("lib")
    }

    pub fn luautf8_lib(&self) -> PathBuf {
        self.luautf8_lib_dir().join("lua-utf8.so")
    }

    pub fn runtime_manifest(&self) -> PathBuf {
        self.runtime_dir().join("manifest.json")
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
        let path = self.runtime_manifest();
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
        if rest.is_empty() {
            return Some(PathBuf::from(format!("/mnt/{drive}")));
        }
        return Some(PathBuf::from(format!("/mnt/{drive}/{rest}")));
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

fn windows_to_wsl_path_with<F, G>(
    win_path: &str,
    drive_mounted: F,
    run_wslpath: G,
) -> Option<PathBuf>
where
    F: FnOnce(char) -> bool,
    G: FnOnce(&str) -> Option<PathBuf>,
{
    let trimmed = win_path.trim();
    if trimmed.is_empty() {
        return None;
    }

    let pure = pure_windows_to_wsl_path(trimmed);
    if let Some(ref candidate) = pure {
        let drive = (trimmed.as_bytes()[0] as char).to_ascii_lowercase();
        if drive_mounted(drive) {
            return Some(candidate.clone());
        }
    }

    run_wslpath(trimmed).or(pure)
}

fn run_wslpath_u(trimmed: &str) -> Option<PathBuf> {
    let out = Command::new("wslpath")
        .arg("-u")
        .arg(trimmed)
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

/// Build deduplicated Windows `BuildPlanner` candidate paths from `%USERPROFILE%` and `MyDocuments`.
pub fn build_planner_candidates_from_roots(
    user_profile: Option<&str>,
    documents: Option<&str>,
) -> Vec<WslBuildPlannerCandidate> {
    let mut raw_candidates: Vec<(String, String)> = Vec::new();
    if let Some(docs) = documents.map(str::trim).filter(|s| !s.is_empty()) {
        raw_candidates.push((
            "MyDocuments".to_string(),
            format!("{docs}\\My Games\\Path of Exile 2\\BuildPlanner"),
        ));
    }
    if let Some(prof) = user_profile.map(str::trim).filter(|s| !s.is_empty()) {
        let default_docs = format!("{prof}\\Documents\\My Games\\Path of Exile 2\\BuildPlanner");
        if !raw_candidates
            .iter()
            .any(|(_, p)| p.eq_ignore_ascii_case(&default_docs))
        {
            raw_candidates.push(("UserProfile\\Documents".to_string(), default_docs));
        }
        let onedrive_docs =
            format!("{prof}\\OneDrive\\Documents\\My Games\\Path of Exile 2\\BuildPlanner");
        if !raw_candidates
            .iter()
            .any(|(_, p)| p.eq_ignore_ascii_case(&onedrive_docs))
        {
            raw_candidates.push(("OneDrive\\Documents".to_string(), onedrive_docs));
        }
    }

    raw_candidates
        .into_iter()
        .map(|(label, win_path)| {
            let wsl_path = windows_to_wsl_path(&win_path);
            let exists = wsl_path.as_deref().is_some_and(Path::is_dir);
            let poe2_parent_exists = wsl_path
                .as_deref()
                .and_then(Path::parent)
                .is_some_and(Path::is_dir);
            WslBuildPlannerCandidate {
                label,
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
    let ps_cmd = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$u=$env:USERPROFILE; $d=[Environment]::GetFolderPath('MyDocuments'); Write-Output \"$u|$d\"",
        ])
        .output();

    let Ok(output) = ps_cmd else {
        return WslBuildPlannerDiscovery {
            powershell_reachable: false,
            windows_user_profile: None,
            windows_documents: None,
            candidates: Vec::new(),
            selected: None,
            build_planner_exists: false,
            error: Some("powershell.exe not found on PATH".to_string()),
        };
    };

    if !output.status.success() {
        return WslBuildPlannerDiscovery {
            powershell_reachable: false,
            windows_user_profile: None,
            windows_documents: None,
            candidates: Vec::new(),
            selected: None,
            build_planner_exists: false,
            error: Some(format!(
                "powershell.exe exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )),
        };
    }

    let raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let mut parts = raw.splitn(2, '|');
    let user_profile = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let documents = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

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
    }
}
