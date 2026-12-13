use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, BuildSpecOverride};
use crate::db::{ExportIndex, IndexDb};
use crate::tree::{EngineTreeGrants, PassiveGraph, TreeValidationReport, validate_tree};

use super::milestone_prefix::{DerivePrefixOptions, build_derived_prefix_spec_with_options};
use super::{GuardrailProfile, MilestoneProfile, StarterGearProfileFile};

/// Canonical campaign-to-endgame milestone progression order (`profiles/milestones.toml`).
pub const CANONICAL_MILESTONES: &[&str] = &["act1", "act3", "act6", "early-maps", "endgame"];

pub fn canonical_milestone_index(milestone: &str) -> Option<usize> {
    let target = milestone.trim();
    CANONICAL_MILESTONES
        .iter()
        .position(|&m| m.eq_ignore_ascii_case(target))
}

pub fn canonical_milestone_rank(milestone: &str) -> usize {
    CANONICAL_MILESTONES
        .iter()
        .position(|&m| m == milestone)
        .unwrap_or(usize::MAX)
}

/// How a milestone's `BuildSpec` was produced during staging.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MilestoneVariantSource {
    /// Used the input spec directly (matches target milestone).
    TargetSpec,
    /// Merged a sibling `spec.<milestone>.toml` / `.json` override file.
    OverrideFile(String),
    /// Derived automatically as a legal, connected prefix tree + capped gems + starter gear.
    DerivedPrefix,
}

/// A single derived or loaded milestone variant paired with its tree legality check.
#[derive(Debug, Clone)]
pub struct StagedMilestoneSpec {
    pub index: usize,
    pub milestone: String,
    pub level: u8,
    pub source: MilestoneVariantSource,
    pub spec: BuildSpec,
    pub tree_validation: TreeValidationReport,
}

/// Derive or load a single milestone variant from `target_spec`.
#[allow(clippy::too_many_arguments)]
pub fn derive_milestone_variant(
    target_spec: &BuildSpec,
    base_spec_path: Option<&Path>,
    milestone_profile: &MilestoneProfile,
    guardrail_profile: &GuardrailProfile,
    starter_profiles: &StarterGearProfileFile,
    graph: &PassiveGraph,
    index: &ExportIndex,
    db: &IndexDb,
    strict_ws_pool: bool,
    stage_index: usize,
) -> Result<StagedMilestoneSpec> {
    let target_milestone = if target_spec.meta.milestone.trim().is_empty() {
        "endgame"
    } else {
        target_spec.meta.milestone.trim()
    };

    if let Some(base_path) = base_spec_path
        && let Some(override_path) = find_sibling_override(base_path, &milestone_profile.name)
    {
        let ov = BuildSpecOverride::from_file(&override_path).with_context(|| {
            format!(
                "failed to parse milestone override {}",
                override_path.display()
            )
        })?;
        let override_has_level = ov.character.as_ref().and_then(|c| c.level).is_some();
        let override_has_tree = ov.tree.as_ref().is_some_and(|t| {
            t.nodes.is_some()
                || t.weapon_set_1.is_some()
                || t.weapon_set_2.is_some()
                || t.weapon_set_3.is_some()
        });
        let override_has_skills = ov.skills.is_some();
        let override_has_items = ov.items.is_some();
        let explicit_config_keys: BTreeSet<String> = ov
            .config
            .as_ref()
            .map(|c| c.keys().cloned().collect())
            .unwrap_or_default();

        let mut spec = BuildSpec::load_with_milestone(base_path, Some(&milestone_profile.name))
            .with_context(|| {
                format!(
                    "failed to merge milestone override {}",
                    override_path.display()
                )
            })?;

        if !override_has_level {
            spec.character.level = if milestone_profile.name == target_milestone {
                target_spec.character.level.max(1)
            } else {
                milestone_profile
                    .level
                    .min(target_spec.character.level)
                    .max(1)
            };
        }

        if milestone_profile.name != target_milestone
            && (!override_has_tree || !override_has_skills || !override_has_items)
        {
            let derived_opts = DerivePrefixOptions {
                level_override: Some(spec.character.level),
                derive_tree: !override_has_tree,
                derive_skills: !override_has_skills,
                derive_items: !override_has_items,
            };
            let mut derived = build_derived_prefix_spec_with_options(
                &spec,
                milestone_profile,
                guardrail_profile,
                starter_profiles,
                graph,
                index,
                db,
                strict_ws_pool,
                derived_opts,
            )?;
            for key in explicit_config_keys {
                if let Some(val) = spec.config.get(&key) {
                    derived.config.insert(key, val.clone());
                }
            }
            spec = derived;
        }

        let grants = EngineTreeGrants::infer_from_tree_with_strict(graph, &spec, strict_ws_pool);
        let ctx = milestone_profile.to_milestone_context();
        let tree_validation = validate_tree(graph, &spec, &ctx, &grants);
        return Ok(StagedMilestoneSpec {
            index: stage_index,
            milestone: milestone_profile.name.clone(),
            level: spec.character.level,
            source: MilestoneVariantSource::OverrideFile(override_path.display().to_string()),
            spec,
            tree_validation,
        });
    }

    if milestone_profile.name == target_milestone {
        let mut spec = target_spec.clone();
        spec.meta.milestone = milestone_profile.name.clone();
        let grants = EngineTreeGrants::infer_from_tree_with_strict(graph, &spec, strict_ws_pool);
        let ctx = milestone_profile.to_milestone_context();
        let tree_validation = validate_tree(graph, &spec, &ctx, &grants);
        return Ok(StagedMilestoneSpec {
            index: stage_index,
            milestone: milestone_profile.name.clone(),
            level: spec.character.level,
            source: MilestoneVariantSource::TargetSpec,
            spec,
            tree_validation,
        });
    }

    let derived = build_derived_prefix_spec_with_options(
        target_spec,
        milestone_profile,
        guardrail_profile,
        starter_profiles,
        graph,
        index,
        db,
        strict_ws_pool,
        DerivePrefixOptions::all(),
    )?;

    let grants = EngineTreeGrants::infer_from_tree_with_strict(graph, &derived, strict_ws_pool);
    let ctx = milestone_profile.to_milestone_context();
    let tree_validation = validate_tree(graph, &derived, &ctx, &grants);

    Ok(StagedMilestoneSpec {
        index: stage_index,
        milestone: milestone_profile.name.clone(),
        level: derived.character.level,
        source: MilestoneVariantSource::DerivedPrefix,
        spec: derived,
        tree_validation,
    })
}

pub(crate) fn find_sibling_override(base_path: &Path, milestone: &str) -> Option<PathBuf> {
    let parent = base_path.parent()?;
    let stem = base_path.file_stem().and_then(|s| s.to_str());
    if let Some(s) = stem.filter(|s| !s.is_empty()) {
        let toml_path = parent.join(format!("{s}.{milestone}.toml"));
        if toml_path.is_file() {
            return Some(toml_path);
        }
        let json_path = parent.join(format!("{s}.{milestone}.json"));
        if json_path.is_file() {
            return Some(json_path);
        }
    }
    if stem != Some("spec") {
        let toml_path = parent.join(format!("spec.{milestone}.toml"));
        if toml_path.is_file() {
            return Some(toml_path);
        }
        let json_path = parent.join(format!("spec.{milestone}.json"));
        if json_path.is_file() {
            return Some(json_path);
        }
    }
    None
}
