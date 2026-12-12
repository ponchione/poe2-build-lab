use std::fs;
use std::path::Path;
use std::time::Duration;

use poe2lab::config::WorkspacePaths;
use poe2lab::doctor::run_doctor;
use poe2lab::pob::{PobWorker, WorkerError};

#[test]
fn vendor_lock_parses_with_expected_pins() {
    let paths = WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("workspace root");
    let lock = paths.load_vendor_lock().expect("parse vendor.lock");
    assert_eq!(lock.pob2.rev.len(), 40);
    assert_eq!(lock.skilltree.rev.len(), 40);
    assert_eq!(lock.luajit.rev.len(), 40);
    assert_eq!(lock.luautf8.rev.len(), 40);
}

#[test]
fn build_spike_fixtures_are_valid_json_with_required_name() {
    let spike_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("build_spike");
    let mut count = 0;
    for entry in fs::read_dir(&spike_dir).expect("read build_spike dir") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|s| s.to_str()) == Some("build") {
            let text = fs::read_to_string(&path).expect("read spike file");
            let val: serde_json::Value = serde_json::from_str(&text)
                .unwrap_or_else(|e| panic!("invalid JSON in {}: {e}", path.display()));
            assert!(
                val.get("name").and_then(|v| v.as_str()).is_some_and(|s| !s.is_empty()),
                "missing non-empty name in {}",
                path.display()
            );
            assert!(val.get("passives").is_some(), "missing passives in {}", path.display());
            count += 1;
        }
    }
    assert_eq!(count, 3, "expected exactly 3 M0 .build spike fixtures");
}

#[test]
fn doctor_reports_healthy_and_vendor_clean_before_and_after() {
    let paths = WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("workspace root");
    let report = run_doctor(&paths, Duration::from_secs(20)).expect("run doctor");

    assert!(report.healthy, "doctor unhealthy: {:?}", report.issues);
    assert!(report.vendor_lock.ok);
    assert!(report.runtime.ok);
    assert!(report.runtime.matches_lock);
    assert!(report.vendor_pob2.ok);
    assert_eq!(report.vendor_pob2.clean_before_boot, Some(true));
    assert_eq!(report.vendor_pob2.clean_after_boot, Some(true));
    assert!(report.vendor_skilltree.ok);
    assert_eq!(report.vendor_skilltree.clean_before_boot, Some(true));
    assert_eq!(report.vendor_skilltree.clean_after_boot, Some(true));
    assert!(report.worker.ok);

    let boot = report.worker.boot_info.expect("worker boot info");
    assert_eq!(boot.hello.event, "hello");
    assert_eq!(boot.hello.tree_version, "1_0");
    assert!(boot.hello.luajit_version.contains("LuaJIT"));
}

#[test]
fn worker_rejects_unknown_method_and_shuts_down_cleanly() {
    let paths = WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("workspace root");
    let mut worker = PobWorker::spawn(&paths, Duration::from_secs(20)).expect("spawn worker");
    let err = worker
        .call("does_not_exist", serde_json::json!({}), Duration::from_secs(5))
        .expect_err("unknown method must return error");
    match err {
        WorkerError::Protocol { code, .. } => assert_eq!(code, "UNKNOWN_METHOD"),
        other => panic!("unexpected error variant: {other:?}"),
    }
    worker.shutdown().expect("clean shutdown");
}
