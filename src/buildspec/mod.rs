pub mod milestones;
pub mod schema;
pub mod share_code;
#[cfg(test)]
mod tests;
mod visitors;
pub mod xml;
mod xml_attrs;
mod xml_fmt;
mod xml_skills;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::WorkspacePaths;

pub use milestones::{
    CANONICAL_MILESTONES, MilestoneContext, QUEST_REWARD_PASSIVE_ACTS, milestone_display_label,
};
pub use schema::{
    ASCENDANCIES_1_0, AilmentAnswer, AscendancyInfo, AttributeOverrides, BuildSpec,
    BuildSpecOverride, CLASSES_1_0, CharacterSpec, ClaimSource, ClassInfo, ConfigValue,
    CustomModifierBlock, GemSpec, ItemSpec, MetaSpec, ObjectiveSpec, SkillGroup, StarterGearSpec,
    TreeSpec, UptimeClaim, lookup_ascendancy, lookup_ascendancy_by_name, lookup_class,
};
pub use share_code::{decode_share_code, encode_share_code};
pub use xml::{
    XmlRenderOptions, buildspec_to_xml, buildspec_to_xml_with_options, xml_to_buildspec,
};

pub fn strip_prefix_ascii_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len())
        .filter(|h| h.eq_ignore_ascii_case(prefix))
        .map(|_| &s[prefix.len()..])
}

pub fn strip_suffix_ascii_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let start = s.len().checked_sub(suffix.len())?;
    s.get(start..)
        .filter(|t| t.eq_ignore_ascii_case(suffix))
        .map(|_| &s[..start])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputFormat {
    BuildSpecToml,
    BuildSpecJson,
    Pob2Xml,
    ShareCode,
}

impl InputFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BuildSpecToml => "buildspec_toml",
            Self::BuildSpecJson => "buildspec_json",
            Self::Pob2Xml => "pob2_xml",
            Self::ShareCode => "share_code",
        }
    }
}

/// Canonical loaded build input returned by [`load_buildspec_input`].
#[derive(Debug, Clone)]
pub struct LoadedBuildSpec {
    pub source: String,
    pub format: InputFormat,
    pub spec: BuildSpec,
    /// Effective milestone name (explicit override, `spec.meta.milestone`, or workspace default).
    pub milestone: String,
    /// Resolved milestone context loaded from `profiles/milestones.toml` when a workspace is
    /// present (or hardcoded §6.5 fallback otherwise).
    pub milestone_context: MilestoneContext,
    /// Original XML payload when the input was a PoB2 XML document or decoded share code.
    pub raw_xml: Option<String>,
}

impl LoadedBuildSpec {
    /// Return `(resolved_milestone, xml)` using `raw_xml` verbatim when the input was XML/share
    /// code and no milestone override was given, otherwise rendering via [`buildspec_to_xml`].
    pub fn render_xml(&self, milestone_override: Option<&str>) -> Result<(Option<String>, String)> {
        if matches!(self.format, InputFormat::Pob2Xml | InputFormat::ShareCode)
            && milestone_override.is_none()
            && let Some(raw) = &self.raw_xml
        {
            return Ok((None, raw.clone()));
        }
        let xml = buildspec_to_xml(&self.spec, &self.milestone_context).with_context(|| {
            format!(
                "failed to render milestone `{}` PoB2 XML for {}",
                self.milestone, self.source
            )
        })?;
        Ok((Some(self.milestone.clone()), xml))
    }
}

