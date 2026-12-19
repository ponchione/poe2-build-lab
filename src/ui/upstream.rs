use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{debug, info, warn};

use crate::character::current_utc_iso8601;
use crate::eval::UpstreamPins;
use crate::ingest::sha256_hex;

use super::api::AppState;

const LS_REMOTE_TIMEOUT: Duration = Duration::from_secs(5);
const LS_REMOTE_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Status of upstream `PathOfBuilding-PoE2` and `poe2-skilltree-export` checks and applies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpstreamStatus {
    pub checking: bool,
    pub applying: bool,
    pub update_available: bool,
    pub current_pob2_rev: String,
    pub remote_pob2_rev: Option<String>,
    pub current_skilltree_rev: String,
    pub remote_skilltree_rev: Option<String>,
    pub checked_at: Option<String>,
    pub qualification_report: Option<Value>,
    pub last_error: Option<String>,
}

impl UpstreamStatus {
    pub fn from_pins(pins: &UpstreamPins) -> Self {
        Self {
            checking: false,
            applying: false,
            update_available: false,
            current_pob2_rev: pins.pob2_rev.clone(),
            remote_pob2_rev: None,
            current_skilltree_rev: pins.skilltree_rev.clone(),
            remote_skilltree_rev: None,
            checked_at: None,
            qualification_report: None,
            last_error: None,
        }
    }
    fn refresh_update_available(&mut self) {
        self.update_available = compute_update_available(
            &self.current_pob2_rev,
            self.remote_pob2_rev.as_deref(),
            &self.current_skilltree_rev,
            self.remote_skilltree_rev.as_deref(),
        );
    }
}

/// Thread-safe coordinator for non-blocking upstream commit checks and qualification runs.
pub struct UpstreamManager {
    status: Mutex<UpstreamStatus>,
}

impl UpstreamManager {
    pub fn new(pins: &UpstreamPins) -> Self {
        Self {
            status: Mutex::new(UpstreamStatus::from_pins(pins)),
        }
    }

    fn lock_status(&self) -> MutexGuard<'_, UpstreamStatus> {
        self.status.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn status(&self) -> UpstreamStatus {
        self.lock_status().clone()
    }

    pub fn set_current_pins(&self, pins: &UpstreamPins) {
        let mut guard = self.lock_status();
        guard.current_pob2_rev = pins.pob2_rev.clone();
        guard.current_skilltree_rev = pins.skilltree_rev.clone();
        guard.refresh_update_available();
    }

    fn try_begin(&self, apply: bool) -> (bool, UpstreamStatus) {
        let mut guard = self.lock_status();
        if guard.checking || guard.applying {
            return (false, guard.clone());
        }
        if apply {
            guard.applying = true;
        } else {
            guard.checking = true;
        }
        guard.last_error = None;
        (true, guard.clone())
    }
}

/// Spawn a non-blocking startup `git ls-remote` check against `vendor.lock` upstreams.
pub fn spawn_startup_upstream_check(state: Arc<AppState>) {
    let (started, initial) = state.companion.upstream().try_begin(false);
    if !started {
        return;
    }
    state.companion.broadcast_json("upstream_status", &initial);

    tokio::task::spawn_blocking(move || {
        let (remote_pob2, remote_skilltree) = match state.paths.load_vendor_lock() {
            Ok(lock) => std::thread::scope(|s| {
                let pob2_h = s.spawn(|| {
                    git_ls_remote_head(
                        &lock.pob2.repo,
                        lock.pob2.branch.as_deref().unwrap_or("dev"),
                        LS_REMOTE_TIMEOUT,
                    )
                });
                let tree_rev = git_ls_remote_head(
                    &lock.skilltree.repo,
                    lock.skilltree.branch.as_deref().unwrap_or("main"),
                    LS_REMOTE_TIMEOUT,
                );
                (pob2_h.join().ok().flatten(), tree_rev)
            }),
            Err(err) => {
                debug!(error = %err, "startup upstream check skipped: could not read vendor.lock");
                (None, None)
            }
        };
        let snap = finish_startup_probe(&state, remote_pob2, remote_skilltree);
        info!(target: "poe2lab::upstream", update_available = snap.update_available, "startup upstream check finished");
        state.companion.broadcast_json("upstream_status", &snap);
    });
}

fn finish_startup_probe(
    state: &AppState,
    remote_pob2: Option<String>,
    remote_skilltree: Option<String>,
) -> UpstreamStatus {
    let mut guard = state.companion.upstream().lock_status();
    guard.checking = false;
    if remote_pob2.is_some() {
        guard.remote_pob2_rev = remote_pob2;
    }
    if remote_skilltree.is_some() {
        guard.remote_skilltree_rev = remote_skilltree;
    }
    guard.refresh_update_available();
    guard.checked_at = Some(current_utc_iso8601());
    guard.clone()
}

