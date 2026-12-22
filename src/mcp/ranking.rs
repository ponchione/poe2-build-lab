use anyhow::Result;
use serde::Deserialize;

use crate::buildspec::load_buildspec_input;
use crate::character::ResolvedSpecTarget;
use crate::optimizer::{
    SensitivityOptions, SensitivityServiceReport, SensitivitySortBy, ServiceInput,
    SupportRankMetric, SupportRankOptions, SupportsServiceReport, sensitivity_with_supervisor,
    supports_with_supervisor,
};
use crate::pob::headline::ReportDetail;

use super::context::ToolExecutionContext;
use super::tools::{def_true, def_usize};

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct SupportsToolArgs {
    pub(super) spec: Option<String>,
    #[serde(rename = "char")]
    pub(super) char_slug: Option<String>,
    #[serde(default = "def_usize::<1>")]
    pub(super) group: usize,
    pub(super) replace_gem: Option<usize>,
    pub(super) stat_set: Option<u32>,
    pub(super) milestone: Option<String>,
    pub(super) weapon_set: Option<u8>,
    pub(super) metric: SupportRankMetric,
    #[serde(default = "def_usize::<25>")]
    pub(super) top: usize,
    pub(super) candidate_supports: Vec<String>,
    pub(super) include_same_family: bool,
    pub(super) exclude_conditional: bool,
    pub(super) exclude_unverified: bool,
    pub(super) level: Option<u32>,
    pub(super) quality: u32,
    pub(super) detail: ReportDetail,
    pub(super) request_timeout_secs: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct SensitivityToolArgs {
    pub(super) spec: Option<String>,
    #[serde(rename = "char")]
    pub(super) char_slug: Option<String>,
    pub(super) milestone: Option<String>,
    pub(super) weapon_set: Option<u8>,
    pub(super) group: Option<usize>,
    pub(super) sort: SensitivitySortBy,
    #[serde(default = "def_true")]
    pub(super) use_full_dps: bool,
    pub(super) detail: ReportDetail,
    pub(super) request_timeout_secs: Option<u64>,
}

pub(super) fn execute_supports(
    ctx: &mut ToolExecutionContext<'_>,
    target: ResolvedSpecTarget,
    a: SupportsToolArgs,
) -> Result<SupportsServiceReport> {
    let ms = a.milestone.or(target.default_milestone);
    let loaded = load_buildspec_input(&target.input, ms.as_deref(), Some(ctx.paths))?;
    let opts = SupportRankOptions {
        milestone: ms,
        group_index: a.group,
        replace_gem_index: a.replace_gem,
        stat_set: a.stat_set,
        weapon_set: a.weapon_set,
        metric: a.metric,
        top_n: a.top,
        candidate_support_ids: (!a.candidate_supports.is_empty()).then_some(a.candidate_supports),
        skip_same_family: !a.include_same_family,
        exclude_conditional: a.exclude_conditional,
        exclude_unverified_coverage: a.exclude_unverified,
        level: a.level,
        quality: a.quality,
    };
    ctx.ensure_supervisor()?;
    ctx.ensure_default_db()?;
    ctx.ensure_keys()?;
    let _ = ctx.ensure_milestones()?;
    ctx.run_with_timeout(a.request_timeout_secs, |paths, cache| {
        let sup = cache.supervisor.as_mut().expect("supervisor ensured");
        let db = &cache.default_db.as_ref().expect("default db ensured").value;
        let keys = &cache.keys.as_ref().expect("keys ensured").value;
        let milestones = &cache.milestones.as_ref().expect("milestones ensured").value;
        supports_with_supervisor(
            paths,
            sup,
            db,
            keys,
            milestones,
            ServiceInput {
                source: loaded.source,
                input_format: loaded.format,
                spec: &loaded.spec,
            },
            &opts,
        )
    })
}

pub(super) fn execute_sensitivity(
    ctx: &mut ToolExecutionContext<'_>,
    target: ResolvedSpecTarget,
    a: SensitivityToolArgs,
) -> Result<SensitivityServiceReport> {
    let ms = a.milestone.or(target.default_milestone);
    let loaded = load_buildspec_input(&target.input, ms.as_deref(), Some(ctx.paths))?;
    let opts = SensitivityOptions {
        milestone: ms,
        weapon_set: a.weapon_set,
        main_socket_group: a.group,
        use_full_dps: a.use_full_dps,
        sort_by: a.sort,
        probes: None,
        plan: None,
    };
    ctx.ensure_supervisor()?;
    ctx.ensure_keys()?;
    let _ = ctx.ensure_milestones()?;
    ctx.run_with_timeout(a.request_timeout_secs, |paths, cache| {
        let sup = cache.supervisor.as_mut().expect("supervisor ensured");
        let keys = &cache.keys.as_ref().expect("keys ensured").value;
        let milestones = &cache.milestones.as_ref().expect("milestones ensured").value;
        sensitivity_with_supervisor(
            paths,
            sup,
            keys,
            milestones,
            ServiceInput {
                source: loaded.source,
                input_format: loaded.format,
                spec: &loaded.spec,
            },
            &opts,
        )
    })
}
