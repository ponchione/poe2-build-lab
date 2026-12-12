use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::WorkspacePaths;

/// Environment variable overriding the Windows `BuildPlanner` install path.
pub const BUILD_PLANNER_DIR_ENV: &str = "POE2LAB_BUILD_PLANNER_DIR";

/// Optional workspace config file (`<workspace>/poe2lab.toml`) supporting `build_planner_dir`.
pub const WORKSPACE_CONFIG_FILENAME: &str = "poe2lab.toml";

#[derive(Debug, Error)]
pub enum InstallError {
    #[error(
        "could not resolve Windows BuildPlanner directory ({reason}); set {BUILD_PLANNER_DIR_ENV}, configure `[export].build_planner_dir` in {WORKSPACE_CONFIG_FILENAME}, or pass --install-dir"
    )]
    ResolutionFailed { reason: String },

    #[error("failed to read workspace config {path}: {source}")]
    ConfigRead {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to parse workspace config {path}: {message}")]
    ConfigParse { path: PathBuf, message: String },

    #[error(
        "BuildPlanner directory does not exist: {} (resolved via {}). Launch Path of Exile 2 once or re-run with --create to create it.",
        path.display(),
        source_label
    )]
    DirectoryMissing {
        path: PathBuf,
        source_label: String,
    },

    #[error("BuildPlanner target path exists but is not a directory: {}", path.display())]
    NotADirectory { path: PathBuf },

    #[error("failed to create BuildPlanner directory {}: {source}", path.display())]
    CreateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to copy {from} -> {to}: {source}")]
    CopyFile {
        from: PathBuf,
        to: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// How the `BuildPlanner` install target directory was resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallPathSource {
    CliFlag,
    EnvVar,
    WorkspaceConfig,
    WslPowershell,
    UserProfileEnv,
}

impl InstallPathSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::CliFlag => "cli_flag",
            Self::EnvVar => "env_var",
            Self::WorkspaceConfig => "workspace_config",
            Self::WslPowershell => "wsl_powershell",
            Self::UserProfileEnv => "userprofile_env",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedInstallDir {
    pub path: PathBuf,
    pub source: InstallPathSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledFileRecord {
    pub filename: String,
    pub source_path: String,
    pub destination_path: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallReport {
    pub target_dir: String,
    pub resolution_source: InstallPathSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_path: Option<String>,
    pub created_dir: bool,
    pub installed_files: Vec<InstalledFileRecord>,
}

#[derive(Debug, Deserialize)]
struct WorkspaceExportConfigFile {
    #[serde(default)]
    build_planner_dir: Option<String>,
    #[serde(default)]
    export: Option<WorkspaceExportSection>,
}

#[derive(Debug, Deserialize)]
struct WorkspaceExportSection {
    #[serde(default)]
    build_planner_dir: Option<String>,
}

/// Convert a Windows path such as `C:\Users\mitch\Documents\My Games\Path of Exile 2\BuildPlanner`
/// or `C:/Users/...` into its WSL `/mnt/<drive>/...` mount path.
///
/// Uses `wslpath -u` when available and falls back to pure-Rust drive-letter conversion.
pub fn windows_to_wsl_path(win_path: &str) -> Option<PathBuf> {
    let trimmed = win_path.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Ok(out) = Command::new("wslpath").arg("-u").arg(trimmed).output()
        && out.status.success()
    {
        let converted = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !converted.is_empty() {
            return Some(PathBuf::from(converted));
        }
    }

    pure_windows_to_wsl_path(trimmed)
}

/// Pure-Rust conversion of `X:\...` or `X:/...` into `/mnt/<x>/...` (testable without `wslpath`).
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

/// Normalize a user-supplied install directory string (accepting either POSIX `/mnt/c/...`
/// or Windows `C:\...` syntax).
pub fn normalize_install_path(raw: &str) -> (PathBuf, Option<String>) {
    let trimmed = raw.trim();
    if pure_windows_to_wsl_path(trimmed).is_some() {
        let wsl = windows_to_wsl_path(trimmed)
            .or_else(|| pure_windows_to_wsl_path(trimmed))
            .expect("drive-prefixed path always converts");
        (wsl, Some(trimmed.to_string()))
    } else {
        (PathBuf::from(trimmed), None)
    }
}

/// Read an optional `build_planner_dir` override from `<workspace>/poe2lab.toml`.
pub fn load_config_build_planner_dir(
    workspace_root: &Path,
) -> Result<Option<(PathBuf, Option<String>)>, InstallError> {
    let cfg_path = workspace_root.join(WORKSPACE_CONFIG_FILENAME);
    if !cfg_path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&cfg_path).map_err(|source| InstallError::ConfigRead {
        path: cfg_path.clone(),
        source,
    })?;
    let parsed: WorkspaceExportConfigFile =
        toml::from_str(&text).map_err(|e| InstallError::ConfigParse {
            path: cfg_path,
            message: e.to_string(),
        })?;
    let raw = parsed
        .export
        .and_then(|s| s.build_planner_dir)
        .or(parsed.build_planner_dir)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    Ok(raw.map(|r| normalize_install_path(&r)))
}

/// Resolve the target Windows `BuildPlanner` directory (§6.7, §8 Q12):
/// 1. Explicit CLI `--install-dir` override
/// 2. `POE2LAB_BUILD_PLANNER_DIR` environment variable
/// 3. `<workspace>/poe2lab.toml` (`[export].build_planner_dir` or top-level `build_planner_dir`)
/// 4. WSL2 `powershell.exe` discovery (`MyDocuments` / `%USERPROFILE%\Documents` / `OneDrive\Documents`)
/// 5. `USERPROFILE` environment variable fallback
pub fn resolve_build_planner_dir(
    paths: &WorkspacePaths,
    explicit_dir: Option<&Path>,
) -> Result<ResolvedInstallDir, InstallError> {
    // 1. Explicit CLI flag
    if let Some(dir) = explicit_dir {
        let (norm, win) = normalize_install_path(&dir.to_string_lossy());
        return Ok(ResolvedInstallDir {
            path: norm,
            source: InstallPathSource::CliFlag,
            windows_path: win,
        });
    }

    // 2. Environment variable override
    if let Ok(env_val) = std::env::var(BUILD_PLANNER_DIR_ENV) {
        let trimmed = env_val.trim();
        if !trimmed.is_empty() {
            let (norm, win) = normalize_install_path(trimmed);
            return Ok(ResolvedInstallDir {
                path: norm,
                source: InstallPathSource::EnvVar,
                windows_path: win,
            });
        }
    }

    // 3. Workspace config override (`poe2lab.toml`)
    if let Some((norm, win)) = load_config_build_planner_dir(&paths.root)? {
        return Ok(ResolvedInstallDir {
            path: norm,
            source: InstallPathSource::WorkspaceConfig,
            windows_path: win,
        });
    }

    // 4. Automatic WSL2 discovery via `powershell.exe`
    if let Some(resolved) = discover_via_powershell() {
        return Ok(resolved);
    }

    // 5. Fallback via `USERPROFILE` env var
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let trimmed = profile.trim();
        if !trimmed.is_empty() {
            let win_path =
                format!("{trimmed}\\Documents\\My Games\\Path of Exile 2\\BuildPlanner");
            if let Some(wsl) = windows_to_wsl_path(&win_path) {
                return Ok(ResolvedInstallDir {
                    path: wsl,
                    source: InstallPathSource::UserProfileEnv,
                    windows_path: Some(win_path),
                });
            }
        }
    }

    Err(InstallError::ResolutionFailed {
        reason: "powershell.exe did not return %USERPROFILE% / MyDocuments and no override is set"
            .to_string(),
    })
}

