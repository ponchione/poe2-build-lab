use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::buildspec::strip_prefix_ascii_ci;
use crate::character::validate::non_empty_trimmed;
pub use crate::config::pure_windows_to_wsl_path;
use crate::config::{
    WorkspacePaths, WslBuildPlannerCandidate, build_planner_candidates_from_roots,
    discover_wsl_build_planner_dir, select_best_build_planner_candidate, windows_to_wsl_path,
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
    DirectoryMissing { path: PathBuf, source_label: String },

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
        let wsl = windows_to_wsl_path(trimmed).expect("drive-prefixed path always converts");
        (wsl, Some(trimmed.to_string()))
    } else {
        (PathBuf::from(trimmed), None)
    }
}

/// The normalized directory named by an environment variable, if it is set and not blank.
pub(super) fn install_path_from_env(var: &str) -> Option<(PathBuf, Option<String>)> {
    let value = std::env::var(var).ok()?;
    non_empty_trimmed(Some(&value)).map(normalize_install_path)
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
        .or(parsed.build_planner_dir);

    Ok(non_empty_trimmed(raw.as_deref()).map(normalize_install_path))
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
    let explicit = explicit_dir.map(|dir| normalize_install_path(&dir.to_string_lossy()));
    let ((path, windows_path), source) = if let Some(target) = explicit {
        (target, InstallPathSource::CliFlag)
    } else if let Some(target) = install_path_from_env(BUILD_PLANNER_DIR_ENV) {
        (target, InstallPathSource::EnvVar)
    } else if let Some(target) = load_config_build_planner_dir(&paths.root)? {
        (target, InstallPathSource::WorkspaceConfig)
    } else {
        return discover_build_planner_dir();
    };
    Ok(ResolvedInstallDir {
        path,
        source,
        windows_path,
    })
}

fn discover_build_planner_dir() -> Result<ResolvedInstallDir, InstallError> {
    if let Some(resolved) = discover_wsl_build_planner_fast() {
        return Ok(resolved);
    }

    let discovery = discover_wsl_build_planner_dir();
    let selected = discovery.selected.as_ref();
    if let Some(resolved) = resolved_from(selected, InstallPathSource::WslPowershell) {
        return Ok(resolved);
    }

    let profile = std::env::var("USERPROFILE").unwrap_or_default();
    let candidates = build_planner_candidates_from_roots(Some(&profile), None);
    let selected = select_best_build_planner_candidate(&candidates);
    resolved_from(selected, InstallPathSource::UserProfileEnv).ok_or_else(|| {
        InstallError::ResolutionFailed {
            reason: discovery.error.unwrap_or_else(|| {
                "powershell.exe did not return %USERPROFILE% / MyDocuments and no override is set"
                    .to_string()
            }),
        }
    })
}

fn resolved_from(
    candidate: Option<&WslBuildPlannerCandidate>,
    source: InstallPathSource,
) -> Option<ResolvedInstallDir> {
    let candidate = candidate?;
    Some(ResolvedInstallDir {
        path: candidate.wsl_path.clone()?,
        source,
        windows_path: Some(candidate.windows_path.clone()),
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

fn discover_wsl_build_planner_fast() -> Option<ResolvedInstallDir> {
    let (reg_out, cmd_out) = std::thread::scope(|s| {
        let reg_handle = s.spawn(|| {
            Command::new("reg.exe")
                .args([
                    "query",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders",
                    "/v",
                    "Personal",
                ])
                .output()
                .ok()
        });
        let cmd_out = Command::new("cmd.exe")
            .args(["/C", "echo", "%USERPROFILE%"])
            .output()
            .ok();
        let reg_out = reg_handle.join().ok().flatten();
        (reg_out, cmd_out)
    });

    let stdout = |out: Option<Output>| {
        out.filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    let user_profile = stdout(cmd_out).filter(|s| !s.is_empty() && !s.contains('%'));
    let documents =
        stdout(reg_out).and_then(|text| parse_reg_personal_value(&text, user_profile.as_deref()));

    if user_profile.is_none() && documents.is_none() {
        return None;
    }

    let candidates =
        build_planner_candidates_from_roots(user_profile.as_deref(), documents.as_deref());
    let selected = select_best_build_planner_candidate(&candidates);
    resolved_from(selected, InstallPathSource::WslPowershell)
}

fn parse_reg_personal_value(stdout: &str, user_profile: Option<&str>) -> Option<String> {
    for line in stdout.lines() {
        let trimmed = line.trim();
        let Some(rest) = strip_prefix_ascii_ci(trimmed, "Personal") else {
            continue;
        };
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let rest = rest.trim_start();
        let value = rest
            .split_once(char::is_whitespace)
            .map(|(_, v)| v.trim())
            .filter(|v| !v.is_empty())?;
        let expanded = if let Some(prof) = user_profile {
            replace_ascii_ci(value, "%USERPROFILE%", prof)
        } else {
            value.to_string()
        };
        if expanded.is_empty() || expanded.contains('%') {
            return None;
        }
        return Some(expanded);
    }
    None
}

fn replace_ascii_ci(input: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() || input.len() < needle.len() {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while !rest.is_empty() {
        if let Some(after) = strip_prefix_ascii_ci(rest, needle) {
            out.push_str(replacement);
            rest = after;
        } else if let Some(ch) = rest.chars().next() {
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        } else {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_reg_personal_value_expands_userprofile_and_rejects_unknown_vars() {
        let sample = "\r\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders\r\n    Personal    REG_EXPAND_SZ    %USERPROFILE%\\Documents\r\n";
        assert_eq!(
            parse_reg_personal_value(sample, Some(r"C:\Users\mitch")),
            Some(r"C:\Users\mitch\Documents".to_string())
        );

        let direct = "    Personal    REG_SZ    D:\\My Docs\\Documents\n";
        assert_eq!(
            parse_reg_personal_value(direct, None),
            Some(r"D:\My Docs\Documents".to_string())
        );

        let unknown_var = "    Personal    REG_EXPAND_SZ    %OneDrive%\\Documents\n";
        assert_eq!(
            parse_reg_personal_value(unknown_var, Some(r"C:\Users\mitch")),
            None
        );
    }
}
