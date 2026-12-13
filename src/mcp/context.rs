use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};

use crate::config::{UpstreamPins, WorkspacePaths};
use crate::copilot::{
    DeathLogOptions, DeathLogReport, DeathLogResources, ItemEvalSession, finish_death_log,
    prepare_death_log_with_resources,
};
use crate::db::{ExportIndex, IndexDb, default_db_path};
use crate::export::ExportResources;
use crate::guardrails::{
    GuardrailsFile, MilestonesFile, OutputKeyRegistry, StarterGearProfileFile,
};
use crate::pob::PobSupervisor;
use crate::tree::PassiveGraph;

#[derive(Debug, Clone, PartialEq, Eq)]
struct DbFileStamp {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

impl DbFileStamp {
    fn read(path: &Path) -> Result<Self> {
        if !path.exists() {
            bail!(
                "mechanics index {} does not exist; run 'poe2lab ingest' first",
                path.display()
            );
        }
        let meta = fs::metadata(path)
            .with_context(|| format!("failed to stat mechanics index {}", path.display()))?;
        #[cfg(unix)]
        let (dev, ino) = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        Ok(Self {
            path: path.to_path_buf(),
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            dev,
            #[cfg(unix)]
            ino,
        })
    }
}

pub(crate) struct CachedIndexDb {
    stamp: DbFileStamp,
    pub(crate) db: IndexDb,
}

pub(crate) struct AuditResources<'a> {
    pub(crate) sup: &'a mut PobSupervisor,
    pub(crate) graph: &'a PassiveGraph,
    pub(crate) db: &'a IndexDb,
    pub(crate) keys: &'a OutputKeyRegistry,
    pub(crate) milestones: &'a MilestonesFile,
    pub(crate) guardrails: &'a GuardrailsFile,
    pub(crate) starter_profiles: &'a StarterGearProfileFile,
    pub(crate) upstream: Option<&'a UpstreamPins>,
    pub(crate) export_index: Option<&'a ExportIndex>,
}

