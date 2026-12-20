use std::path::Path;

use serde::Deserialize;
use serde_json::{Value as JsonValue, json};

use crate::buildspec::load_buildspec_input;
use crate::guardrails::apply_requested_milestone_if_needed;
use crate::optimizer::{NodePatch, ServiceInput, WhatIfOptions, what_if_with_supervisor};

use super::context::ToolExecutionContext;
use super::protocol::{CallToolResult, ToolDefinition};
use super::schema::{p_bool, p_build, p_char, p_ms, p_prof, p_sws, p_to, tool_def};
use super::tools::PROFILES;
use super::validation::{
    DispatchRes, exec_json, invalid_arg, parse_tool_args, resolve_mcp_target, validate_enum_opt,
    validate_positive_opt,
};

const DESCRIPTION: &str = "Test passive-tree changes on one build in one call, as Tier A PoB2 deltas against the loaded build. `patches`: each patch adds and/or removes nodes; removing a node also removes the nodes that only connected through it (listed in `cascade`). `explain: true` scores removing each removable main-tree branch, sorted by DPS% plus EHP% per point, lowest first. Each row gives points, dps_pct, ehp_pct, attributes now below requirement as [value, required], new PoB2 requirement warnings, guardrail barrier terms that changed, and breaks=true when a requirement or guardrail gets worse. Confirm a chosen change with eval or audit on a saved spec.";

fn def_max_branch_nodes() -> usize {
    14
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct WhatIfToolArgs {
    spec: Option<String>,
    #[serde(rename = "char")]
    char_slug: Option<String>,
    live: bool,
    milestone: Option<String>,
    profile: Option<String>,
    strict_ws_pool: bool,
    patches: Vec<NodePatch>,
    explain: bool,
    #[serde(default = "def_max_branch_nodes")]
    max_branch_nodes: usize,
    request_timeout_secs: Option<u64>,
}

pub(super) fn tool_definition() -> ToolDefinition {
    let patches_prop = (
        "patches",
        json!({
            "type": "array",
            "maxItems": 32,
            "description": "Changes to test, each scored against the unchanged build.",
            "items": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "label": { "type": "string" },
                    "add": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id"],
                            "properties": {
                                "id": { "type": "integer", "minimum": 0 },
                                "weapon_set": { "type": "integer", "minimum": 0, "maximum": 3, "default": 0 },
                                "attribute": { "type": "string", "enum": ["str", "dex", "int"], "description": "Required for generic Attribute nodes." },
                                "variant_effect_id": { "type": "integer", "minimum": 0 }
                            }
                        }
                    },
                    "remove": { "type": "array", "items": { "type": "integer", "minimum": 0 } }
                }
            }
        }),
    );
    let max_branch_prop = (
        "max_branch_nodes",
        json!({
            "type": "integer",
            "minimum": 1,
            "maximum": 40,
            "default": 14,
            "description": "Largest branch explain mode considers."
        }),
    );
    tool_def(
        "what_if",
        DESCRIPTION,
        [
            p_build("spec"),
            p_char(),
            p_bool(
                "live",
                false,
                "Use the character's live.toml at its current milestone instead of spec.toml. Not allowed with spec.",
            ),
            p_ms(),
            p_prof(),
            p_sws(),
            patches_prop,
            p_bool(
                "explain",
                false,
                "Score removing every removable main-tree branch.",
            ),
            max_branch_prop,
            p_to(),
        ],
        &[],
    )
}

pub(super) fn dispatch(
    ctx: &mut ToolExecutionContext<'_>,
    args_value: JsonValue,
) -> DispatchRes<CallToolResult> {
    let a: WhatIfToolArgs = parse_tool_args("what_if", args_value)?;
    if a.live && a.spec.is_some() {
        return Err(invalid_arg("cannot specify both 'live' and 'spec'"));
    }
    validate_enum_opt(a.profile.as_deref(), "profile", PROFILES)?;
    validate_positive_opt(a.request_timeout_secs, "request_timeout_secs")?;
    if a.patches.len() > 32 {
        return Err(invalid_arg("'patches' must have at most 32 items"));
    }
    if a.patches.is_empty() && !a.explain {
        return Err(invalid_arg("what_if requires 'patches' or 'explain: true'"));
    }
    if !(1..=40).contains(&a.max_branch_nodes) {
        return Err(invalid_arg("'max_branch_nodes' must be between 1 and 40"));
    }
    for (idx, patch) in a.patches.iter().enumerate() {
        for add in &patch.add {
            if add.weapon_set > 3 {
                return Err(invalid_arg(format!(
                    "patch {idx} has invalid weapon_set {} for node {}",
                    add.weapon_set, add.id
                )));
            }
        }
    }
    let target = resolve_mcp_target(
        ctx.paths,
        a.spec.as_deref(),
        a.char_slug.as_deref(),
        "spec",
        a.live,
    )?;
    let ms = a.milestone.or(target.default_milestone);
    let profile = a.profile.or(target.default_profile);
    let opts = WhatIfOptions {
        milestone: ms.clone(),
        profile,
        strict_ws_pool: a.strict_ws_pool,
        patches: a.patches,
        explain: a.explain,
        max_branch_nodes: a.max_branch_nodes,
    };
    exec_json((|| {
        let mut loaded = load_buildspec_input(&target.input, ms.as_deref(), Some(ctx.paths))?;
        let milestones = ctx.ensure_milestones()?;
        apply_requested_milestone_if_needed(
            &mut loaded.spec,
            loaded.format,
            Some(Path::new(&loaded.source)),
            milestones,
            ms.as_deref(),
        )?;
        ctx.with_audit_resources(a.request_timeout_secs, |sup, res, _| {
            what_if_with_supervisor(
                sup,
                &res,
                ServiceInput {
                    source: loaded.source,
                    input_format: loaded.format,
                    spec: &loaded.spec,
                },
                &opts,
            )
        })
    })())
}
