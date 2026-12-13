use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result};

use crate::buildspec::{BuildSpec, InputFormat, buildspec_to_xml, load_buildspec_input};
use crate::config::WorkspacePaths;
use crate::eval::UpstreamPins;
use crate::guardrails::{OutputKeyRegistry, milestones_profile_path};
use crate::pob::{DeltaRequestOptions, EvalOutput, EvalRequestOptions, PobSupervisor};

pub const ITEM_EVAL_OUTPUT_KEYS: &[&str] = &[
    "FullDPS",
    "CombinedDPS",
    "TotalDPS",
    "TotalDotDPS",
    "TotalEHP",
    "Life",
    "EnergyShield",
    "Armour",
    "Evasion",
    "PhysicalMaximumHitTaken",
    "FireMaximumHitTaken",
    "ColdMaximumHitTaken",
    "LightningMaximumHitTaken",
    "ChaosMaximumHitTaken",
    "FireResist",
    "ColdResist",
    "LightningResist",
    "ChaosResist",
    "FireResistOverCap",
    "ColdResistOverCap",
    "LightningResistOverCap",
    "ChaosResistOverCap",
    "Str",
    "Dex",
    "Int",
    "ReqStr",
    "ReqStrString",
    "ReqDex",
    "ReqDexString",
    "ReqInt",
    "ReqIntString",
    "Spirit",
    "SpiritUnreserved",
    "Mana",
    "ManaUnreserved",
];

pub(crate) const ITEM_EVAL_BASELINE_OPTS: EvalRequestOptions<'static> = EvalRequestOptions {
    include_coverage: Some(false),
    include_warnings: Some(false),
    output_keys: Some(ITEM_EVAL_OUTPUT_KEYS),
    include_skill_dps: Some(false),
    include_minion_outputs: Some(false),
};

pub(crate) const ITEM_EVAL_DELTA_OPTS: DeltaRequestOptions<'static> = DeltaRequestOptions {
    output_keys: Some(ITEM_EVAL_OUTPUT_KEYS),
    include_skill_dps: Some(false),
    include_minion_outputs: Some(false),
    include_requirement_warnings: Some(false),
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

