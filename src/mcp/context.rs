use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};

use super::context_stamp::{DbFileStamp, StampedValue, ensure_stamped};

use crate::config::{UpstreamPins, WorkspacePaths};
use crate::copilot::{
    DeathLogOptions, DeathLogReport, DeathLogResources, ItemEvalSession, finish_death_log,
    prepare_death_log_with_resources,
};
use crate::db::{ExportIndex, IndexDb, default_db_path};
use crate::export::ExportResources;
use crate::guardrails::{
    AuditContext, AuditResources, GuardrailsFile, MilestonesFile, OutputKeyRegistry,
    StarterGearProfileFile, guardrails_profile_path, milestones_profile_path,
    output_keys_fixture_path, starter_gear_profile_path,
};
use crate::pob::PobSupervisor;
use crate::tree::PassiveGraph;

/// Long-lived per-session resource cache owned by [`super::server::McpServer`], reusing one
/// persistent [`PobSupervisor`], read-only [`PassiveGraph`], stat-checked [`IndexDb`],
/// [`ExportIndex`], profile files, and [`ItemEvalSession`] across MCP tool calls.
#[derive(Default)]
pub struct McpSessionCache {
    pub(crate) supervisor: Option<PobSupervisor>,
    pub(crate) graph: Option<Arc<PassiveGraph>>,
    pub(crate) default_db: Option<StampedValue<IndexDb>>,
    override_db: Option<StampedValue<IndexDb>>,
    pub(crate) export_index: Option<ExportIndex>,
    pub(crate) keys: Option<StampedValue<OutputKeyRegistry>>,
    pub(crate) milestones: Option<StampedValue<MilestonesFile>>,
    pub(crate) guardrails: Option<StampedValue<GuardrailsFile>>,
    pub(crate) starter_profiles: Option<StampedValue<StarterGearProfileFile>>,
    pub(crate) upstream: Option<StampedValue<UpstreamPins>>,
    pub(crate) item_session: ItemEvalSession,
    item_session_seeded: bool,
}

impl McpSessionCache {
    pub fn with_supervisor(supervisor: Option<PobSupervisor>) -> Self {
        Self {
            supervisor,
            ..Self::default()
        }
    }

    pub fn worker_pid(&self) -> Option<u32> {
        self.supervisor.as_ref().and_then(PobSupervisor::worker_pid)
    }

    pub fn worker_restart_count(&self) -> u64 {
        self.supervisor
            .as_ref()
            .map_or(0, PobSupervisor::restart_count)
    }

    pub fn shutdown_worker(&mut self) -> Result<()> {
        if let Some(sup) = self.supervisor.take() {
            sup.shutdown()?;
        }
        Ok(())
    }

    pub(crate) fn default_db(&self) -> &IndexDb {
        &self.default_db.as_ref().expect("default db ensured").value
    }

    pub(crate) fn export_resources_with_sup(
        &mut self,
    ) -> (&mut PobSupervisor, ExportResources<'_>) {
        (
            self.supervisor.as_mut().expect("supervisor ensured"),
            ExportResources {
                db: &self.default_db.as_ref().expect("default db ensured").value,
                index: self.export_index.as_ref().expect("export index ensured"),
                graph: self.graph.as_deref().expect("graph ensured"),
                keys: &self.keys.as_ref().expect("keys ensured").value,
                milestones: &self.milestones.as_ref().expect("milestones ensured").value,
                guardrails: &self.guardrails.as_ref().expect("guardrails ensured").value,
                starter_profile: &self
                    .starter_profiles
                    .as_ref()
                    .expect("starter profiles ensured")
                    .value,
            },
        )
    }

