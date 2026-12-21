use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail};

use crate::buildspec::BuildSpec;
use crate::config::WorkspacePaths;
use crate::db::{ExportIndex, IndexDb, default_db_path};
use crate::guardrails::{
    GuardrailsFile, MilestonesFile, OutputKeyRegistry, StagedMilestoneSpec, StarterGearProfileFile,
};
use crate::pob::PobSupervisor;
use crate::tree::{PassiveGraph, TreeValidationReport};

use super::{ExportOptions, ExportReport, ExportResources, run_export_with_resources};

const EXPORT_BOOT_TIMEOUT: Duration = Duration::from_secs(30);
const EXPORT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Run the full M4.1 export pipeline loading workspace resources and booting a PoB2 worker
/// concurrently so derived milestone plans fit their Spirit budget.
pub fn run_export_with_legality(
    paths: &WorkspacePaths,
    spec_input: &str,
    opts: &ExportOptions,
    allow_illegal: bool,
) -> Result<ExportReport> {
    let db_path = default_db_path(paths);
    if !db_path.is_file() {
        bail!(
            "mechanics index not found at {}; run `poe2lab ingest` first",
            db_path.display()
        );
    }

    let (sup_res, graph_res, rest_res) = std::thread::scope(|s| {
        let sup_handle = s.spawn(|| {
            PobSupervisor::new(paths.clone(), EXPORT_BOOT_TIMEOUT, EXPORT_REQUEST_TIMEOUT)
        });
        let graph_handle = s.spawn(|| PassiveGraph::load_cached_from_workspace(paths));
        let rest_res = (|| -> Result<_> {
            let db = IndexDb::open_readonly(&db_path)?;
            let idx = ExportIndex::load(&db)?;
            let keys = OutputKeyRegistry::load_from_workspace(paths)?;
            Ok((
                db,
                idx,
                keys,
                MilestonesFile::load_from_workspace(paths)?,
                GuardrailsFile::load_from_workspace(paths)?,
                StarterGearProfileFile::load_from_workspace(paths)?,
            ))
        })();
        let sup_res: Result<PobSupervisor> = sup_handle
            .join()
            .map_err(|_| anyhow::anyhow!("PoB2 worker boot thread panicked"))
            .and_then(|r| r.map_err(Into::into));
        let graph_res = graph_handle
            .join()
            .map_err(|_| anyhow::anyhow!("PassiveGraph loader thread panicked"))
            .and_then(|r| r);
        (sup_res, graph_res, rest_res)
    });

    let mut sup = sup_res?;
    let graph = match graph_res {
        Ok(g) => g,
        Err(err) => {
            let _ = sup.shutdown();
            return Err(err);
        }
    };
    let (db, index, keys, milestones, guardrails, starter_profile) = match rest_res {
        Ok(v) => v,
        Err(err) => {
            let _ = sup.shutdown();
            return Err(err);
        }
    };
    let resources = ExportResources {
        db: &db,
        index: &index,
        graph: &graph,
        keys: &keys,
        milestones: &milestones,
        guardrails: &guardrails,
        starter_profile: &starter_profile,
    };
    let out =
        run_export_with_resources(paths, spec_input, opts, allow_illegal, &resources, &mut sup);
    let _ = sup.shutdown();
    out
}

pub(super) fn enforce_export_tree_legality(
    target_milestone: &str,
    target_tree_validation: &TreeValidationReport,
    staged_specs: &[StagedMilestoneSpec],
    allow_illegal: bool,
    install: bool,
) -> Result<()> {
    let mut illegal_reasons: Vec<String> = Vec::new();
    if !target_tree_validation.legal {
        illegal_reasons.push(format_tree_violations(
            &format!("target milestone '{target_milestone}'"),
            target_tree_validation,
        ));
    }
    for st in staged_specs {
        if !st.tree_validation.legal {
            illegal_reasons.push(format_tree_violations(
                &format!("staged milestone '{}'", st.milestone),
                &st.tree_validation,
            ));
        }
    }

    if illegal_reasons.is_empty() {
        return Ok(());
    }

    let summary = illegal_reasons.join(" | ");
    if install {
        bail!(
            "refusing to --install export with illegal passive tree(s) (disallowed even with --allow-illegal): {summary}"
        );
    }
    if !allow_illegal {
        bail!(
            "refusing to export build with illegal passive tree(s) (pass --allow-illegal to export locally without --install): {summary}"
        );
    }
    Ok(())
}

fn format_tree_violations(label: &str, report: &TreeValidationReport) -> String {
    let details: Vec<String> = report
        .violations
        .iter()
        .map(|v| format!("[Rule {} {}] {}", v.rule, v.code.as_str(), v.message))
        .collect();
    format!(
        "{label} ({} violation(s)): {}",
        report.violations.len(),
        details.join("; ")
    )
}

pub(super) fn resolve_slug(spec: &BuildSpec, base_spec_path: Option<&Path>) -> String {
    let trimmed = spec.meta.slug.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    if let Some(p) = base_spec_path {
        if let Some(stem) = p.file_stem().and_then(|s| s.to_str()).map(str::trim)
            && !stem.is_empty()
            && stem != "spec"
        {
            return stem.to_string();
        }
        if let Some(parent) = p
            .parent()
            .and_then(|d| d.file_name())
            .and_then(|s| s.to_str())
            .map(str::trim)
            && !parent.is_empty()
        {
            return parent.to_string();
        }
    }
    "unnamed-build".to_string()
}