/// Canonical build-input loader shared across `eval`, `check-tree`, `audit`, `item-eval`, and
/// `death-log` (`docs/AUDIT.md` H6, M10, L3).
///
/// Accepts a file path (`.toml`, `.json`, `.xml`, or a file containing a PoB2 share code),
/// raw inline PoB2 XML, or a raw PoB2 share code:
/// - Loads `profiles/milestones.toml` from `paths` (or auto-discovered workspace when `paths` is
///   `None`) so custom workspace milestone settings are honored everywhere.
/// - For TOML/JSON specs, merges sibling `<stem>.<m>.toml`/`.json` (or `spec.<m>.toml`/`.json`)
///   when `milestone` is provided.
/// - For PoB2 XML / share codes, strips milestone-owned config keys (`resistancePenalty`,
///   `enemyIsBoss`) when `milestone` is overridden.
pub fn load_buildspec_input(
    input: &str,
    milestone: Option<&str>,
    paths: Option<&WorkspacePaths>,
) -> Result<LoadedBuildSpec> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        bail!("build input is empty");
    }

    let discovered_paths = if paths.is_none() {
        WorkspacePaths::discover(None).ok()
    } else {
        None
    };
    let effective_paths = paths.or(discovered_paths.as_ref());

    let (source, format, mut spec, raw_xml) = load_raw_buildspec(trimmed, milestone)?;
    let is_xml_or_code = matches!(format, InputFormat::Pob2Xml | InputFormat::ShareCode);
    let (effective_milestone, milestone_context) =
        MilestoneContext::resolve_effective_for_workspace(
            milestone,
            Some(spec.meta.milestone.as_str()),
            is_xml_or_code,
            effective_paths,
        )
        .context("failed to resolve milestone from profiles/milestones.toml")?;

    let is_live_file = !trimmed.contains('\n')
        && !trimmed.contains('\r')
        && Path::new(trimmed)
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("live"));

    if is_xml_or_code {
        spec.meta.milestone = effective_milestone.clone();
        if milestone.is_some() {
            milestone_context.strip_milestone_owned_config(&mut spec.config);
            milestone_context.strip_future_act_quest_passives(&mut spec.tree);
        }
    } else if is_live_file {
        spec.meta.milestone = effective_milestone.clone();
        milestone_context.strip_milestone_env_config(&mut spec.config);
    }

    Ok(LoadedBuildSpec {
        source,
        format,
        spec,
        milestone: effective_milestone,
        milestone_context,
        raw_xml,
    })
}

fn load_raw_buildspec(
    trimmed: &str,
    milestone: Option<&str>,
) -> Result<(String, InputFormat, BuildSpec, Option<String>)> {
    let path = Path::new(trimmed);
    if path.is_file() {
        let source = path.display().to_string();
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase());

        return match ext.as_deref() {
            Some("toml") => {
                let spec = BuildSpec::load_with_milestone(path, milestone)
                    .with_context(|| format!("failed to load TOML BuildSpec from {source}"))?;
                Ok((source, InputFormat::BuildSpecToml, spec, None))
            }
            Some("json") => {
                let spec = BuildSpec::load_with_milestone(path, milestone)
                    .with_context(|| format!("failed to load JSON BuildSpec from {source}"))?;
                Ok((source, InputFormat::BuildSpecJson, spec, None))
            }
            Some("xml") => {
                let raw_xml = fs::read_to_string(path)
                    .with_context(|| format!("failed to read XML file {source}"))?;
                let spec = xml_to_buildspec(&raw_xml)
                    .with_context(|| format!("failed to parse PoB2 XML from {source}"))?;
                Ok((source, InputFormat::Pob2Xml, spec, Some(raw_xml)))
            }
            _ => {
                let raw = fs::read_to_string(path)
                    .with_context(|| format!("failed to read build file {source}"))?;
                let raw_trimmed = raw.trim();
                if raw_trimmed.starts_with('<') {
                    let spec = xml_to_buildspec(&raw)
                        .with_context(|| format!("failed to parse PoB2 XML from {source}"))?;
                    return Ok((source, InputFormat::Pob2Xml, spec, Some(raw)));
                }
                if raw_trimmed.starts_with('{') {
                    let mut spec = BuildSpec::from_json_str(&raw)
                        .with_context(|| format!("failed to parse JSON BuildSpec from {source}"))?;
                    spec.apply_milestone_override_from_dir(path, milestone)
                        .with_context(|| {
                            format!("failed to apply milestone override for {source}")
                        })?;
                    return Ok((source, InputFormat::BuildSpecJson, spec, None));
                }
                if let Ok(decoded_xml) = decode_share_code(raw_trimmed)
                    && decoded_xml.trim_start().starts_with('<')
                {
                    let spec = xml_to_buildspec(&decoded_xml).with_context(|| {
                        format!("failed to parse decoded share code from {source}")
                    })?;
                    return Ok((source, InputFormat::ShareCode, spec, Some(decoded_xml)));
                }
                if let Ok(mut spec) = BuildSpec::from_toml_str(&raw) {
                    spec.apply_milestone_override_from_dir(path, milestone)
                        .with_context(|| {
                            format!("failed to apply milestone override for {source}")
                        })?;
                    return Ok((source, InputFormat::BuildSpecToml, spec, None));
                }
                bail!(
                    "could not recognize {source} as a BuildSpec (.toml/.json), PoB2 XML, or PoB2 share code"
                );
            }
        };
    }

    if trimmed.starts_with('<') {
        let spec = xml_to_buildspec(trimmed).context("failed to parse inline PoB2 XML")?;
        return Ok((
            "<inline_xml>".to_string(),
            InputFormat::Pob2Xml,
            spec,
            Some(trimmed.to_string()),
        ));
    }

    if let Ok(decoded_xml) = decode_share_code(trimmed)
        && decoded_xml.trim_start().starts_with('<')
    {
        let spec = xml_to_buildspec(&decoded_xml)
            .context("failed to parse PoB2 XML decoded from share code")?;
        return Ok((
            "<share_code>".to_string(),
            InputFormat::ShareCode,
            spec,
            Some(decoded_xml),
        ));
    }

    bail!("input `{trimmed}` is not an existing file and could not be decoded as a PoB2 share code")
}

