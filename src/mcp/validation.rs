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

fn validate_build_target_args(
    explicit: Option<&str>,
    char_slug: Option<&str>,
    explicit_field: &str,
) -> std::result::Result<(), ToolDispatchError> {
    if explicit.is_some() && char_slug.is_some() {
        return Err(ToolDispatchError::InvalidArguments(format!(
            "cannot specify both '{explicit_field}' and 'char'"
        )));
    }
    if let Some(raw) = explicit
        && raw.trim().is_empty()
    {
        return Err(ToolDispatchError::InvalidArguments(format!(
            "'{explicit_field}' must not be empty"
        )));
    }
    if let Some(ch) = char_slug
        && let Err(err) = validate_character_slug(ch.trim())
    {
        return Err(ToolDispatchError::InvalidArguments(err.to_string()));
    }
    Ok(())
}

pub(super) fn resolve_mcp_build_target(
    paths: &WorkspacePaths,
    explicit: Option<&str>,
    char_slug: Option<&str>,
    explicit_field: &str,
) -> std::result::Result<ResolvedSpecTarget, ToolDispatchError> {
    validate_build_target_args(explicit, char_slug, explicit_field)?;
    resolve_spec_target(paths, explicit, char_slug).map_err(ToolDispatchError::ExecutionFailed)
}

pub(super) fn resolve_mcp_live_build_target(
    paths: &WorkspacePaths,
    explicit: Option<&str>,
    char_slug: Option<&str>,
    explicit_field: &str,
) -> std::result::Result<ResolvedSpecTarget, ToolDispatchError> {
    validate_build_target_args(explicit, char_slug, explicit_field)?;
    resolve_live_spec_target(paths, explicit, char_slug).map_err(ToolDispatchError::ExecutionFailed)
}

pub(super) fn parse_tool_args<T: for<'de> Deserialize<'de>>(
    tool_name: &str,
    val: JsonValue,
) -> std::result::Result<T, ToolDispatchError> {
    serde_json::from_value(val).map_err(|err| {
        ToolDispatchError::InvalidArguments(format!(
            "invalid arguments for tool '{tool_name}': {err}"
        ))
    })
}

pub(super) fn serialize_tool_report<T: Serialize>(
    report: &T,
) -> std::result::Result<CallToolResult, ToolDispatchError> {
    CallToolResult::from_serializable(report)
        .context("failed to serialize tool report to JSON")
        .map_err(ToolDispatchError::ExecutionFailed)
}

pub(super) fn validate_positive_u64(
    v: u64,
    field: &str,
) -> std::result::Result<(), ToolDispatchError> {
    if v == 0 {
        return Err(ToolDispatchError::InvalidArguments(format!(
            "'{field}' must be >= 1"
        )));
    }
    Ok(())
}

pub(super) fn validate_positive_u64_opt(
    v: Option<u64>,
    field: &str,
) -> std::result::Result<(), ToolDispatchError> {
    if let Some(n) = v {
        validate_positive_u64(n, field)?;
    }
    Ok(())
}

pub(super) fn validate_positive_usize_opt(
    v: Option<usize>,
    field: &str,
) -> std::result::Result<(), ToolDispatchError> {
    if let Some(0) = v {
        return Err(ToolDispatchError::InvalidArguments(format!(
            "'{field}' must be >= 1"
        )));
    }
    Ok(())
}

pub(super) fn validate_weapon_set_opt(
    ws: Option<u8>,
) -> std::result::Result<(), ToolDispatchError> {
    if let Some(n) = ws
        && !(1..=3).contains(&n)
    {
        return Err(ToolDispatchError::InvalidArguments(format!(
            "'weapon_set' must be 1, 2, or 3 (got {n})"
        )));
    }
    Ok(())
}

pub(super) fn validate_profile_opt(
    profile: Option<&str>,
) -> std::result::Result<(), ToolDispatchError> {
    if let Some(p) = profile
        && !matches!(p, "balanced" | "relaxed" | "active")
    {
        return Err(ToolDispatchError::InvalidArguments(format!(
            "'profile' must be one of 'balanced', 'relaxed', 'active' (got '{p}')"
        )));
    }
    Ok(())
}

pub(super) fn validate_benchmark_jewel_opt(
    jewel: Option<&str>,
) -> std::result::Result<(), ToolDispatchError> {
    if let Some(j) = jewel
        && !matches!(j, "ruby" | "emerald" | "sapphire")
    {
        return Err(ToolDispatchError::InvalidArguments(format!(
            "'benchmark_jewel' must be one of 'ruby', 'emerald', 'sapphire' (got '{j}')"
        )));
    }
    Ok(())
}

pub(super) fn validate_exploration_noise(noise: f64) -> std::result::Result<(), ToolDispatchError> {
    if !noise.is_finite() || !(0.0..=0.25).contains(&noise) {
        return Err(ToolDispatchError::InvalidArguments(format!(
            "'exploration_noise' must be finite and within 0.0..=0.25 (got {noise})"
        )));
    }
    Ok(())
}