fn discover_via_powershell() -> Option<ResolvedInstallDir> {
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$u=$env:USERPROFILE; $d=[Environment]::GetFolderPath('MyDocuments'); Write-Output \"$u|$d\"",
        ])
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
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

    let mut raw_candidates: Vec<String> = Vec::new();
    if let Some(docs) = &documents {
        raw_candidates.push(format!("{docs}\\My Games\\Path of Exile 2\\BuildPlanner"));
    }
    if let Some(prof) = &user_profile {
        let default_docs = format!("{prof}\\Documents\\My Games\\Path of Exile 2\\BuildPlanner");
        if !raw_candidates
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&default_docs))
        {
            raw_candidates.push(default_docs);
        }
        let onedrive_docs =
            format!("{prof}\\OneDrive\\Documents\\My Games\\Path of Exile 2\\BuildPlanner");
        if !raw_candidates
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&onedrive_docs))
        {
            raw_candidates.push(onedrive_docs);
        }
    }

    let mut converted: Vec<(String, PathBuf)> = Vec::new();
    for win_path in raw_candidates {
        if let Some(wsl) = windows_to_wsl_path(&win_path) {
            converted.push((win_path, wsl));
        }
    }

    // Prefer an existing BuildPlanner directory, then one whose `Path of Exile 2` parent exists,
    // then the first candidate (MyDocuments).
    let chosen = converted
        .iter()
        .find(|(_, p)| p.is_dir())
        .or_else(|| {
            converted
                .iter()
                .find(|(_, p)| p.parent().is_some_and(Path::is_dir))
        })
        .or_else(|| converted.first())?;

    Some(ResolvedInstallDir {
        path: chosen.1.clone(),
        source: InstallPathSource::WslPowershell,
        windows_path: Some(chosen.0.clone()),
    })
}

/// Copy exported `.build` files into the resolved `BuildPlanner` directory.
///
/// Refuses to create `resolved.path` unless `create == true` (§6.7).
pub fn install_build_files(
    resolved: &ResolvedInstallDir,
    build_file_paths: &[PathBuf],
    create: bool,
) -> Result<InstallReport, InstallError> {
    let target_dir = &resolved.path;
    let mut created_dir = false;

    if !target_dir.exists() {
        if !create {
            return Err(InstallError::DirectoryMissing {
                path: target_dir.clone(),
                source_label: resolved.source.as_str().to_string(),
            });
        }
        fs::create_dir_all(target_dir).map_err(|source| InstallError::CreateDir {
            path: target_dir.clone(),
            source,
        })?;
        created_dir = true;
    } else if !target_dir.is_dir() {
        return Err(InstallError::NotADirectory {
            path: target_dir.clone(),
        });
    }

    let mut installed_files = Vec::with_capacity(build_file_paths.len());
    for src in build_file_paths {
        let Some(filename_os) = src.file_name() else {
            continue;
        };
        let filename = filename_os.to_string_lossy().to_string();
        let dest = target_dir.join(filename_os);
        let bytes = fs::copy(src, &dest).map_err(|source| InstallError::CopyFile {
            from: src.clone(),
            to: dest.clone(),
            source,
        })?;
        installed_files.push(InstalledFileRecord {
            filename,
            source_path: src.display().to_string(),
            destination_path: dest.display().to_string(),
            bytes,
        });
    }

    Ok(InstallReport {
        target_dir: target_dir.display().to_string(),
        resolution_source: resolved.source.clone(),
        windows_path: resolved.windows_path.clone(),
        created_dir,
        installed_files,
    })
}
