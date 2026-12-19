use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::config::{build_planner_candidates_from_roots, windows_to_wsl_path};

pub const POE2_CONFIG_INI_ENV: &str = "POE2LAB_CONFIG_INI";
const POE2_CONFIG_FILENAME: &str = "poe2_production_Config.ini";
const EXCLUSIVE_FULLSCREEN_WARNING: &str = "Path of Exile 2 is set to Exclusive Fullscreen — Windows HUD overlay cannot draw over Exclusive Fullscreen (switch PoE 2 Display Mode to Windowed Fullscreen; audio cues still work).";

/// Parsed display mode from Path of Exile 2's `poe2_production_Config.ini` `[DISPLAY]` section.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Poe2DisplayMode {
    BorderlessWindowed,
    Windowed,
    Fullscreen,
    #[default]
    Unknown,
}

impl Poe2DisplayMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BorderlessWindowed => "borderless_windowed",
            Self::Windowed => "windowed",
            Self::Fullscreen => "fullscreen",
            Self::Unknown => "unknown",
        }
    }
}

/// Read-only inspection result for Path of Exile 2's `poe2_production_Config.ini` display settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Poe2DisplayConfigCheck {
    pub found: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_path: Option<String>,
    pub display_mode: Poe2DisplayMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fullscreen: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub borderless_windowed_fullscreen: Option<bool>,
    pub overlay_compatible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Default for Poe2DisplayConfigCheck {
    fn default() -> Self {
        Self::not_found()
    }
}

impl Poe2DisplayConfigCheck {
    pub fn not_found() -> Self {
        Self {
            found: false,
            config_path: None,
            display_mode: Poe2DisplayMode::Unknown,
            fullscreen: None,
            borderless_windowed_fullscreen: None,
            overlay_compatible: true,
            warning: None,
            error: None,
        }
    }
}

fn parse_ini_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

/// Parse the `[DISPLAY]` section of `poe2_production_Config.ini` into a [`Poe2DisplayConfigCheck`].
pub fn parse_poe2_display_config_ini(content: &str) -> Poe2DisplayConfigCheck {
    let trimmed_bom = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut in_display = false;
    let mut fullscreen: Option<bool> = None;
    let mut borderless: Option<bool> = None;

    for raw_line in trimmed_bom.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let section = line[1..line.len() - 1].trim();
            in_display = section.eq_ignore_ascii_case("DISPLAY");
            continue;
        }
        if !in_display {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.eq_ignore_ascii_case("fullscreen") {
            fullscreen = parse_ini_bool(val);
        } else if key.eq_ignore_ascii_case("borderless_windowed_fullscreen") {
            borderless = parse_ini_bool(val);
        }
    }

    let display_mode = match (fullscreen, borderless) {
        (_, Some(true)) => Poe2DisplayMode::BorderlessWindowed,
        (Some(true), _) => Poe2DisplayMode::Fullscreen,
        (Some(false), _) | (_, Some(false)) => Poe2DisplayMode::Windowed,
        (None, None) => Poe2DisplayMode::Unknown,
    };
    let overlay_compatible = display_mode != Poe2DisplayMode::Fullscreen;
    let warning = (!overlay_compatible).then(|| EXCLUSIVE_FULLSCREEN_WARNING.to_string());

    Poe2DisplayConfigCheck {
        found: true,
        config_path: None,
        display_mode,
        fullscreen,
        borderless_windowed_fullscreen: borderless,
        overlay_compatible,
        warning,
        error: None,
    }
}

/// Read and parse a specific `poe2_production_Config.ini` file without ever failing fatally.
pub fn read_poe2_display_config_file(path: &Path) -> Poe2DisplayConfigCheck {
    if !path.is_file() {
        return Poe2DisplayConfigCheck::not_found();
    }
    let path_str = path.display().to_string();
    match fs::read_to_string(path) {
        Ok(content) => {
            let mut check = parse_poe2_display_config_ini(&content);
            check.config_path = Some(path_str);
            check
        }
        Err(err) => Poe2DisplayConfigCheck {
            found: true,
            config_path: Some(path_str),
            display_mode: Poe2DisplayMode::Unknown,
            fullscreen: None,
            borderless_windowed_fullscreen: None,
            overlay_compatible: true,
            warning: None,
            error: Some(format!("failed to read {POE2_CONFIG_FILENAME}: {err}")),
        },
    }
}

fn candidate_config_paths_from_roots(
    user_profile: Option<&str>,
    documents: Option<&str>,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for cand in build_planner_candidates_from_roots(user_profile, documents) {
        if let Some(poe2_dir) = cand.wsl_path.as_deref().and_then(Path::parent) {
            let ini = poe2_dir.join(POE2_CONFIG_FILENAME);
            if !out.contains(&ini) {
                out.push(ini);
            }
        }
    }
    out
}

