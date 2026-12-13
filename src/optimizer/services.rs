use std::time::{Duration, Instant};

use anyhow::Result;

use crate::buildspec::BuildSpec;
use crate::config::WorkspacePaths;
use crate::db::IndexDb;
use crate::eval::{InputFormat, UpstreamPins};
use crate::guardrails::{MilestonesFile, OutputKeyRegistry, load_buildspec_input};
use crate::pob::PobSupervisor;

use super::helpers::open_index_db;
use super::sensitivity::{SensitivityOptions, run_sensitivity_report};
use super::supports::{SupportRankOptions, rank_supports};
use super::types::{SensitivityServiceReport, SupportsServiceReport};

/// Runs the support ranker on an existing [`PobSupervisor`] and wraps the result with upstream
/// pins, input metadata, and wall-clock duration.
#[allow(clippy::too_many_arguments)]
pub fn supports_with_supervisor(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    db: &IndexDb,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    source: String,
    input_format: InputFormat,
    spec: &BuildSpec,
    opts: &SupportRankOptions,
) -> Result<SupportsServiceReport> {
    let started = Instant::now();
    let lock = paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);
    let worker = sup.boot_info().map(|b| b.hello.clone());
    let report = rank_supports(sup, db, keys, milestones, spec, opts)?;
    Ok(SupportsServiceReport {
        input: source,
        input_format,
        upstream,
        worker,
        duration_ms: started.elapsed().as_millis() as u64,
        report,
    })
}

/// Top-level convenience entry point for `poe2lab supports`.
pub fn run_supports_service(
    paths: &WorkspacePaths,
    input: &str,
    opts: &SupportRankOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<SupportsServiceReport> {
    let (mut sup, source, input_format, spec, db, keys, milestones) =
        std::thread::scope(|s| -> Result<_> {
            let sup_handle =
                s.spawn(|| PobSupervisor::new(paths.clone(), boot_timeout, request_timeout));
            let (source, input_format, spec) =
                load_buildspec_input(input, opts.milestone.as_deref())?;
            let db = open_index_db(paths)?;
            let keys = OutputKeyRegistry::load_from_workspace(paths)?;
            let milestones = MilestonesFile::load_from_workspace(paths)?;
            let sup = sup_handle
                .join()
                .map_err(|_| anyhow::anyhow!("PoB2 worker boot thread panicked"))??;
            Ok((sup, source, input_format, spec, db, keys, milestones))
        })?;
    let res = supports_with_supervisor(
        paths,
        &mut sup,
        &db,
        &keys,
        &milestones,
        source,
        input_format,
        &spec,
        opts,
    );
    let _ = sup.shutdown();
    res
}

/// Runs the affix sensitivity report on an existing [`PobSupervisor`] and wraps the result with
/// upstream pins, input metadata, and wall-clock duration.
#[allow(clippy::too_many_arguments)]
pub fn sensitivity_with_supervisor(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    source: String,
    input_format: InputFormat,
    spec: &BuildSpec,
    opts: &SensitivityOptions,
) -> Result<SensitivityServiceReport> {
    let started = Instant::now();
    let lock = paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);
    let worker = sup.boot_info().map(|b| b.hello.clone());
    let report = run_sensitivity_report(sup, keys, milestones, spec, opts)?;
    Ok(SensitivityServiceReport {
        input: source,
        input_format,
        upstream,
        worker,
        duration_ms: started.elapsed().as_millis() as u64,
        report,
    })
}

/// Top-level convenience entry point for `poe2lab sensitivity`.
pub fn run_sensitivity_service(
    paths: &WorkspacePaths,
    input: &str,
    opts: &SensitivityOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<SensitivityServiceReport> {
    let (mut sup, source, input_format, spec, keys, milestones) =
        std::thread::scope(|s| -> Result<_> {
            let sup_handle =
                s.spawn(|| PobSupervisor::new(paths.clone(), boot_timeout, request_timeout));
            let (source, input_format, spec) =
                load_buildspec_input(input, opts.milestone.as_deref())?;
            let keys = OutputKeyRegistry::load_from_workspace(paths)?;
            let milestones = MilestonesFile::load_from_workspace(paths)?;
            let sup = sup_handle
                .join()
                .map_err(|_| anyhow::anyhow!("PoB2 worker boot thread panicked"))??;
            Ok((sup, source, input_format, spec, keys, milestones))
        })?;
    let res = sensitivity_with_supervisor(
        paths,
        &mut sup,
        &keys,
        &milestones,
        source,
        input_format,
        &spec,
        opts,
    );
    let _ = sup.shutdown();
    res
}
