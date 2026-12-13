use std::fs;
use std::process::{Command, Stdio};

use anyhow::{Result, bail};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenBrowserCommand {
    pub program: String,
    pub args: Vec<String>,
}

/// Detect whether the current Linux kernel is running under WSL / WSL2.
pub fn is_wsl_environment() -> bool {
    if std::env::var_os("WSL_DISTRO_NAME").is_some() || std::env::var_os("WSL_INTEROP").is_some() {
        return true;
    }
    if let Ok(proc_version) = fs::read_to_string("/proc/version") {
        return is_wsl_from_proc_version(&proc_version);
    }
    false
}

pub fn is_wsl_from_proc_version(proc_version: &str) -> bool {
    let lower = proc_version.to_ascii_lowercase();
    lower.contains("microsoft") || lower.contains("wsl")
}

/// Validate that a browser target URL is a clean local loopback HTTP URL (or `file://` URL)
/// without shell metacharacters.
pub fn validate_browser_url(url: &str) -> Result<&str> {
    let trimmed = url.trim();
    let allowed_scheme = trimmed.starts_with("http://127.0.0.1:")
        || trimmed.starts_with("http://localhost:")
        || trimmed.starts_with("file://");
    if !allowed_scheme {
        bail!("refusing to open non-local URL in browser: '{trimmed}'");
    }
    if trimmed.chars().any(|c| {
        c.is_control() || matches!(c, '\'' | '"' | '`' | '$' | ';' | '|' | '&' | '<' | '>')
    }) {
        bail!("refusing to open URL containing unsafe shell characters: '{trimmed}'");
    }
    Ok(trimmed)
}

/// Build primary and fallback OS commands for launching `url` in the user's default browser.
pub fn build_open_browser_commands(url: &str, wsl: bool) -> Result<Vec<OpenBrowserCommand>> {
    let clean = validate_browser_url(url)?;
    if wsl {
        Ok(vec![
            OpenBrowserCommand {
                program: "cmd.exe".to_string(),
                args: vec![
                    "/C".to_string(),
                    "start".to_string(),
                    String::new(),
                    clean.to_string(),
                ],
            },
            OpenBrowserCommand {
                program: "powershell.exe".to_string(),
                args: vec![
                    "-NoProfile".to_string(),
                    "-NonInteractive".to_string(),
                    "-InputFormat".to_string(),
                    "None".to_string(),
                    "-Command".to_string(),
                    format!("Start-Process '{clean}'"),
                ],
            },
            OpenBrowserCommand {
                program: "xdg-open".to_string(),
                args: vec![clean.to_string()],
            },
        ])
    } else {
        Ok(vec![OpenBrowserCommand {
            program: "xdg-open".to_string(),
            args: vec![clean.to_string()],
        }])
    }
}

/// Best-effort launch of `url` in the system browser (WSL2 or Linux), waiting for the
/// OS launcher handoff so short-lived callers do not kill the browser launch before it fires.
pub fn open_in_browser(url: &str) -> Result<String> {
    let wsl = is_wsl_environment();
    let cmds = build_open_browser_commands(url, wsl)?;
    let mut errors = Vec::new();
    for cmd_spec in cmds {
        let mut cmd = Command::new(&cmd_spec.program);
        cmd.args(&cmd_spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if wsl && (cmd_spec.program == "cmd.exe" || cmd_spec.program == "powershell.exe") {
            match cmd.status() {
                Ok(status) if status.success() => return Ok(cmd_spec.program),
                Ok(status) => errors.push(format!("{}: exited with {status}", cmd_spec.program)),
                Err(err) => errors.push(format!("{}: {err}", cmd_spec.program)),
            }
        } else {
            match cmd.spawn() {
                Ok(_child) => return Ok(cmd_spec.program),
                Err(err) => errors.push(format!("{}: {err}", cmd_spec.program)),
            }
        }
    }
    bail!(
        "failed to launch browser for '{url}' (tried: {})",
        errors.join("; ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wsl_detection_parses_proc_version() {
        assert!(is_wsl_from_proc_version(
            "Linux version 5.15.167.4-microsoft-standard-WSL2"
        ));
        assert!(!is_wsl_from_proc_version(
            "Linux version 6.8.0-generic (buildd@lcy02-amd64-001)"
        ));
    }

    #[test]
    fn browser_url_validation_rejects_external_or_metacharacters() {
        assert!(validate_browser_url("http://127.0.0.1:3737").is_ok());
        assert!(validate_browser_url("http://localhost:3737/?char=witch").is_ok());
        assert!(validate_browser_url("https://example.com").is_err());
        assert!(validate_browser_url("http://127.0.0.1:3737'; calc").is_err());
    }

    #[test]
    fn commands_differ_cleanly_between_wsl_and_linux() {
        let wsl_cmds = build_open_browser_commands("http://127.0.0.1:3737", true).unwrap();
        assert_eq!(wsl_cmds[0].program, "cmd.exe");
        assert_eq!(wsl_cmds[1].program, "powershell.exe");

        let linux_cmds = build_open_browser_commands("http://127.0.0.1:3737", false).unwrap();
        assert_eq!(linux_cmds.len(), 1);
        assert_eq!(linux_cmds[0].program, "xdg-open");
    }
}
