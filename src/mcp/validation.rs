use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::character::{
    ResolvedSpecTarget, resolve_live_spec_target, resolve_spec_target,
    validate_slug as validate_character_slug,
};
use crate::config::WorkspacePaths;

use super::protocol::CallToolResult;
use super::tools::ToolDispatchError;

pub(super) type DispatchRes<T> = std::result::Result<T, ToolDispatchError>;

pub(super) fn invalid_arg(msg: impl Into<String>) -> ToolDispatchError {
    ToolDispatchError::InvalidArguments(msg.into())
}

pub(super) fn validate_non_empty(s: &str, field: &str) -> DispatchRes<()> {
    if s.trim().is_empty() {
        return Err(invalid_arg(format!("'{field}' must not be empty")));
    }
    Ok(())
}

pub(super) fn validate_slug(slug: &str) -> DispatchRes<()> {
    validate_character_slug(slug.trim())
        .map(|_| ())
        .map_err(|e| invalid_arg(e.to_string()))
}

pub(super) fn validate_slug_opt(slug: Option<&str>) -> DispatchRes<()> {
    slug.map_or(Ok(()), validate_slug)
}

pub(super) fn resolve_mcp_target(
    paths: &WorkspacePaths,
    explicit: &Option<String>,
    char_slug: &Option<String>,
    explicit_field: &str,
    live: bool,
) -> DispatchRes<ResolvedSpecTarget> {
    let (explicit, char_slug) = (explicit.as_deref(), char_slug.as_deref());
    validate_target_args(explicit, char_slug, explicit_field)?;
    if live {
        resolve_live_spec_target(paths, explicit, char_slug)
    } else {
        resolve_spec_target(paths, explicit, char_slug)
    }
    .map_err(ToolDispatchError::ExecutionFailed)
}

pub(super) fn validate_target_args(
    explicit: Option<&str>,
    char_slug: Option<&str>,
    explicit_field: &str,
) -> DispatchRes<()> {
    if explicit.is_some() && char_slug.is_some() {
        return Err(invalid_arg(format!(
            "cannot specify both '{explicit_field}' and 'char'"
        )));
    }
    if let Some(raw) = explicit {
        validate_non_empty(raw, explicit_field)?;
    }
    validate_slug_opt(char_slug)
}

pub(super) fn parse_tool_args<T: for<'de> Deserialize<'de>>(
    tool_name: &str,
    val: JsonValue,
) -> DispatchRes<T> {
    serde_json::from_value(val)
        .map_err(|err| invalid_arg(format!("invalid arguments for tool '{tool_name}': {err}")))
}

pub(super) fn exec_json<T: Serialize>(res: anyhow::Result<T>) -> DispatchRes<CallToolResult> {
    let report = res.map_err(ToolDispatchError::ExecutionFailed)?;
    CallToolResult::from_serializable(&report)
        .context("failed to serialize tool report to JSON")
        .map_err(ToolDispatchError::ExecutionFailed)
}

pub(super) fn validate_positive(v: u64, field: &str) -> DispatchRes<()> {
    if v == 0 {
        return Err(invalid_arg(format!("'{field}' must be >= 1")));
    }
    Ok(())
}

pub(super) fn validate_positive_opt(v: Option<u64>, field: &str) -> DispatchRes<()> {
    v.map_or(Ok(()), |n| validate_positive(n, field))
}

pub(super) fn validate_weapon_set_opt(ws: Option<u8>) -> DispatchRes<()> {
    if let Some(n) = ws
        && !(1..=3).contains(&n)
    {
        return Err(invalid_arg(format!(
            "'weapon_set' must be 1, 2, or 3 (got {n})"
        )));
    }
    Ok(())
}

pub(super) fn validate_enum_opt(
    val: Option<&str>,
    field: &str,
    allowed: &[&str],
) -> DispatchRes<()> {
    if let Some(v) = val
        && !allowed.contains(&v)
    {
        let quoted: Vec<String> = allowed.iter().map(|s| format!("'{s}'")).collect();
        return Err(invalid_arg(format!(
            "'{field}' must be one of {} (got '{v}')",
            quoted.join(", ")
        )));
    }
    Ok(())
}

pub(super) fn validate_exploration_noise(noise: f64) -> DispatchRes<()> {
    if !noise.is_finite() || !(0.0..=0.25).contains(&noise) {
        return Err(invalid_arg(format!(
            "'exploration_noise' must be finite and within 0.0..=0.25 (got {noise})"
        )));
    }
    Ok(())
}
