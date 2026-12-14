use std::fs;
use std::path::{Path, PathBuf};

use crate::config::pure_windows_to_wsl_path;

pub const CLIENT_TXT_ENV: &str = "POE2LAB_CLIENT_TXT";
pub const DEFAULT_STEAM_VDF_PATH: &str =
    "/mnt/c/Program Files (x86)/Steam/steamapps/libraryfolders.vdf";

const POE2_STEAM_CLIENT_REL: &str = "steamapps/common/Path of Exile 2/logs/Client.txt";
const FALLBACK_DRIVE_PATHS: &[&str] = &[
    "SteamLibrary/steamapps/common/Path of Exile 2/logs/Client.txt",
    "Program Files (x86)/Steam/steamapps/common/Path of Exile 2/logs/Client.txt",
    "Program Files/Steam/steamapps/common/Path of Exile 2/logs/Client.txt",
    "Program Files (x86)/Grinding Gear Games/Path of Exile 2/logs/Client.txt",
    "Program Files/Grinding Gear Games/Path of Exile 2/logs/Client.txt",
];
const FALLBACK_STEAM_VDFS: &[&str] = &[
    "Program Files/Steam/steamapps/libraryfolders.vdf",
    "Program Files (x86)/Steam/steamapps/libraryfolders.vdf",
];

/// Parse Steam's `libraryfolders.vdf` content and return deduplicated WSL library root paths.
pub fn parse_steam_library_folders_vdf(content: &str) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for line in content.lines() {
        let tokens = extract_vdf_quoted_tokens(line);
        if tokens.len() >= 2 && tokens[0].eq_ignore_ascii_case("path") {
            let raw = tokens[1].trim();
            let converted = (!raw.is_empty()).then(|| {
                pure_windows_to_wsl_path(raw)
                    .or_else(|| raw.starts_with('/').then(|| PathBuf::from(raw)))
            });
            if let Some(Some(path)) = converted
                && !roots.contains(&path)
            {
                roots.push(path);
            }
        }
    }
    roots
}

fn extract_vdf_quoted_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        if ch != '"' {
            continue;
        }
        let mut token = String::new();
        while let Some(inner) = chars.next() {
            match inner {
                '\\' => token.push(chars.next().unwrap_or('\\')),
                '"' => {
                    tokens.push(token);
                    break;
                }
                other => token.push(other),
            }
        }
    }
    tokens
}

/// Auto-discover Path of Exile 2's `Client.txt` using explicit path override, `POE2LAB_CLIENT_TXT`,
/// Steam `libraryfolders.vdf`, and mounted `/mnt/[c-z]/` fallback paths.
pub fn discover_client_txt(explicit: Option<&Path>) -> Option<PathBuf> {
    let env_override = std::env::var(CLIENT_TXT_ENV).ok();
    discover_client_txt_with(
        explicit,
        env_override.as_deref(),
        Path::new(DEFAULT_STEAM_VDF_PATH),
        Path::new("/mnt"),
    )
}

/// Deterministic, filesystem-injectable version of [`discover_client_txt`] for offline testing.
pub fn discover_client_txt_with(
    explicit: Option<&Path>,
    env_override: Option<&str>,
    vdf_path: &Path,
    mnt_root: &Path,
) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return path.is_file().then(|| path.to_path_buf());
    }
    if let Some(raw_env) = env_override.map(str::trim).filter(|s| !s.is_empty()) {
        let env_path = PathBuf::from(raw_env);
        return env_path.is_file().then_some(env_path);
    }
    if let Ok(vdf_content) = fs::read_to_string(vdf_path)
        && let Some(found) = parse_steam_library_folders_vdf(&vdf_content)
            .into_iter()
            .map(|lib_root| lib_root.join(POE2_STEAM_CLIENT_REL))
            .find(|p| p.is_file())
    {
        return Some(found);
    }
    for drive in 'c'..='z' {
        let drive_root = mnt_root.join(drive.to_string());
        if !drive_root.is_dir() {
            continue;
        }
        for rel_vdf in FALLBACK_STEAM_VDFS {
            let cand_vdf = drive_root.join(rel_vdf);
            if cand_vdf != vdf_path
                && let Ok(vdf_content) = fs::read_to_string(&cand_vdf)
                && let Some(found) = parse_steam_library_folders_vdf(&vdf_content)
                    .into_iter()
                    .map(|lib_root| lib_root.join(POE2_STEAM_CLIENT_REL))
                    .find(|p| p.is_file())
            {
                return Some(found);
            }
        }
        if let Some(found) = FALLBACK_DRIVE_PATHS
            .iter()
            .map(|rel| drive_root.join(rel))
            .find(|candidate| candidate.is_file())
        {
            return Some(found);
        }
    }
    None
}