/// Start a guarded background `scripts/bump-upstream.sh` dry-run qualification check.
pub fn trigger_upstream_check(state: Arc<AppState>) -> UpstreamStatus {
    let (started, snapshot) = state.companion.upstream().try_begin(false);
    if !started {
        return snapshot;
    }
    state.companion.broadcast_json("upstream_status", &snapshot);

    tokio::task::spawn_blocking(move || {
        let run_res = run_bump_upstream_script(&state.paths.root, false);
        let report = read_upstream_report(&state.paths.root);
        let snap = {
            let mut guard = state.companion.upstream().lock_status();
            guard.checking = false;
            guard.checked_at = Some(current_utc_iso8601());
            apply_report_metadata(&mut guard, report);
            guard.last_error = run_res.err();
            if let Some(err) = guard.last_error.as_deref() {
                warn!(target: "poe2lab::upstream", error = %err, "upstream qualification check failed");
            } else {
                info!(target: "poe2lab::upstream", update_available = guard.update_available, "upstream qualification check completed");
            }
            guard.clone()
        };
        state.companion.broadcast_json("upstream_status", &snap);
    });
    snapshot
}

/// Start a guarded background `scripts/bump-upstream.sh --apply` and hot-reload [`AppState`].
pub fn trigger_upstream_apply(state: Arc<AppState>) -> UpstreamStatus {
    let (started, snapshot) = state.companion.upstream().try_begin(true);
    if !started {
        return snapshot;
    }
    state.companion.broadcast_json("upstream_status", &snapshot);

    tokio::task::spawn_blocking(move || {
        let run_res = run_bump_upstream_script(&state.paths.root, true);
        let report = read_upstream_report(&state.paths.root);
        let reload_res = run_res
            .as_ref()
            .ok()
            .map(|()| state.reload_after_upstream_apply());

        let snap = {
            let mut guard = state.companion.upstream().lock_status();
            guard.applying = false;
            guard.checked_at = Some(current_utc_iso8601());
            apply_report_metadata(&mut guard, report);
            match (run_res, reload_res) {
                (Err(err), _) => {
                    warn!(target: "poe2lab::upstream", error = %err, "upstream apply script failed");
                    guard.last_error = Some(err);
                }
                (Ok(()), Some(Ok(new_pins))) => {
                    record_applied_vendor_lock(&state.paths.root, &new_pins);
                    info!(target: "poe2lab::upstream", pob2_rev = %new_pins.pob2_rev, skilltree_rev = %new_pins.skilltree_rev, "upstream applied and hot-reloaded");
                    guard.current_pob2_rev = new_pins.pob2_rev.clone();
                    guard.current_skilltree_rev = new_pins.skilltree_rev.clone();
                    guard.remote_pob2_rev = Some(new_pins.pob2_rev);
                    guard.remote_skilltree_rev = Some(new_pins.skilltree_rev);
                    guard.update_available = false;
                    guard.last_error = None;
                }
                (Ok(()), Some(Err(err))) => {
                    warn!(error = %err, "failed to hot-reload AppState after upstream apply");
                    guard.last_error = Some(format!("upstream applied, reload failed: {err:#}"));
                }
                (Ok(()), None) => {}
            }
            guard.clone()
        };
        state.companion.broadcast_json("upstream_status", &snap);
    });
    snapshot
}

fn apply_report_metadata(status: &mut UpstreamStatus, report: Option<Value>) {
    if let Some(ref val) = report {
        if let Some(rev) = extract_report_after(val, "pob2_rev") {
            status.remote_pob2_rev = Some(rev);
        }
        if let Some(rev) = extract_report_after(val, "skilltree_rev") {
            status.remote_skilltree_rev = Some(rev);
        }
    }
    status.qualification_report = report;
    status.refresh_update_available();
}