fn scan_mnt_c_users_config(users_root: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(users_root).ok()?;
    let mut matches: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(
            name_str.to_ascii_lowercase().as_str(),
            "public" | "default" | "default user" | "all users" | "defaultuser0"
        ) {
            continue;
        }
        let user_dir = entry.path();
        if !user_dir.is_dir() {
            continue;
        }
        for rel in [
            "Documents/My Games/Path of Exile 2",
            "OneDrive/Documents/My Games/Path of Exile 2",
        ] {
            let ini = user_dir.join(rel).join(POE2_CONFIG_FILENAME);
            if ini.is_file() {
                let mtime = fs::metadata(&ini)
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                matches.push((mtime, ini));
            }
        }
    }
    matches.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    matches.into_iter().next().map(|(_, p)| p)
}

/// Discover and parse `poe2_production_Config.ini` using already-resolved Windows user/Documents roots.
pub fn discover_poe2_display_config_from_roots(
    user_profile: Option<&str>,
    documents: Option<&str>,
) -> Poe2DisplayConfigCheck {
    if let Ok(raw) = env::var(POE2_CONFIG_INI_ENV) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let path = windows_to_wsl_path(trimmed).unwrap_or_else(|| PathBuf::from(trimmed));
            return read_poe2_display_config_file(&path);
        }
    }
    for candidate in candidate_config_paths_from_roots(user_profile, documents) {
        if candidate.is_file() {
            return read_poe2_display_config_file(&candidate);
        }
    }
    if let Some(found) = scan_mnt_c_users_config(Path::new("/mnt/c/Users")) {
        return read_poe2_display_config_file(&found);
    }
    Poe2DisplayConfigCheck::not_found()
}

/// Read-only auto-discovery of `poe2_production_Config.ini` on WSL2 hosts without blocking on PowerShell.
pub fn discover_poe2_display_config() -> Poe2DisplayConfigCheck {
    if let Ok(raw) = env::var(POE2_CONFIG_INI_ENV) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let path = windows_to_wsl_path(trimmed).unwrap_or_else(|| PathBuf::from(trimmed));
            return read_poe2_display_config_file(&path);
        }
    }
    let env_profile = env::var("USERPROFILE").ok();
    let initial = discover_poe2_display_config_from_roots(env_profile.as_deref(), None);
    if initial.found {
        return initial;
    }
    if let Ok(out) = Command::new("cmd.exe")
        .args(["/C", "echo", "%USERPROFILE%"])
        .output()
        && out.status.success()
    {
        let prof = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !prof.is_empty() && !prof.contains('%') {
            return discover_poe2_display_config_from_roots(Some(&prof), None);
        }
    }
    Poe2DisplayConfigCheck::not_found()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn parse_poe2_display_config_distinguishes_exclusive_borderless_windowed_and_sections() {
        let borderless_ini = "\u{feff}[SOUND]\nfullscreen=true\n[DISPLAY]\r\nrenderer_type=DirectX12\r\nborderless_windowed_fullscreen=true\r\nfullscreen=false\r\n[UI]\nfullscreen=true\n";
        let borderless = parse_poe2_display_config_ini(borderless_ini);
        assert!(borderless.found);
        assert_eq!(borderless.display_mode, Poe2DisplayMode::BorderlessWindowed);
        assert!(borderless.overlay_compatible);
        assert!(borderless.warning.is_none());

        let exclusive_ini = "[DISPLAY]\nfullscreen=true\nborderless_windowed_fullscreen=false\n";
        let exclusive = parse_poe2_display_config_ini(exclusive_ini);
        assert_eq!(exclusive.display_mode, Poe2DisplayMode::Fullscreen);
        assert!(!exclusive.overlay_compatible);
        assert!(
            exclusive
                .warning
                .as_deref()
                .is_some_and(|w| w.contains("Exclusive Fullscreen") && w.contains("audio cues"))
        );

        let windowed_ini = "[DISPLAY]\nfullscreen=false\nborderless_windowed_fullscreen=false\n";
        let windowed = parse_poe2_display_config_ini(windowed_ini);
        assert_eq!(windowed.display_mode, Poe2DisplayMode::Windowed);
        assert!(windowed.overlay_compatible);
        assert!(windowed.warning.is_none());

        let dir = TempDir::new().expect("tempdir");
        let missing = read_poe2_display_config_file(&dir.path().join("missing.ini"));
        assert!(!missing.found);
        assert_eq!(missing.display_mode, Poe2DisplayMode::Unknown);
        assert!(missing.overlay_compatible);

        let user_dir = dir
            .path()
            .join("PlayerOne/Documents/My Games/Path of Exile 2");
        fs::create_dir_all(&user_dir).expect("mkdir");
        let ini_path = user_dir.join(POE2_CONFIG_FILENAME);
        fs::write(&ini_path, exclusive_ini).expect("write ini");
        let found = scan_mnt_c_users_config(dir.path()).expect("discover ini");
        assert_eq!(found, ini_path);
        let read_res = read_poe2_display_config_file(&found);
        assert_eq!(read_res.display_mode, Poe2DisplayMode::Fullscreen);
        assert_eq!(
            read_res.config_path.as_deref(),
            Some(ini_path.to_string_lossy().as_ref())
        );
    }
}
