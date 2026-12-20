use std::path::Path;

use anyhow::Result;
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::buildspec::load_buildspec_input;
use crate::character::ResolvedSpecTarget;
use crate::eval::{EvalOptions, evaluate_loaded_with_supervisor};
use crate::guardrails::{
    AuditOptions, AuditReport, apply_requested_milestone_if_needed,
    audit_spec_with_eval_and_context,
};
use crate::pob::headline::ReportDetail;

use super::context::ToolExecutionContext;
use super::protocol::{CallToolResult, ToolDefinition};
use super::schema::{
    p_build, p_char, p_detail, p_int, p_ms, p_prof, p_strs, p_sws, p_to, p_ws, tool_def,
};
use super::tools::PROFILES;
use super::validation::{
    DispatchRes, exec_json, invalid_arg, parse_tool_args, resolve_mcp_target, validate_enum_opt,
    validate_non_empty, validate_positive_opt, validate_weapon_set_opt,
};

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct EvalToolArgs {
    input: Option<String>,
    #[serde(rename = "char")]
    char_slug: Option<String>,
    milestone: Option<String>,
    weapon_set: Option<u8>,
    main_socket_group: Option<usize>,
    request_timeout_secs: Option<u64>,
    detail: ReportDetail,
    outputs: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct AuditToolArgs {
    spec: Option<String>,
    #[serde(rename = "char")]
    char_slug: Option<String>,
    profile: Option<String>,
    milestone: Option<String>,
    strict_ws_pool: bool,
    request_timeout_secs: Option<u64>,
    detail: ReportDetail,
}

pub(super) fn eval_tool_definition() -> ToolDefinition {
    tool_def(
        "eval",
        "Evaluate a BuildSpec, PoB2 XML, share code, or character against headless PoB2. Returns a headline (DPS, EHP, max hits, resists, attributes against requirements, coverage issues) by default; pass detail=full for all PoB2 outputs or outputs=[...] for specific extra keys.",
        [
            p_build("input"),
            p_char(),
            p_ms(),
            p_ws(),
            p_int(
                "main_socket_group",
                1,
                None,
                "Optional 1-based main socket group index.",
            ),
            p_detail(),
            p_strs(
                "outputs",
                "Extra PoB2 output keys to include with the headline, for example [\"PoisonDPS\"]. Not allowed with detail=full.",
            ),
            p_to(),
        ],
        &[],
    )
}

pub(super) fn audit_tool_definition() -> ToolDefinition {
    tool_def(
        "audit",
        "Run the 6-pass Anti-PoB-Warrior guardrail audit using the persistent PoB2 worker. Returns pass/fail per pass, every warning and error finding, and headline metrics by default; pass detail=full for every pass report.",
        [
            p_build("spec"),
            p_char(),
            p_prof(),
            p_ms(),
            p_sws(),
            p_detail(),
            p_to(),
        ],
        &[],
    )
}

pub(super) fn dispatch_eval(
    ctx: &mut ToolExecutionContext<'_>,
    args_value: JsonValue,
) -> DispatchRes<CallToolResult> {
    let a: EvalToolArgs = parse_tool_args("eval", args_value)?;
    validate_weapon_set_opt(a.weapon_set)?;
    validate_positive_opt(a.main_socket_group.map(|v| v as u64), "main_socket_group")?;
    validate_positive_opt(a.request_timeout_secs, "request_timeout_secs")?;
    if a.detail == ReportDetail::Full && !a.outputs.is_empty() {
        return Err(invalid_arg("'outputs' cannot be used with detail='full'"));
    }
    for key in &a.outputs {
        validate_non_empty(key, "outputs")?;
    }
    let target = resolve_mcp_target(
        ctx.paths,
        a.input.as_deref(),
        a.char_slug.as_deref(),
        "input",
        false,
    )?;
    let opts = EvalOptions {
        milestone: a.milestone.or(target.default_milestone),
        weapon_set: a.weapon_set,
        main_socket_group: a.main_socket_group,
    };
    let res = (|| {
        ctx.ensure_upstream()?;
        ctx.ensure_supervisor()?;
        let loaded =
            load_buildspec_input(&target.input, opts.milestone.as_deref(), Some(ctx.paths))?;
        ctx.run_with_timeout(a.request_timeout_secs, |_paths, cache| {
            let sup = cache.supervisor.as_mut().expect("supervisor ensured");
            let upstream = &cache.upstream.as_ref().expect("upstream ensured").value;
            evaluate_loaded_with_supervisor(sup, &loaded, upstream, &opts)
        })
    })();
    match (a.detail, res) {
        (ReportDetail::Headline, Ok(report)) => exec_json(Ok(report.headline(&a.outputs))),
        (_, res) => exec_json(res),
    }
}

pub(super) fn dispatch_audit(
    ctx: &mut ToolExecutionContext<'_>,
    args_value: JsonValue,
) -> DispatchRes<CallToolResult> {
    let a: AuditToolArgs = parse_tool_args("audit", args_value)?;
    validate_enum_opt(a.profile.as_deref(), "profile", PROFILES)?;
    validate_positive_opt(a.request_timeout_secs, "request_timeout_secs")?;
    let detail = a.detail;
    let target = resolve_mcp_target(
        ctx.paths,
        a.spec.as_deref(),
        a.char_slug.as_deref(),
        "spec",
        false,
    )?;
    match (detail, execute_audit(ctx, target, a)) {
        (ReportDetail::Headline, Ok(report)) => exec_json(Ok(report.headline())),
        (_, res) => exec_json(res),
    }
}

fn execute_audit(
    ctx: &mut ToolExecutionContext<'_>,
    target: ResolvedSpecTarget,
    a: AuditToolArgs,
) -> Result<AuditReport> {
    let ms = a.milestone.or(target.default_milestone);
    let mut loaded = load_buildspec_input(&target.input, ms.as_deref(), Some(ctx.paths))?;
    let milestones = ctx.ensure_milestones()?;
    apply_requested_milestone_if_needed(
        &mut loaded.spec,
        loaded.format,
        Some(Path::new(&loaded.source)),
        milestones,
        ms.as_deref(),
    )?;
    let opts = AuditOptions {
        profile: a.profile.or(target.default_profile),
        milestone: ms,
        strict_ws_pool: a.strict_ws_pool,
        skip_starter_gear: false,
    };
    ctx.with_audit_resources(a.request_timeout_secs, |sup, res, audit_ctx| {
        audit_spec_with_eval_and_context(
            sup,
            res,
            loaded.source,
            loaded.format,
            &loaded.spec,
            &opts,
            audit_ctx,
        )
        .map(|out| out.report)
    })
}