    pub(crate) fn audit_resources<'a>(
        &'a mut self,
        paths: &'a WorkspacePaths,
    ) -> (&'a mut PobSupervisor, AuditResources<'a>, AuditContext<'a>) {
        (
            self.supervisor.as_mut().expect("supervisor ensured"),
            AuditResources {
                paths,
                graph: self.graph.as_deref().expect("graph ensured"),
                db: &self.default_db.as_ref().expect("default db ensured").value,
                keys: &self.keys.as_ref().expect("keys ensured").value,
                milestones: &self.milestones.as_ref().expect("milestones ensured").value,
                guardrails: &self.guardrails.as_ref().expect("guardrails ensured").value,
                starter_profiles: &self
                    .starter_profiles
                    .as_ref()
                    .expect("starter profiles ensured")
                    .value,
            },
            AuditContext {
                upstream: self.upstream.as_ref().map(|u| &u.value),
                export_index: self.export_index.as_ref(),
                skip_milestone_db_verify: false,
            },
        )
    }
}

/// Session resources passed into tool execution, borrowing [`McpSessionCache`] for one dispatch.
pub struct ToolExecutionContext<'a> {
    pub paths: &'a WorkspacePaths,
    pub boot_timeout: Duration,
    pub default_request_timeout: Duration,
    pub cache: &'a mut McpSessionCache,
}

impl<'a> ToolExecutionContext<'a> {
    pub(crate) fn ensure_graph(&mut self) -> Result<&PassiveGraph> {
        self.cache.graph = Some(PassiveGraph::load_cached_from_workspace(self.paths)?);
        Ok(self.cache.graph.as_deref().expect("graph ensured"))
    }

    pub(crate) fn ensure_supervisor(&mut self) -> Result<&mut PobSupervisor> {
        if self.cache.supervisor.is_none() {
            let sup = PobSupervisor::new(
                self.paths.clone(),
                self.boot_timeout,
                self.default_request_timeout,
            )
            .context("failed to boot persistent PoB2 worker supervisor")?;
            self.cache.supervisor = Some(sup);
        }
        Ok(self.cache.supervisor.as_mut().expect("supervisor ensured"))
    }

    pub(crate) fn ensure_supervisor_and_graph(&mut self) -> Result<()> {
        if self.cache.supervisor.is_none() && self.cache.graph.is_none() {
            let (paths, boot, req) = (self.paths, self.boot_timeout, self.default_request_timeout);
            let (sup_res, graph_res) = std::thread::scope(|s| {
                let h = s.spawn(|| {
                    PobSupervisor::new(paths.clone(), boot, req)
                        .context("failed to boot persistent PoB2 worker supervisor")
                });
                let g = PassiveGraph::load_cached_from_workspace(paths);
                let sr = h
                    .join()
                    .map_err(|_| anyhow::anyhow!("PoB2 supervisor boot thread panicked"))
                    .and_then(|r| r);
                (sr, g)
            });
            match (sup_res, graph_res) {
                (Ok(sup), Ok(graph)) => {
                    self.cache.supervisor = Some(sup);
                    self.cache.graph = Some(graph);
                }
                (Ok(sup), Err(err)) => {
                    let _ = sup.shutdown();
                    return Err(err);
                }
                (Err(err), _) => return Err(err),
            }
            return Ok(());
        }
        self.ensure_graph()?;
        self.ensure_supervisor()?;
        Ok(())
    }

    pub(crate) fn ensure_default_db(&mut self) -> Result<&IndexDb> {
        let db_path = default_db_path(self.paths);
        let (changed, _) = ensure_stamped(&mut self.cache.default_db, &db_path, || {
            IndexDb::open_readonly(&db_path)
        })?;
        if changed {
            self.cache.export_index = None;
        }
        Ok(self.cache.default_db())
    }

    pub(crate) fn ensure_db(&mut self, db_override: Option<&Path>) -> Result<&IndexDb> {
        let default_path = default_db_path(self.paths);
        let Some(override_path) = db_override.filter(|p| *p != default_path.as_path()) else {
            return self.ensure_default_db();
        };
        Ok(
            ensure_stamped(&mut self.cache.override_db, override_path, || {
                IndexDb::open_readonly(override_path)
            })?
            .1,
        )
    }

    pub(crate) fn ensure_keys(&mut self) -> Result<()> {
        let p = output_keys_fixture_path(self.paths);
        if ensure_stamped(&mut self.cache.keys, &p, || {
            OutputKeyRegistry::load_from_path(&p)
        })?
        .0
        {
            self.cache.item_session_seeded = false;
        }
        Ok(())
    }