fn extract_report_after(report: &Value, key: &str) -> Option<String> {
    report
        .get(key)
        .and_then(|v| v.get("after"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

pub fn compute_update_available(
    current_pob2: &str,
    remote_pob2: Option<&str>,
    current_skilltree: &str,
    remote_skilltree: Option<&str>,
) -> bool {
    let pob_diff =
        remote_pob2.is_some_and(|r| !r.is_empty() && !r.eq_ignore_ascii_case(current_pob2));
    let tree_diff = remote_skilltree
        .is_some_and(|r| !r.is_empty() && !r.eq_ignore_ascii_case(current_skilltree));
    pob_diff || tree_diff
}

pub fn parse_ls_remote_sha(stdout: &str) -> Option<String> {
    let token = stdout
        .lines()
        .find_map(|line| line.split_whitespace().next())?;
    (token.len() >= 7 && token.bytes().all(|b| b.is_ascii_hexdigit())).then(|| token.to_string())
}

fn git_ls_remote_head(repo: &str, branch: &str, timeout: Duration) -> Option<String> {
    let ref_name = format!("refs/heads/{branch}");
    let mut child = Command::new("git")
        .args(["ls-remote", repo, &ref_name])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut out = String::new();
                if let Some(mut stdout) = child.stdout.take() {
                    let _ = stdout.read_to_string(&mut out);
                }
                return parse_ls_remote_sha(&out);
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(LS_REMOTE_POLL_INTERVAL),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn run_bump_upstream_script(root: &Path, apply: bool) -> Result<(), String> {
    let script = root.join("scripts").join("bump-upstream.sh");
    if !script.is_file() {
        return Err(format!("missing script {}", script.display()));
    }
    let mut cmd = Command::new("bash");
    cmd.arg(&script)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    if apply {
        cmd.arg("--apply");
    }
    let output = cmd
        .output()
        .map_err(|e| format!("failed to run {}: {e}", script.display()))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let msg = if !stderr.trim().is_empty() {
        stderr.trim()
    } else {
        stdout.trim()
    };
    let clipped: String = msg.chars().take(400).collect();
    let detail = if clipped.is_empty() {
        "unknown error"
    } else {
        clipped.as_str()
    };
    Err(format!(
        "bump-upstream.sh exited with {}: {detail}",
        output.status
    ))
}

fn git_cmd(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(root)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

fn verify_dir(root: &Path) -> PathBuf {
    let common_dir = git_cmd(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .output()
    .ok()
    .filter(|o| o.status.success())
    .and_then(|o| String::from_utf8(o.stdout).ok())
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
    .map(PathBuf::from);
    common_dir
        .unwrap_or_else(|| root.join(".git"))
        .join("poe2-verify")
}

fn read_upstream_report(root: &Path) -> Option<Value> {
    serde_json::from_str(
        &fs::read_to_string(verify_dir(root).join("upstream-bump-report.json")).ok()?,
    )
    .ok()
}

pub fn record_applied_vendor_lock(root: &Path, pins: &UpstreamPins) {
    let marker = verify_dir(root).join("upstream-applied-lock.json");
    let Ok(bytes) = fs::read(root.join("vendor.lock")) else {
        return;
    };
    let is_dirty = git_cmd(root, &["diff", "--quiet", "--", "vendor.lock"])
        .stdout(Stdio::null())
        .status()
        .ok()
        .is_none_or(|st| !st.success());
    if !is_dirty {
        let _ = fs::remove_file(&marker);
        return;
    }
    if let Some(parent) = marker.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let payload = serde_json::json!({
        "vendor_lock_sha256": sha256_hex(&bytes),
        "pob2_rev": pins.pob2_rev,
        "skilltree_rev": pins.skilltree_rev,
        "applied_at": current_utc_iso8601(),
    });
    let _ = fs::write(&marker, format!("{payload}\n"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_helpers_parse_ls_remote_and_guard_concurrent_runs() {
        let sha = parse_ls_remote_sha("868135ae474ee4014a32e3bd6a4a1d7a6e1ad4e9\trefs/heads/dev\n");
        assert_eq!(
            sha.as_deref(),
            Some("868135ae474ee4014a32e3bd6a4a1d7a6e1ad4e9")
        );
        assert_eq!(parse_ls_remote_sha("not-a-sha refs/heads/dev"), None);
        assert_eq!(parse_ls_remote_sha(""), None);

        assert!(!compute_update_available("a", Some("a"), "b", Some("b")));
        assert!(compute_update_available("a", Some("c"), "b", Some("b")));
        assert!(!compute_update_available("a", None, "b", None));

        let pins = UpstreamPins {
            pob2_rev: "aaaa1111".to_string(),
            skilltree_rev: "bbbb2222".to_string(),
            luajit_rev: "cccc3333".to_string(),
            luautf8_rev: "dddd4444".to_string(),
        };
        let mgr = UpstreamManager::new(&pins);
        let (started1, st1) = mgr.try_begin(false);
        assert!(started1 && st1.checking && !st1.applying);

        let (started2, st2) = mgr.try_begin(true);
        assert!(!started2 && st2.checking && !st2.applying);
    }
}
