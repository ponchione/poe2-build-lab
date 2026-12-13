use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, BuildSpecOverride};
use crate::db::{ExportIndex, IndexDb};
use crate::tree::{PassiveGraph, TreeValidationReport, validate_tree_inferred};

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
    derive_milestone_variant_opt_index(
        target_spec,
        base_spec_path,
        milestone_profile,
        guardrail_profile,
        starter_profiles,
        graph,
        Some(index),
        db,
        strict_ws_pool,
        stage_index,
    )
}

/// Derive or load a single milestone variant without requiring a pre-loaded [`ExportIndex`].
#[allow(clippy::too_many_arguments)]
pub fn derive_milestone_variant_opt_index(
    target_spec: &BuildSpec,
    base_spec_path: Option<&Path>,
    milestone_profile: &MilestoneProfile,
    guardrail_profile: &GuardrailProfile,
    starter_profiles: &StarterGearProfileFile,
    graph: &PassiveGraph,
    index: Option<&ExportIndex>,
    db: &IndexDb,
    strict_ws_pool: bool,
    stage_index: usize,
) -> Result<StagedMilestoneSpec> {
    derive_milestone_variant_inner(
        target_spec,
        base_spec_path,
        milestone_profile,
        Some(guardrail_profile),
        Some(starter_profiles),
        graph,
        index,
        Some(db),
        strict_ws_pool,
        stage_index,
        false,
    )
}

/// Derive or load only the milestone passive tree and level (skipping skill/starter-gear
/// derivation and database lookups) for lightweight staged tree views.
pub fn derive_milestone_tree_only(
    target_spec: &BuildSpec,
    base_spec_path: Option<&Path>,
    milestone_profile: &MilestoneProfile,
    graph: &PassiveGraph,
    strict_ws_pool: bool,
    stage_index: usize,
) -> Result<StagedMilestoneSpec> {
    derive_milestone_variant_inner(
        target_spec,
        base_spec_path,
        milestone_profile,
        None,
        None,
        graph,
        None,
        None,
        strict_ws_pool,
        stage_index,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn derive_milestone_variant_inner(
    target_spec: &BuildSpec,
    base_spec_path: Option<&Path>,
    milestone_profile: &MilestoneProfile,
    guardrail_profile: Option<&GuardrailProfile>,
    starter_profiles: Option<&StarterGearProfileFile>,
    graph: &PassiveGraph,
    index: Option<&ExportIndex>,
    db: Option<&IndexDb>,
    strict_ws_pool: bool,
    stage_index: usize,
    tree_only: bool,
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

        let need_derive = if tree_only {
            !override_has_tree
        } else {
            !override_has_tree || !override_has_skills || !override_has_items
        };
        if milestone_profile.name != target_milestone && need_derive {
            let derived_opts = if tree_only {
                DerivePrefixOptions::tree_only(Some(spec.character.level))
            } else {
                DerivePrefixOptions {
                    level_override: Some(spec.character.level),
                    derive_tree: !override_has_tree,
                    derive_skills: !override_has_skills,
                    derive_items: !override_has_items,
                }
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

        let ctx = milestone_profile.to_milestone_context();
        let (_, tree_validation) = validate_tree_inferred(graph, &spec, &ctx, strict_ws_pool);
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
        let ctx = milestone_profile.to_milestone_context();
        let (_, tree_validation) = validate_tree_inferred(graph, &spec, &ctx, strict_ws_pool);
        return Ok(StagedMilestoneSpec {
            index: stage_index,
            milestone: milestone_profile.name.clone(),
            level: spec.character.level,
            source: MilestoneVariantSource::TargetSpec,
            spec,
            tree_validation,
        });
    }

    let derived_opts = if tree_only {
        DerivePrefixOptions::tree_only(None)
    } else {
        DerivePrefixOptions::all()
    };
    let derived = build_derived_prefix_spec_with_options(
        target_spec,
        milestone_profile,
        guardrail_profile,
        starter_profiles,
        graph,
        index,
        db,
        strict_ws_pool,
        derived_opts,
    )?;

    let ctx = milestone_profile.to_milestone_context();
    let (_, tree_validation) = validate_tree_inferred(graph, &derived, &ctx, strict_ws_pool);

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorkspacePaths;
    use crate::db::{IndexDb, default_db_path};
    use crate::guardrails::{GuardrailsFile, MilestonesFile, StarterGearProfileFile};

    #[test]
    fn derive_milestone_tree_only_matches_variant_tree_without_db_or_starter_gear() {
        let paths = WorkspacePaths::discover(None).expect("discover workspace");
        let graph = PassiveGraph::load_from_workspace(&paths).expect("load passive graph");
        let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones");
        let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails");
        let starters =
            StarterGearProfileFile::load_from_workspace(&paths).expect("load starter profiles");
        let db = IndexDb::open_readonly(&default_db_path(&paths)).expect("open readonly db");

        let spec_path = paths
            .root
            .join("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
        let spec = BuildSpec::from_file(&spec_path).expect("load endgame fixture");
        let act3 = milestones.get("act3").expect("act3 milestone");
        let balanced = guardrails.get("balanced").expect("balanced profile");

        let tree_only = derive_milestone_tree_only(&spec, Some(&spec_path), act3, &graph, false, 1)
            .expect("derive tree-only act3");
        let full = derive_milestone_variant_opt_index(
            &spec,
            Some(&spec_path),
            act3,
            balanced,
            &starters,
            &graph,
            None,
            &db,
            false,
            1,
        )
        .expect("derive full act3 without export index");

        assert!(tree_only.tree_validation.legal);
        assert_eq!(tree_only.level, full.level);
        assert_eq!(tree_only.spec.tree.nodes, full.spec.tree.nodes);
        assert_eq!(
            tree_only.spec.tree.weapon_set_1,
            full.spec.tree.weapon_set_1
        );
        assert_eq!(
            tree_only.spec.tree.weapon_set_2,
            full.spec.tree.weapon_set_2
        );
        assert_eq!(tree_only.spec.items.len(), spec.items.len());
    }
}