    pub(crate) fn ensure_milestones(&mut self) -> Result<&MilestonesFile> {
        let p = milestones_profile_path(self.paths);
        Ok(ensure_stamped(&mut self.cache.milestones, &p, || {
            MilestonesFile::load_from_path(&p)
        })?
        .1)
    }

    pub(crate) fn ensure_guardrails(&mut self) -> Result<()> {
        let p = guardrails_profile_path(self.paths);
        ensure_stamped(&mut self.cache.guardrails, &p, || {
            GuardrailsFile::load_from_path(&p)
        })?;
        Ok(())
    }

    pub(crate) fn ensure_starter_profiles(&mut self) -> Result<()> {
        let p = starter_gear_profile_path(self.paths);
        ensure_stamped(&mut self.cache.starter_profiles, &p, || {
            StarterGearProfileFile::load_from_path(&p)
        })?;
        Ok(())
    }

    pub(crate) fn ensure_upstream(&mut self) -> Result<()> {
        let p = self.paths.vendor_lock();
        let paths = self.paths;
        if ensure_stamped(&mut self.cache.upstream, &p, || {
            Ok(UpstreamPins::from_lock(&paths.load_vendor_lock()?))
        })?
        .0
        {
            self.cache.item_session_seeded = false;
        }
        Ok(())
    }

    pub(crate) fn ensure_item_eval_session(&mut self) -> Result<()> {
        self.ensure_upstream()?;
        self.ensure_keys()?;
        if !self.cache.item_session_seeded {
            let cache = &mut *self.cache;
            let upstream = cache
                .upstream
                .as_ref()
                .expect("upstream ensured")
                .value
                .clone();
            let keys = cache.keys.as_ref().expect("keys ensured").value.clone();
            cache.item_session.set_shared_metadata(upstream, keys);
            cache.item_session_seeded = true;
        }
        self.ensure_supervisor()?;
        Ok(())
    }

    pub(crate) fn ensure_audit_resources(&mut self) -> Result<()> {
        self.ensure_supervisor_and_graph()?;
        self.ensure_default_db()?;
        self.ensure_keys()?;
        self.ensure_upstream()?;
        let _ = self.ensure_milestones()?;
        self.ensure_guardrails()?;
        self.ensure_starter_profiles()?;
        self.ensure_keys()?;
        self.ensure_supervisor()?;
        Ok(())
    }

    pub(crate) fn with_audit_resources<T>(
        &mut self,
        request_timeout_secs: Option<u64>,
        f: impl FnOnce(&mut PobSupervisor, AuditResources<'_>, AuditContext<'_>) -> Result<T>,
    ) -> Result<T> {
        self.ensure_audit_resources()?;
        self.run_with_timeout(request_timeout_secs, |paths, cache| {
            let (sup, res, audit_ctx) = cache.audit_resources(paths);
            f(sup, res, audit_ctx)
        })
    }

    pub(crate) fn ensure_export_resources(&mut self) -> Result<()> {
        let db_path = default_db_path(self.paths);
        let stamp = DbFileStamp::read(&db_path)?;
        let db_matches = self
            .cache
            .default_db
            .as_ref()
            .is_some_and(|c| c.stamp == stamp);
        if self.cache.graph.is_none() && !db_matches {
            let paths = self.paths;
            let (graph_res, db_idx_res) = std::thread::scope(|s| {
                let h = s.spawn(|| PassiveGraph::load_cached_from_workspace(paths));
                let db_res = (|| -> Result<(IndexDb, ExportIndex)> {
                    let db = IndexDb::open_readonly(&db_path)?;
                    let index = ExportIndex::load(&db)?;
                    Ok((db, index))
                })();
                let g_res = h
                    .join()
                    .map_err(|_| anyhow::anyhow!("PassiveGraph thread panicked"))
                    .and_then(|r| r);
                (g_res, db_res)
            });
            self.cache.graph = Some(graph_res?);
            let (db, index) = db_idx_res?;
            self.cache.default_db = Some(StampedValue { stamp, value: db });
            self.cache.export_index = Some(index);
        } else {
            self.ensure_graph()?;
            self.ensure_default_db()?;
            if self.cache.export_index.is_none() {
                self.cache.export_index = Some(ExportIndex::load(self.cache.default_db())?);
            }
        }
        let _ = self.ensure_milestones()?;
        self.ensure_guardrails()?;
        self.ensure_starter_profiles()?;
        self.ensure_keys()?;
        self.ensure_supervisor()?;
        Ok(())
    }

