use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::Result;
use serde::Serialize;

use crate::config::{
    RuntimeManifest, VendorLock, WorkspacePaths, discover_wsl_build_planner_dir,
};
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
        let before_set: BTreeSet<&str> = check.dirty_files.iter().map(String::as_str).collect();
        let newly_dirty: Vec<String> = dirty_after
            .iter()
            .filter(|p| !before_set.contains(p.as_str()))
            .cloned()
            .collect();

        check.ok = false;
        if check.clean_before_boot == Some(true) {
            check.dirty_files = dirty_after;
            let msg = format!(
                "worker boot dirtied working tree ({} path(s)): {}",
                check.dirty_files.len(),
                check.dirty_files.join(", ")
            );
            check.error = Some(msg.clone());
            issues.push(format!("{label}: {msg}"));
        } else if !newly_dirty.is_empty() {
            check.dirty_files = dirty_after;
            let msg = format!(
                "worker boot dirtied {} additional path(s): {}",
                newly_dirty.len(),
                newly_dirty.join(", ")
            );
            check.error = Some(msg.clone());
            issues.push(format!("{label}: {msg}"));
        } else {
            // Pre-existing dirty paths only; keep the pre-boot dirty diagnosis without
            // falsely blaming worker boot (M5).
            check.dirty_files = dirty_after;
        }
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
    let discovery = discover_wsl_build_planner_dir();
    let candidates = discovery
        .candidates
        .into_iter()
        .map(|c| BuildPlannerCandidate {
            label: c.label,
            windows_path: c.windows_path,
            wsl_path: c.wsl_path.map(|p| p.display().to_string()),
            exists: c.exists,
            poe2_parent_exists: c.poe2_parent_exists,
        })
        .collect();
    let build_planner_dir = discovery
        .selected
        .and_then(|c| c.wsl_path)
        .map(|p| p.display().to_string());

    WslInteropCheck {
        powershell_reachable: discovery.powershell_reachable,
        windows_user_profile: discovery.windows_user_profile,
        windows_documents: discovery.windows_documents,
        candidate_build_planner_paths: candidates,
        build_planner_dir,
        build_planner_exists: discovery.build_planner_exists,
        error: discovery.error,
    }
}
