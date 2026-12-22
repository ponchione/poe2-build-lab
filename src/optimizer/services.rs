use std::time::{Duration, Instant};

use anyhow::Result;

use crate::buildspec::load_buildspec_input;
use crate::config::{UpstreamPins, WorkspacePaths};
use crate::db::{IndexDb, default_db_path};
use crate::guardrails::{
    GuardrailsFile, MilestonesFile, OutputKeyRegistry, StarterGearProfileFile,
};
use crate::pob::PobSupervisor;

use super::gear_target::{GearTargetEnv, find_gear_targets};
use super::helpers::with_booted_supervisor;
use super::item_affixes::next_upgrades;
use super::sensitivity::{SensitivityOptions, run_sensitivity_report};
use super::slot_priority::rank_slot_affixes;
use super::supports::{SupportRankOptions, rank_supports};
use super::types::{SensitivityServiceReport, ServiceInput, SupportsServiceReport};

/// Runs the support ranker on an existing [`PobSupervisor`] and wraps the result with upstream
/// pins, input metadata, and wall-clock duration.
pub fn supports_with_supervisor(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    db: &IndexDb,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    input: ServiceInput<'_>,
    opts: &SupportRankOptions,
) -> Result<SupportsServiceReport> {
    let started = Instant::now();
    let lock = paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);
    let worker = sup.boot_info().map(|b| b.hello.clone());
    let report = rank_supports(sup, db, keys, milestones, input.spec, opts)?;
    Ok(SupportsServiceReport {
        input: input.source,
        input_format: input.input_format,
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
    with_booted_supervisor(
        paths,
        boot_timeout,
        request_timeout,
        || {
            let loaded = load_buildspec_input(input, opts.milestone.as_deref(), Some(paths))?;
            let db = IndexDb::open_readonly(&default_db_path(paths))?;
            let keys = OutputKeyRegistry::load_from_workspace(paths)?;
            let milestones = MilestonesFile::load_from_workspace(paths)?;
            Ok((loaded, db, keys, milestones))
        },
        |sup, (loaded, db, keys, milestones)| {
            supports_with_supervisor(
                paths,
                sup,
                &db,
                &keys,
                &milestones,
                ServiceInput {
                    source: loaded.source,
                    input_format: loaded.format,
                    spec: &loaded.spec,
                },
                opts,
            )
        },
    )
}

/// Runs the affix sensitivity report on an existing [`PobSupervisor`] and wraps the result with
/// upstream pins, input metadata, and wall-clock duration.
pub fn sensitivity_with_supervisor(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    input: ServiceInput<'_>,
    opts: &SensitivityOptions,
) -> Result<SensitivityServiceReport> {
    let started = Instant::now();
    let lock = paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);
    let worker = sup.boot_info().map(|b| b.hello.clone());
    let report = run_sensitivity_report(sup, keys, milestones, input.spec, opts)?;
    let db = IndexDb::open_readonly(&default_db_path(paths))?;
    let slots = rank_slot_affixes(sup, &db, keys, milestones, input.spec, &report)?;
    let next = next_upgrades(&slots);
    let env = GearTargetEnv {
        keys,
        milestones,
        guardrails: &GuardrailsFile::load_from_workspace(paths)?,
        starter_profiles: &StarterGearProfileFile::load_from_workspace(paths)?,
    };
    let gear_targets = find_gear_targets(sup, &db, &env, input.spec, &report, opts.plan.as_ref())?;
    Ok(SensitivityServiceReport {
        input: input.source,
        input_format: input.input_format,
        upstream,
        worker,
        duration_ms: started.elapsed().as_millis() as u64,
        next_upgrades: next,
        report,
        slots,
        gear_targets,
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
    with_booted_supervisor(
        paths,
        boot_timeout,
        request_timeout,
        || {
            let loaded = load_buildspec_input(input, opts.milestone.as_deref(), Some(paths))?;
            let keys = OutputKeyRegistry::load_from_workspace(paths)?;
            let milestones = MilestonesFile::load_from_workspace(paths)?;
            Ok((loaded, keys, milestones))
        },
        |sup, (loaded, keys, milestones)| {
            sensitivity_with_supervisor(
                paths,
                sup,
                &keys,
                &milestones,
                ServiceInput {
                    source: loaded.source,
                    input_format: loaded.format,
                    spec: &loaded.spec,
                },
                opts,
            )
        },
    )
}
