use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

use anyhow::Result;
use serde::Serialize;

use crate::config::{RuntimeManifest, VendorLock, WorkspacePaths, discover_wsl_build_planner_dir};
use crate::copilot::{Poe2DisplayConfigCheck, discover_poe2_display_config_from_roots};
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
    pub poe2_display: Poe2DisplayConfigCheck,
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

#[derive(Debug, Clone, Default, Serialize)]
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
    thread::scope(|scope| {
        let wsl_handle = scope.spawn(check_wsl_interop);
        let mut issues = Vec::new();
        let mut notes = Vec::new();

        let (lock, vendor_lock) = match paths.load_vendor_lock() {
            Ok(lock) => (
                Some(lock),
                LockCheck {
                    ok: true,
                    error: None,
                },
            ),
            Err(err) => {
                let msg = err.to_string();
                issues.push(format!("vendor.lock: {msg}"));
                (
                    None,
                    LockCheck {
                        ok: false,
                        error: Some(msg),
                    },
                )
            }
        };

        let runtime = check_runtime(paths, lock.as_ref());
        if !runtime.ok {
            issues.push(runtime.error.clone().unwrap_or_else(|| {
                "runtime check failed; run ./scripts/setup-luajit.sh".to_string()
            }));
        }

        let (pob2_dir, skilltree_dir) = (paths.pob2_dir(), paths.skilltree_dir());
        let (pob2_expected, skilltree_expected) = lock.as_ref().map_or((None, None), |l| {
            (Some(l.pob2.rev.as_str()), Some(l.skilltree.rev.as_str()))
        });
        let (mut vendor_pob2, mut vendor_skilltree) = thread::scope(|s| {
            let h = s.spawn(|| check_git_repo(&pob2_dir, pob2_expected));
            let st = check_git_repo(&skilltree_dir, skilltree_expected);
            (h.join().expect("pob2 git check thread panicked"), st)
        });

        for (label, repo) in [
            ("vendor/PathOfBuilding-PoE2", &vendor_pob2),
            ("vendor/poe2-skilltree-export", &vendor_skilltree),
        ] {
            if !repo.ok {
                let detail = repo
                    .error
                    .as_deref()
                    .unwrap_or("does not match vendor.lock or has dirty working tree");
                issues.push(format!("{label}: {detail}"));
            }
        }

        let worker = check_worker(
            paths,
            boot_timeout,
            runtime.luajit_exists && runtime.luautf8_exists && vendor_pob2.exists,
            &mut issues,
        );

        let (pob2_after, skilltree_after) = thread::scope(|s| {
            let h = s.spawn(|| vendor_pob2.exists.then(|| git_status_clean(&pob2_dir)));
            let st = vendor_skilltree
                .exists
                .then(|| git_status_clean(&skilltree_dir));
            (h.join().expect("pob2 post-boot git check panicked"), st)
        });
        apply_git_clean_after(
            pob2_after,
            &mut vendor_pob2,
            &mut issues,
            "vendor/PathOfBuilding-PoE2",
        );
        apply_git_clean_after(
            skilltree_after,
            &mut vendor_skilltree,
            &mut issues,
            "vendor/poe2-skilltree-export",
        );

        let (wsl_interop, poe2_display) = wsl_handle.join().expect("wsl interop check panicked");
        if !wsl_interop.powershell_reachable {
            notes.push("powershell.exe is not reachable; WSL2->Windows --install export and clipboard helpers will be unavailable.".to_string());
        } else if !wsl_interop.build_planner_exists {
            notes.push("Windows BuildPlanner directory not found yet (launch PoE 2 once or create it with --create during export).".to_string());
        }
        if let Some(warn) = &poe2_display.warning {
            notes.push(warn.clone());
        }

        let healthy =
            vendor_lock.ok && runtime.ok && vendor_pob2.ok && vendor_skilltree.ok && worker.ok;
        Ok(DoctorReport {
            healthy,
            workspace_root: paths.root.display().to_string(),
            vendor_lock,
            runtime,
            vendor_pob2,
            vendor_skilltree,
            worker,
            wsl_interop,
            poe2_display,
            issues,
            notes,
        })
    })
}

