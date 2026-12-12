use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::Result;
use serde::Serialize;

use crate::config::{RuntimeManifest, VendorLock, WorkspacePaths};
use crate::pob::{PobWorker, WorkerBootInfo};

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub healthy: bool,
    pub workspace_root: String,
    pub vendor_lock: LockCheck,
    pub runtime: RuntimeCheck,
    pub vendor_pob2: GitRepoCheck,
    pub vendor_skilltree: GitRepoCheck,
    pub worker: WorkerCheck,
    pub wsl_interop: WslInteropCheck,
    pub issues: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LockCheck {
    pub ok: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RuntimeCheck {
    pub ok: bool,
    pub luajit_exists: bool,
    pub luautf8_exists: bool,
    pub manifest: Option<RuntimeManifest>,
    pub matches_lock: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GitRepoCheck {
    pub ok: bool,
    pub exists: bool,
    pub expected_rev: Option<String>,
    pub actual_rev: Option<String>,
    pub rev_matches: bool,
    pub clean_before_boot: Option<bool>,
    pub clean_after_boot: Option<bool>,
    pub dirty_files: Vec<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkerCheck {
    pub ok: bool,
    pub boot_info: Option<WorkerBootInfo>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WslInteropCheck {
    pub powershell_reachable: bool,
    pub windows_user_profile: Option<String>,
    pub windows_documents: Option<String>,
    pub candidate_build_planner_paths: Vec<BuildPlannerCandidate>,
    pub build_planner_dir: Option<String>,
    pub build_planner_exists: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BuildPlannerCandidate {
    pub label: String,
    pub windows_path: String,
    pub wsl_path: Option<String>,
    pub exists: bool,
    pub poe2_parent_exists: bool,
}

pub fn run_doctor(paths: &WorkspacePaths, boot_timeout: Duration) -> Result<DoctorReport> {
    let mut issues = Vec::new();
    let mut notes = Vec::new();

    // 1. Load vendor.lock
    let (lock, vendor_lock_check) = match paths.load_vendor_lock() {
        Ok(lock) => (
            Some(lock),
            LockCheck {
                ok: true,
                error: None,
            },
        ),
        Err(err) => {
            issues.push(format!("vendor.lock: {err}"));
            (
                None,
                LockCheck {
                    ok: false,
                    error: Some(err.to_string()),
                },
            )
        }
    };

    // 2. Check .runtime/
    let runtime = check_runtime(paths, lock.as_ref());
    if !runtime.ok {
        issues.push(
            runtime
                .error
                .clone()
                .unwrap_or_else(|| "runtime check failed; run ./scripts/setup-luajit.sh".to_string()),
        );
    }

    // 3. Check vendor repos BEFORE boot
    let mut vendor_pob2 = check_git_repo(
        &paths.pob2_dir(),
        lock.as_ref().map(|l| l.pob2.rev.as_str()),
    );
    let mut vendor_skilltree = check_git_repo(
        &paths.skilltree_dir(),
        lock.as_ref().map(|l| l.skilltree.rev.as_str()),
    );

    if !vendor_pob2.ok {
        issues.push(format!(
            "vendor/PathOfBuilding-PoE2: {}",
            vendor_pob2
                .error
                .clone()
                .unwrap_or_else(|| "does not match vendor.lock or has dirty working tree".to_string())
        ));
    }
    if !vendor_skilltree.ok {
        issues.push(format!(
            "vendor/poe2-skilltree-export: {}",
            vendor_skilltree
                .error
                .clone()
                .unwrap_or_else(|| "does not match vendor.lock or has dirty working tree".to_string())
        ));
    }

    // 4. Boot PoB2 worker and check hello + clean shutdown
    let worker = if runtime.luajit_exists && runtime.luautf8_exists && vendor_pob2.exists {
        match PobWorker::spawn(paths, boot_timeout) {
            Ok(w) => {
                let info = w.boot_info().clone();
                if let Err(err) = w.shutdown() {
                    issues.push(format!("worker shutdown error: {err}"));
                    WorkerCheck {
                        ok: false,
                        boot_info: Some(info),
                        error: Some(err.to_string()),
                    }
                } else {
                    WorkerCheck {
                        ok: true,
                        boot_info: Some(info),
                        error: None,
                    }
                }
            }
            Err(err) => {
                issues.push(format!("worker boot failed: {err}"));
                WorkerCheck {
                    ok: false,
                    boot_info: None,
                    error: Some(err.to_string()),
                }
            }
        }
    } else {
        let msg = "skipped worker boot because runtime or PathOfBuilding-PoE2 is missing".to_string();
        issues.push(msg.clone());
        WorkerCheck {
            ok: false,
            boot_info: None,
            error: Some(msg),
        }
    };

    // 5. Re-check vendor repos AFTER worker boot to ensure zero mutations inside vendor/
    update_git_clean_after(&paths.pob2_dir(), &mut vendor_pob2, &mut issues, "vendor/PathOfBuilding-PoE2");
    update_git_clean_after(&paths.skilltree_dir(), &mut vendor_skilltree, &mut issues, "vendor/poe2-skilltree-export");

    // 6. Check WSL2 interop & Windows BuildPlanner path
    let wsl_interop = check_wsl_interop();
    if !wsl_interop.powershell_reachable {
        notes.push(
            "powershell.exe is not reachable; WSL2->Windows --install export and clipboard helpers will be unavailable."
                .to_string(),
        );
    } else if !wsl_interop.build_planner_exists {
        notes.push(
            "Windows BuildPlanner directory not found yet (launch PoE 2 once or create it with --create during export)."
                .to_string(),
        );
    }

    let healthy = vendor_lock_check.ok
        && runtime.ok
        && vendor_pob2.ok
        && vendor_skilltree.ok
        && worker.ok;

    Ok(DoctorReport {
        healthy,
        workspace_root: paths.root.display().to_string(),
        vendor_lock: vendor_lock_check,
        runtime,
        vendor_pob2,
        vendor_skilltree,
        worker,
        wsl_interop,
        issues,
        notes,
    })
}

fn check_runtime(paths: &WorkspacePaths, lock: Option<&VendorLock>) -> RuntimeCheck {
    let luajit_exists = paths.luajit_bin().is_file();
    let luautf8_exists = paths.luautf8_lib().is_file();

    let (manifest, manifest_err) = match paths.load_runtime_manifest() {
        Ok(m) => (Some(m), None),
        Err(e) => (None, Some(e.to_string())),
    };

    let matches_lock = match (manifest.as_ref(), lock) {
        (Some(m), Some(l)) => m.luajit_rev == l.luajit.rev && m.luautf8_rev == l.luautf8.rev,
        _ => false,
    };

    let ok = luajit_exists && luautf8_exists && matches_lock;
    let error = if ok {
        None
    } else if !luajit_exists || !luautf8_exists {
        Some("missing .runtime/bin/luajit or .runtime/lib/lua-utf8.so; run ./scripts/setup-luajit.sh".to_string())
    } else if let Some(err) = manifest_err {
        Some(format!("invalid .runtime/manifest.json ({err}); run ./scripts/setup-luajit.sh"))
    } else {
        Some(".runtime/manifest.json SHAs do not match vendor.lock; run ./scripts/setup-luajit.sh --force".to_string())
    };

    RuntimeCheck {
        ok,
        luajit_exists,
        luautf8_exists,
        manifest,
        matches_lock,
        error,
    }
}

fn check_git_repo(dir: &Path, expected_rev: Option<&str>) -> GitRepoCheck {
    if !dir.join(".git").exists() {
        return GitRepoCheck {
            ok: false,
            exists: false,
            expected_rev: expected_rev.map(ToOwned::to_owned),
            actual_rev: None,
            rev_matches: false,
            clean_before_boot: None,
            clean_after_boot: None,
            dirty_files: Vec::new(),
            error: Some(format!("missing git repo at {}; run ./scripts/sync-upstream.sh", dir.display())),
        };
    }

    let rev_out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(dir)
        .output();
    let actual_rev = match rev_out {
        Ok(o) if o.status.success() => Some(String::from_utf8_lossy(&o.stdout).trim().to_string()),
        Ok(o) => {
            return GitRepoCheck {
                ok: false,
                exists: true,
                expected_rev: expected_rev.map(ToOwned::to_owned),
                actual_rev: None,
                rev_matches: false,
                clean_before_boot: None,
                clean_after_boot: None,
                dirty_files: Vec::new(),
                error: Some(format!(
                    "git rev-parse HEAD failed: {}",
                    String::from_utf8_lossy(&o.stderr).trim()
                )),
            };
        }
        Err(e) => {
            return GitRepoCheck {
                ok: false,
                exists: true,
                expected_rev: expected_rev.map(ToOwned::to_owned),
                actual_rev: None,
                rev_matches: false,
                clean_before_boot: None,
                clean_after_boot: None,
                dirty_files: Vec::new(),
                error: Some(format!("failed to run git: {e}")),
            };
        }
    };

    let rev_matches = match (actual_rev.as_deref(), expected_rev) {
        (Some(a), Some(e)) => a == e,
        _ => false,
    };

    let (clean, dirty_files, status_err) = git_status_clean(dir);
    let ok = rev_matches && clean == Some(true) && status_err.is_none();
    let error = if ok {
        None
    } else if let Some(err) = status_err {
        Some(err)
    } else if !rev_matches {
        Some(format!(
            "HEAD {} != vendor.lock {}; run ./scripts/sync-upstream.sh",
            actual_rev.as_deref().unwrap_or("?"),
            expected_rev.unwrap_or("?")
        ))
    } else {
        Some(format!("working tree is dirty ({} path(s))", dirty_files.len()))
    };

    GitRepoCheck {
        ok,
        exists: true,
        expected_rev: expected_rev.map(ToOwned::to_owned),
        actual_rev,
        rev_matches,
        clean_before_boot: clean,
        clean_after_boot: None,
        dirty_files,
        error,
    }
}

fn update_git_clean_after(dir: &Path, check: &mut GitRepoCheck, issues: &mut Vec<String>, label: &str) {
    if !check.exists {
        return;
    }
    let (clean_after, dirty_after, err) = git_status_clean(dir);
    check.clean_after_boot = clean_after;
    if let Some(e) = err {
        check.ok = false;
        check.error = Some(e.clone());
        issues.push(format!("{label} post-boot git check failed: {e}"));
    } else if clean_after == Some(false) {
        check.ok = false;
        check.dirty_files = dirty_after;
        let msg = format!(
            "worker boot dirtied working tree ({} path(s)): {}",
            check.dirty_files.len(),
            check.dirty_files.join(", ")
        );
        check.error = Some(msg.clone());
        issues.push(format!("{label}: {msg}"));
    }
}

fn git_status_clean(dir: &Path) -> (Option<bool>, Vec<String>, Option<String>) {
    match Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(dir)
        .output()
    {
        Ok(o) if o.status.success() => {
            let lines: Vec<String> = String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect();
            (Some(lines.is_empty()), lines, None)
        }
        Ok(o) => (
            None,
            Vec::new(),
            Some(format!(
                "git status failed: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            )),
        ),
        Err(e) => (None, Vec::new(), Some(format!("failed to run git status: {e}"))),
    }
}

fn check_wsl_interop() -> WslInteropCheck {
    let ps_cmd = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$u=$env:USERPROFILE; $d=[Environment]::GetFolderPath('MyDocuments'); Write-Output \"$u|$d\"",
        ])
        .output();

    let Ok(output) = ps_cmd else {
        return WslInteropCheck {
            powershell_reachable: false,
            windows_user_profile: None,
            windows_documents: None,
            candidate_build_planner_paths: Vec::new(),
            build_planner_dir: None,
            build_planner_exists: false,
            error: Some("powershell.exe not found on PATH".to_string()),
        };
    };

    if !output.status.success() {
        return WslInteropCheck {
            powershell_reachable: false,
            windows_user_profile: None,
            windows_documents: None,
            candidate_build_planner_paths: Vec::new(),
            build_planner_dir: None,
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

    let mut raw_candidates: Vec<(String, String)> = Vec::new();
    if let Some(docs) = &documents {
        raw_candidates.push((
            "MyDocuments".to_string(),
            format!("{docs}\\My Games\\Path of Exile 2\\BuildPlanner"),
        ));
    }
    if let Some(prof) = &user_profile {
        let default_docs = format!("{prof}\\Documents\\My Games\\Path of Exile 2\\BuildPlanner");
        if !raw_candidates.iter().any(|(_, p)| p.eq_ignore_ascii_case(&default_docs)) {
            raw_candidates.push(("UserProfile\\Documents".to_string(), default_docs));
        }
        let onedrive_docs =
            format!("{prof}\\OneDrive\\Documents\\My Games\\Path of Exile 2\\BuildPlanner");
        if !raw_candidates.iter().any(|(_, p)| p.eq_ignore_ascii_case(&onedrive_docs)) {
            raw_candidates.push(("OneDrive\\Documents".to_string(), onedrive_docs));
        }
    }

    let mut candidates = Vec::new();
    let mut found_dir: Option<String> = None;

    for (label, win_path) in raw_candidates {
        let wsl_path = windows_to_wsl_path(&win_path);
        let exists = wsl_path.as_ref().is_some_and(|p| Path::new(p).is_dir());
        let poe2_parent_exists = wsl_path
            .as_ref()
            .and_then(|p| Path::new(p).parent())
            .is_some_and(Path::is_dir);
        if exists && found_dir.is_none() {
            found_dir = wsl_path.clone();
        }
        candidates.push(BuildPlannerCandidate {
            label,
            windows_path: win_path,
            wsl_path,
            exists,
            poe2_parent_exists,
        });
    }

    let build_planner_exists = found_dir.is_some();
    if found_dir.is_none() {
        found_dir = candidates.first().and_then(|c| c.wsl_path.clone());
    }

    WslInteropCheck {
        powershell_reachable: true,
        windows_user_profile: user_profile,
        windows_documents: documents,
        candidate_build_planner_paths: candidates,
        build_planner_dir: found_dir,
        build_planner_exists,
        error: None,
    }
}

fn windows_to_wsl_path(win_path: &str) -> Option<String> {
    if let Ok(out) = Command::new("wslpath").arg("-u").arg(win_path).output()
        && out.status.success()
    {
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !p.is_empty() {
            return Some(p);
        }
    }
    // Pure fallback for C:\... paths if wslpath is unavailable.
    let bytes = win_path.as_bytes();
    if bytes.len() >= 3 && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/') {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let rest = win_path[3..].replace('\\', "/");
        return Some(PathBuf::from(format!("/mnt/{drive}/{rest}")).display().to_string());
    }
    None
}