impl FileStamp {
    fn read(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        if !meta.is_file() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Some(Self {
                modified: meta.modified().ok(),
                len: meta.len(),
                dev: meta.dev(),
                ino: meta.ino(),
            })
        }
        #[cfg(not(unix))]
        {
            Some(Self {
                modified: meta.modified().ok(),
                len: meta.len(),
            })
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrackedFile {
    path: PathBuf,
    stamp: Option<FileStamp>,
}

impl TrackedFile {
    fn capture(path: PathBuf) -> Self {
        let stamp = FileStamp::read(&path);
        Self { path, stamp }
    }

    fn matches_disk(&self) -> bool {
        FileStamp::read(&self.path) == self.stamp
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WorkerStateKey {
    worker_pid: Option<u32>,
    restart_count: u64,
    state_id: u64,
}

pub(crate) struct CachedBuildContext {
    build_input: String,
    milestone_override: Option<String>,
    tracked_files: Vec<TrackedFile>,
    pub(crate) source: String,
    pub(crate) format: InputFormat,
    pub(crate) resolved_milestone: Option<String>,
    pub(crate) spec: BuildSpec,
    pub(crate) xml: String,
    pub(crate) xml_hash: u64,
    loaded_state: Option<WorkerStateKey>,
    pub(crate) baselines: BTreeMap<(u8, usize), EvalOutput>,
}

/// Persistent session cache for repeated `item-eval` calls (`watch`, MCP `item_eval`, and UI),
/// avoiding repeated spec parsing, XML rendering, PoB2 worker reloads, baseline evaluations, and
/// off-hand `valid_slots` lookups while invalidating automatically on spec edits or worker state
/// changes.
#[derive(Default)]
pub struct ItemEvalSession {
    upstream: Option<UpstreamPins>,
    keys: Option<OutputKeyRegistry>,
    cached_build: Option<CachedBuildContext>,
    offhand_type_cache: BTreeMap<(u64, u64), Option<String>>,
}

impl ItemEvalSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_shared_metadata(upstream: UpstreamPins, keys: OutputKeyRegistry) -> Self {
        Self {
            upstream: Some(upstream),
            keys: Some(keys),
            cached_build: None,
            offhand_type_cache: BTreeMap::new(),
        }
    }

    pub fn set_shared_metadata(&mut self, upstream: UpstreamPins, keys: OutputKeyRegistry) {
        self.upstream = Some(upstream);
        self.keys = Some(keys);
    }

    pub fn invalidate(&mut self) {
        self.cached_build = None;
        self.offhand_type_cache.clear();
    }

    pub fn cached_xml_hash(&self) -> Option<u64> {
        self.cached_build.as_ref().map(|b| b.xml_hash)
    }

    pub fn cached_state_id(&self) -> Option<u64> {
        self.cached_build
            .as_ref()
            .and_then(|b| b.loaded_state.map(|s| s.state_id))
    }

    pub fn cached_baseline_count(&self) -> usize {
        self.cached_build.as_ref().map_or(0, |b| b.baselines.len())
    }

    pub fn cached_offhand_count(&self) -> usize {
        self.offhand_type_cache.len()
    }

    pub(crate) fn ensure_metadata(&mut self, paths: &WorkspacePaths) -> Result<()> {
        if self.upstream.is_none() {
            let lock = paths.load_vendor_lock()?;
            self.upstream = Some(UpstreamPins::from_lock(&lock));
        }
        if self.keys.is_none() {
            self.keys = Some(OutputKeyRegistry::load_from_workspace(paths)?);
        }
        Ok(())
    }

    pub(crate) fn prepare_build(
        &mut self,
        paths: &WorkspacePaths,
        sup: &mut PobSupervisor,
        build_input: &str,
        milestone: Option<&str>,
    ) -> Result<u64> {
        self.ensure_metadata(paths)?;

        let cache_valid = self.cached_build.as_ref().is_some_and(|cached| {
            cached.build_input == build_input
                && cached.milestone_override.as_deref() == milestone
                && cached.tracked_files.iter().all(TrackedFile::matches_disk)
        });

        if !cache_valid {
            let tracked_files = collect_tracked_files(paths, build_input, milestone);
            let loaded_build = load_buildspec_input(build_input, milestone, Some(paths))?;
            let is_xml_or_code = matches!(
                loaded_build.format,
                InputFormat::Pob2Xml | InputFormat::ShareCode
            );
            let (resolved_milestone, xml) = if is_xml_or_code && milestone.is_none() {
                let raw_xml = loaded_build
                    .raw_xml
                    .clone()
                    .expect("XML/share-code load always populates raw_xml");
                (None, raw_xml)
            } else {
                let rendered =
                    buildspec_to_xml(&loaded_build.spec, &loaded_build.milestone_context)
                        .with_context(|| {
                            format!(
                                "failed to render milestone `{}` PoB2 XML for {}",
                                loaded_build.milestone, loaded_build.source
                            )
                        })?;
                (Some(loaded_build.milestone.clone()), rendered)
            };
            let xml_hash = fnv1a_64(xml.as_bytes());
            self.cached_build = Some(CachedBuildContext {
                build_input: build_input.to_string(),
                milestone_override: milestone.map(ToOwned::to_owned),
                tracked_files,
                source: loaded_build.source,
                format: loaded_build.format,
                resolved_milestone,
                spec: loaded_build.spec,
                xml,
                xml_hash,
                loaded_state: None,
                baselines: BTreeMap::new(),
            });
            self.offhand_type_cache.clear();
        }

        let cached = self.cached_build.as_mut().expect("cached build ensured");
        let load_res = sup
            .ensure_loaded_xml(&cached.xml)
            .context("failed to load build into PoB2 worker for item-eval")?;
        let state_key = WorkerStateKey {
            worker_pid: sup.worker_pid(),
            restart_count: sup.restart_count(),
            state_id: load_res.state_id,
        };
        if cached.loaded_state != Some(state_key) {
            cached.baselines.clear();
            self.offhand_type_cache.clear();
            cached.loaded_state = Some(state_key);
        }
        Ok(load_res.state_id)
    }

    pub(crate) fn ensure_baseline(
        &mut self,
        sup: &mut PobSupervisor,
        ws: u8,
        group: usize,
    ) -> Result<()> {
        let cached = self.cached_build.as_mut().expect("cached build ensured");
        if cached.baselines.contains_key(&(ws, group)) {
            return Ok(());
        }
        let base_eval = sup
            .eval_with_options(Some(ws), Some(group), &ITEM_EVAL_BASELINE_OPTS)
            .with_context(|| format!("failed to evaluate baseline on weapon set {ws}"))?;
        cached.baselines.insert((ws, group), base_eval);
        Ok(())
    }

    pub(crate) fn upstream(&self) -> &UpstreamPins {
        self.upstream.as_ref().expect("upstream ensured")
    }

    pub(crate) fn keys(&self) -> &OutputKeyRegistry {
        self.keys.as_ref().expect("keys ensured")
    }

    pub(crate) fn cached_build(&self) -> &CachedBuildContext {
        self.cached_build.as_ref().expect("cached build ensured")
    }

    pub(crate) fn lookup_or_query_offhand_type(
        &mut self,
        sup: &mut PobSupervisor,
        state_id: u64,
        offhand_raw: &str,
    ) -> Option<String> {
        let raw_hash = fnv1a_64(offhand_raw.as_bytes());
        self.offhand_type_cache
            .entry((state_id, raw_hash))
            .or_insert_with(|| sup.valid_slots(offhand_raw).ok().map(|info| info.item_type))
            .clone()
    }
}

pub(crate) fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x00000100000001b3);
    }
    hash
}

fn collect_tracked_files(
    paths: &WorkspacePaths,
    build_input: &str,
    milestone: Option<&str>,
) -> Vec<TrackedFile> {
    let mut tracked = vec![TrackedFile::capture(milestones_profile_path(paths))];
    let trimmed = build_input.trim();
    if !trimmed.is_empty() && !trimmed.contains('\n') && !trimmed.contains('\r') {
        let candidate = Path::new(trimmed);
        if candidate.is_file() {
            tracked.push(TrackedFile::capture(candidate.to_path_buf()));
            if let Some(ms) = milestone.map(str::trim).filter(|s| !s.is_empty())
                && let Some(parent) = candidate.parent()
            {
                let stem = candidate.file_stem().and_then(|s| s.to_str());
                if let Some(s) = stem.filter(|s| !s.is_empty()) {
                    tracked.push(TrackedFile::capture(parent.join(format!("{s}.{ms}.toml"))));
                    tracked.push(TrackedFile::capture(parent.join(format!("{s}.{ms}.json"))));
                }
                if stem != Some("spec") {
                    tracked.push(TrackedFile::capture(parent.join(format!("spec.{ms}.toml"))));
                    tracked.push(TrackedFile::capture(parent.join(format!("spec.{ms}.json"))));
                }
            }
        }
    }
    tracked
}