fn check_worker(
    paths: &WorkspacePaths,
    timeout: Duration,
    ready: bool,
    issues: &mut Vec<String>,
) -> WorkerCheck {
    let (boot_info, error) = if !ready {
        let msg = "skipped worker boot because runtime or PathOfBuilding-PoE2 is missing";
        (None, Some(msg.to_string()))
    } else {
        match PobWorker::spawn(paths, timeout) {
            Ok(w) => {
                let info = w.boot_info().clone();
                let err = w
                    .shutdown()
                    .err()
                    .map(|e| format!("worker shutdown error: {e}"));
                (Some(info), err)
            }
            Err(e) => (None, Some(format!("worker boot failed: {e}"))),
        }
    };
    if let Some(msg) = &error {
        issues.push(msg.clone());
    }
    WorkerCheck {
        ok: error.is_none(),
        boot_info,
        error,
    }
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
        Some("missing .runtime/bin/luajit or .runtime/lib/lua-utf8.so; run ./scripts/setup-luajit.sh".into())
    } else if let Some(err) = manifest_err {
        Some(format!(
            "invalid .runtime/manifest.json ({err}); run ./scripts/setup-luajit.sh"
        ))
    } else {
        Some(".runtime/manifest.json SHAs do not match vendor.lock; run ./scripts/setup-luajit.sh --force".into())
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
        let msg = format!(
            "missing git repo at {}; run ./scripts/sync-upstream.sh",
            dir.display()
        );
        return git_repo_error(false, expected_rev, msg);
    }

    let (rev_out, status_res) = thread::scope(|s| {
        let h = s.spawn(|| git_status_clean(dir));
        let rev = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(dir)
            .output();
        (rev, h.join().expect("git status thread panicked"))
    });
    let actual_rev = match rev_out {
        Ok(o) if o.status.success() => Some(String::from_utf8_lossy(&o.stdout).trim().to_string()),
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr);
            return git_repo_error(
                true,
                expected_rev,
                format!("git rev-parse HEAD failed: {}", err.trim()),
            );
        }
        Err(e) => return git_repo_error(true, expected_rev, format!("failed to run git: {e}")),
    };

    let rev_matches = matches!((actual_rev.as_deref(), expected_rev), (Some(a), Some(e)) if a == e);
    let (clean, dirty_files, status_err) = status_res;
    let ok = rev_matches && clean == Some(true) && status_err.is_none();
    let error = if ok {
        None
    } else if let Some(err) = status_err {
        Some(err)
    } else if !rev_matches {
        let act = actual_rev.as_deref().unwrap_or("?");
        let exp = expected_rev.unwrap_or("?");
        Some(format!(
            "HEAD {act} != vendor.lock {exp}; run ./scripts/sync-upstream.sh"
        ))
    } else {
        Some(format!(
            "working tree is dirty ({} path(s))",
            dirty_files.len()
        ))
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

fn git_repo_error(exists: bool, expected_rev: Option<&str>, error: String) -> GitRepoCheck {
    GitRepoCheck {
        exists,
        expected_rev: expected_rev.map(ToOwned::to_owned),
        error: Some(error),
        ..GitRepoCheck::default()
    }
}

fn apply_git_clean_after(
    status: Option<(Option<bool>, Vec<String>, Option<String>)>,
    check: &mut GitRepoCheck,
    issues: &mut Vec<String>,
    label: &str,
) {
    let Some((clean_after, dirty_after, err)) = status else {
        return;
    };
    check.clean_after_boot = clean_after;
    if let Some(e) = err {
        check.ok = false;
        issues.push(format!("{label} post-boot git check failed: {e}"));
        check.error = Some(e);
        return;
    }
    if clean_after != Some(false) {
        return;
    }
    let before: BTreeSet<&str> = check.dirty_files.iter().map(String::as_str).collect();
    let newly: Vec<&str> = dirty_after
        .iter()
        .map(String::as_str)
        .filter(|p| !before.contains(p))
        .collect();
    check.ok = false;
    let msg = if check.clean_before_boot == Some(true) {
        format!(
            "worker boot dirtied working tree ({} path(s)): {}",
            dirty_after.len(),
            dirty_after.join(", ")
        )
    } else if !newly.is_empty() {
        format!(
            "worker boot dirtied {} additional path(s): {}",
            newly.len(),
            newly.join(", ")
        )
    } else {
        String::new()
    };
    check.dirty_files = dirty_after;
    if !msg.is_empty() {
        issues.push(format!("{label}: {msg}"));
        check.error = Some(msg);
    }
}

fn git_status_clean(dir: &Path) -> (Option<bool>, Vec<String>, Option<String>) {
    let out = match Command::new("git")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["status", "--porcelain"])
        .current_dir(dir)
        .output()
    {
        Ok(o) => o,
        Err(e) => {
            return (
                None,
                Vec::new(),
                Some(format!("failed to run git status: {e}")),
            );
        }
    };
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return (
            None,
            Vec::new(),
            Some(format!("git status failed: {}", stderr.trim())),
        );
    }
    let lines: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    (Some(lines.is_empty()), lines, None)
}

fn check_wsl_interop() -> (WslInteropCheck, Poe2DisplayConfigCheck) {
    let discovery = discover_wsl_build_planner_dir();
    let poe2_display = discover_poe2_display_config_from_roots(
        discovery.windows_user_profile.as_deref(),
        discovery.windows_documents.as_deref(),
    );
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

    let wsl = WslInteropCheck {
        powershell_reachable: discovery.powershell_reachable,
        windows_user_profile: discovery.windows_user_profile,
        windows_documents: discovery.windows_documents,
        candidate_build_planner_paths: candidates,
        build_planner_dir,
        build_planner_exists: discovery.build_planner_exists,
        error: discovery.error,
    };
    (wsl, poe2_display)
}
