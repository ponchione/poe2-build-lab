use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use crate::config::{pure_windows_to_wsl_path, windows_to_wsl_path};
use crate::config::{
    WorkspacePaths, build_planner_candidates_from_roots, discover_wsl_build_planner_dir,
    select_best_build_planner_candidate,
};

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

    // 4. Automatic WSL2 discovery via shared `crate::config` helper (aligned with `doctor`, L3)
    let discovery = discover_wsl_build_planner_dir();
    if let Some(selected) = discovery.selected
        && let Some(path) = selected.wsl_path
    {
        return Ok(ResolvedInstallDir {
            path,
            source: InstallPathSource::WslPowershell,
            windows_path: Some(selected.windows_path),
        });
    }

    // 5. Fallback via `USERPROFILE` env var using the shared candidate selector (L3)
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let trimmed = profile.trim();
        if !trimmed.is_empty() {
            let candidates = build_planner_candidates_from_roots(Some(trimmed), None);
            if let Some(selected) = select_best_build_planner_candidate(&candidates)
                && let Some(wsl) = selected.wsl_path.clone()
            {
                return Ok(ResolvedInstallDir {
                    path: wsl,
                    source: InstallPathSource::UserProfileEnv,
                    windows_path: Some(selected.windows_path.clone()),
                });
            }
        }
    }

    Err(InstallError::ResolutionFailed {
        reason: discovery.error.unwrap_or_else(|| {
            "powershell.exe did not return %USERPROFILE% / MyDocuments and no override is set"
                .to_string()
        }),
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