/// Long-lived per-session resource cache owned by [`super::server::McpServer`], reusing one
/// persistent [`PobSupervisor`], read-only [`PassiveGraph`], stat-checked [`IndexDb`],
/// [`ExportIndex`], profile files, and [`ItemEvalSession`] across MCP tool calls.
#[derive(Default)]
pub struct McpSessionCache {
    pub(crate) supervisor: Option<PobSupervisor>,
    pub(crate) graph: Option<PassiveGraph>,
    pub(crate) default_db: Option<CachedIndexDb>,
    override_db: Option<CachedIndexDb>,
    pub(crate) export_index: Option<ExportIndex>,
    pub(crate) keys: Option<OutputKeyRegistry>,
    pub(crate) milestones: Option<MilestonesFile>,
    pub(crate) guardrails: Option<GuardrailsFile>,
    pub(crate) starter_profiles: Option<StarterGearProfileFile>,
    pub(crate) upstream: Option<UpstreamPins>,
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
        &self.default_db.as_ref().expect("default db ensured").db
    }

    pub(crate) fn export_resources(&self) -> ExportResources<'_> {
        ExportResources {
            db: self.default_db(),
            index: self.export_index.as_ref().expect("export index ensured"),
            graph: self.graph.as_ref().expect("graph ensured"),
            milestones: self.milestones.as_ref().expect("milestones ensured"),
            guardrails: self.guardrails.as_ref().expect("guardrails ensured"),
            starter_profile: self
                .starter_profiles
                .as_ref()
                .expect("starter profiles ensured"),
        }
    }

    pub(crate) fn audit_resources(&mut self) -> AuditResources<'_> {
        AuditResources {
            sup: self.supervisor.as_mut().expect("supervisor ensured"),
            graph: self.graph.as_ref().expect("graph ensured"),
            db: &self.default_db.as_ref().expect("default db ensured").db,
            keys: self.keys.as_ref().expect("keys ensured"),
            milestones: self.milestones.as_ref().expect("milestones ensured"),
            guardrails: self.guardrails.as_ref().expect("guardrails ensured"),
            starter_profiles: self
                .starter_profiles
                .as_ref()
                .expect("starter profiles ensured"),
            upstream: self.upstream.as_ref(),
            export_index: self.export_index.as_ref(),
        }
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
        if self.cache.graph.is_none() {
            self.cache.graph = Some(PassiveGraph::load_from_workspace(self.paths)?);
        }
        Ok(self.cache.graph.as_ref().expect("graph ensured"))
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
            let paths = self.paths;
            let boot_timeout = self.boot_timeout;
            let default_timeout = self.default_request_timeout;
            let (sup_res, graph_res) = std::thread::scope(|s| {
                let sup_handle = s.spawn(|| {
                    PobSupervisor::new(paths.clone(), boot_timeout, default_timeout)
                        .context("failed to boot persistent PoB2 worker supervisor")
                });
                let graph_res = PassiveGraph::load_from_workspace(paths);
                let sup_res = sup_handle
                    .join()
                    .map_err(|_| anyhow::anyhow!("PoB2 supervisor boot thread panicked"))
                    .and_then(|r| r);
                (sup_res, graph_res)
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
        let stamp = DbFileStamp::read(&db_path)?;
        let cache = &mut *self.cache;
        if !cache.default_db.as_ref().is_some_and(|c| c.stamp == stamp) {
            let db = IndexDb::open_readonly(&db_path)?;
            cache.default_db = Some(CachedIndexDb { stamp, db });
            cache.export_index = None;
        }
        Ok(self.cache.default_db())
    }

    pub(crate) fn ensure_db(&mut self, db_override: Option<&Path>) -> Result<&IndexDb> {
        let default_path = default_db_path(self.paths);
        let Some(override_path) = db_override.filter(|p| *p != default_path.as_path()) else {
            return self.ensure_default_db();
        };
        let stamp = DbFileStamp::read(override_path)?;
        let slot = &mut self.cache.override_db;
        if !slot.as_ref().is_some_and(|c| c.stamp == stamp) {
            let db = IndexDb::open_readonly(override_path)?;
            *slot = Some(CachedIndexDb { stamp, db });
        }
        Ok(&slot.as_ref().expect("override db ensured").db)
    }

    pub(crate) fn ensure_keys(&mut self) -> Result<()> {
        if self.cache.keys.is_none() {
            self.cache.keys = Some(OutputKeyRegistry::load_from_workspace(self.paths)?);
        }
        Ok(())
    }

    pub(crate) fn ensure_milestones(&mut self) -> Result<&MilestonesFile> {
        if self.cache.milestones.is_none() {
            self.cache.milestones = Some(MilestonesFile::load_from_workspace(self.paths)?);
        }
        Ok(self.cache.milestones.as_ref().expect("milestones ensured"))
    }

    pub(crate) fn ensure_guardrails(&mut self) -> Result<()> {
        if self.cache.guardrails.is_none() {
            self.cache.guardrails = Some(GuardrailsFile::load_from_workspace(self.paths)?);
        }
        Ok(())
    }

    pub(crate) fn ensure_starter_profiles(&mut self) -> Result<()> {
        if self.cache.starter_profiles.is_none() {
            self.cache.starter_profiles =
                Some(StarterGearProfileFile::load_from_workspace(self.paths)?);
        }
        Ok(())
    }

    fn ensure_upstream(&mut self) -> Result<()> {
        if self.cache.upstream.is_none() {
            let lock = self.paths.load_vendor_lock()?;
            self.cache.upstream = Some(UpstreamPins::from_lock(&lock));
        }
        Ok(())
    }

    pub(crate) fn ensure_item_eval_session(&mut self) -> Result<()> {
        self.ensure_upstream()?;
        self.ensure_keys()?;
        if !self.cache.item_session_seeded {
            let cache = &mut *self.cache;
            let upstream = cache.upstream.as_ref().expect("upstream ensured").clone();
            let keys = cache.keys.as_ref().expect("keys ensured").clone();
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
        Ok(())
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
                let graph_handle = s.spawn(|| PassiveGraph::load_from_workspace(paths));
                let db_idx_res = (|| -> Result<(IndexDb, ExportIndex)> {
                    let db = IndexDb::open_readonly(&db_path)?;
                    let index = ExportIndex::load(&db)?;
                    Ok((db, index))
                })();
                let graph_res = graph_handle
                    .join()
                    .map_err(|_| anyhow::anyhow!("PassiveGraph loader thread panicked"))
                    .and_then(|r| r);
                (graph_res, db_idx_res)
            });
            self.cache.graph = Some(graph_res?);
            let (db, index) = db_idx_res?;
            self.cache.default_db = Some(CachedIndexDb { stamp, db });
            self.cache.export_index = Some(index);
        } else {
            self.ensure_graph()?;
            self.ensure_default_db()?;
            if self.cache.export_index.is_none() {
                let index = ExportIndex::load(self.cache.default_db())?;
                self.cache.export_index = Some(index);
            }
        }
        let _ = self.ensure_milestones()?;
        self.ensure_guardrails()?;
        self.ensure_starter_profiles()?;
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
        let prepared = {
            let resources = DeathLogResources {
                guardrails: self.cache.guardrails.as_ref(),
                ..Default::default()
            };
            prepare_death_log_with_resources(self.paths, opts, &resources)?
        };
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
                graph: cache.graph.as_ref(),
                db: cache.default_db.as_ref().map(|c| &c.db),
                keys: cache.keys.as_ref(),
                guardrails: cache.guardrails.as_ref(),
            };
            finish_death_log(paths, Some(sup), opts, prepared, &resources)
        })
    }
}

#[cfg(test)]
mod tests {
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
