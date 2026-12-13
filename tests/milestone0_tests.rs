mod common;

use std::time::Duration;

use poe2lab::doctor::run_doctor;

#[test]
fn doctor_reports_healthy_and_vendor_clean_before_and_after() {
    let paths = common::workspace_paths();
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