#[derive(Debug, Error)]
pub enum BuildSpecError {
    #[error("failed to read build spec file {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("TOML parse error: {0}")]
    TomlParse(String),

    #[error("TOML serialization error: {0}")]
    TomlSerialize(String),

    #[error("JSON parse error: {0}")]
    JsonParse(String),

    #[error("JSON serialization error: {0}")]
    JsonSerialize(String),

    #[error("unknown milestone `{milestone}` (expected act1..act6, early-maps, or endgame)")]
    UnknownMilestone { milestone: String },

    #[error("invalid character level {level} (must be 1..=100)")]
    InvalidLevel { level: u8 },

    #[error("unknown PoE 2 1.0 class `{class}`")]
    UnknownClass { class: String },

    #[error("unknown PoE 2 1.0 ascendancy internal id `{ascendancy}`")]
    UnknownAscendancy { ascendancy: String },

    #[error("ascendancy `{ascendancy}` belongs to class `{expected_class}`, not `{class}`")]
    AscendancyClassMismatch {
        class: String,
        ascendancy: String,
        expected_class: String,
    },

    #[error("invalid weapon set {set} (must be 1..=3)")]
    InvalidWeaponSet { set: u8 },

    #[error("passive node {node_id} assigned to multiple weapon sets ({set_a} and {set_b})")]
    ConflictingNodeWeaponSet { node_id: u32, set_a: u8, set_b: u8 },

    #[error("attribute node {node_id} assigned to multiple attributes ({attr_a} and {attr_b})")]
    ConflictingAttributeOverride {
        node_id: u32,
        attr_a: &'static str,
        attr_b: &'static str,
    },

    #[error("duplicate item key `{key}` in BuildSpec.items")]
    DuplicateItemKey { key: String },

    #[error(
        "duplicate item slot `{slot}` in BuildSpec.items (keys `{first_key}` and `{second_key}`)"
    )]
    DuplicateItemSlot {
        slot: String,
        first_key: String,
        second_key: String,
    },

    #[error("jewel socket node {node_id} references unknown item key `{item_key}`")]
    UnknownJewelItemKey { node_id: u32, item_key: String },

    #[error(
        "gem entry has neither `id` nor `skill_id` (gems must be identified by PoB2 `gemId` or `skillId`, never by name alone)"
    )]
    EmptyGemId,

    #[error("non-finite floating-point value `{value}` for config key `{name}`")]
    NonFiniteConfigFloat { name: String, value: String },

    #[error("XML write error: {0}")]
    XmlWrite(String),

    #[error("XML parse error: {0}")]
    XmlParse(String),

    #[error("invalid PoB2 XML: {0}")]
    InvalidXml(String),

    #[error("share code encode error: {0}")]
    ShareCodeEncode(String),

    #[error("share code decode error: {0}")]
    ShareCodeDecode(String),
}