    pub(crate) fn run_with_timeout<T, F>(
        &mut self,
        request_timeout_secs: Option<u64>,
        f: F,
    ) -> Result<T>
    where
        F: FnOnce(&WorkspacePaths, &mut McpSessionCache) -> Result<T>,
    {
        if let Some(secs) = request_timeout_secs
            && let Some(sup) = self.cache.supervisor.as_mut()
        {
            sup.set_request_timeout(Duration::from_secs(secs));
        }
        let res = f(self.paths, self.cache);
        if request_timeout_secs.is_some()
            && let Some(sup) = self.cache.supervisor.as_mut()
        {
            sup.set_request_timeout(self.default_request_timeout);
        }
        res
    }

    pub(crate) fn execute_death_log_cached(
        &mut self,
        request_timeout_secs: Option<u64>,
        opts: &DeathLogOptions,
    ) -> Result<DeathLogReport> {
        self.ensure_guardrails()?;
        let prepared = prepare_death_log_with_resources(
            self.paths,
            opts,
            &DeathLogResources {
                guardrails: self.cache.guardrails.as_ref().map(|g| &g.value),
                ..Default::default()
            },
        )?;
        if !prepared.needs_live_worker() {
            return finish_death_log(
                self.paths,
                None,
                opts,
                prepared,
                &DeathLogResources::default(),
            );
        }
        self.ensure_supervisor_and_graph()?;
        self.ensure_default_db()?;
        self.ensure_keys()?;
        self.run_with_timeout(request_timeout_secs, |paths, cache| {
            let sup = cache.supervisor.as_mut().expect("supervisor ensured");
            let resources = DeathLogResources {
                graph: cache.graph.as_deref(),
                db: cache.default_db.as_ref().map(|c| &c.value),
                keys: cache.keys.as_ref().map(|k| &k.value),
                guardrails: cache.guardrails.as_ref().map(|g| &g.value),
            };
            finish_death_log(paths, Some(sup), opts, prepared, &resources)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn db_file_stamp_detects_atomic_replacement_and_invalidates_export_index() {
        let paths = WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
            .expect("workspace paths");
        let default_db = default_db_path(&paths);
        if !default_db.is_file() {
            return;
        }
        let tmp = tempfile::tempdir().expect("tempdir");
        let copy_a = tmp.path().join("copy.db");
        let copy_b = tmp.path().join("copy.db.new");
        fs::copy(&default_db, &copy_a).expect("copy db a");
        fs::copy(&default_db, &copy_b).expect("copy db b");

        let stamp_a = DbFileStamp::read(&copy_a).expect("stamp a");
        assert_eq!(stamp_a, DbFileStamp::read(&copy_a).expect("stamp a again"));

        fs::rename(&copy_b, &copy_a).expect("atomic rename");
        let stamp_b = DbFileStamp::read(&copy_a).expect("stamp b");
        #[cfg(unix)]
        assert_ne!(stamp_a, stamp_b);

        let mut cache = McpSessionCache::default();
        let mut ctx = ToolExecutionContext {
            paths: &paths,
            boot_timeout: Duration::from_secs(10),
            default_request_timeout: Duration::from_secs(10),
            cache: &mut cache,
        };
        assert!(ctx.ensure_db(Some(&copy_a)).is_ok());
        assert!(ctx.ensure_export_resources().is_ok());
        assert!(ctx.cache.export_index.is_some());
    }
}
