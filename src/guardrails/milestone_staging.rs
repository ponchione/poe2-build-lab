use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, BuildSpecOverride};
use crate::db::{ExportIndex, IndexDb};
use crate::tree::{PassiveGraph, TreeValidationReport, validate_tree_inferred};

use super::milestone_prefix::{DerivePrefixOptions, build_derived_prefix_spec_with_options};
use super::{GuardrailProfile, MilestoneProfile, StarterGearProfileFile};

pub use crate::buildspec::CANONICAL_MILESTONES;

pub fn canonical_milestone_index(milestone: &str) -> Option<usize> {
    let target = milestone.trim();
    CANONICAL_MILESTONES
        .iter()
        .position(|&m| m.eq_ignore_ascii_case(target))
}

pub fn canonical_milestone_rank(milestone: &str) -> usize {
    canonical_milestone_index(milestone).unwrap_or(usize::MAX)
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
    pub skills_derived: bool,
}

/// Context for deriving or staging a single milestone variant.
#[derive(Clone, Copy)]
pub struct MilestoneStageContext<'a> {
    pub milestone: &'a MilestoneProfile,
    pub guardrail: Option<&'a GuardrailProfile>,
    pub starter_profiles: Option<&'a StarterGearProfileFile>,
    pub graph: &'a PassiveGraph,
    pub index: Option<&'a ExportIndex>,
    pub db: Option<&'a IndexDb>,
    pub strict_ws_pool: bool,
}

impl<'a> MilestoneStageContext<'a> {
    pub fn full(
        milestone: &'a MilestoneProfile,
        guardrail: &'a GuardrailProfile,
        starter_profiles: &'a StarterGearProfileFile,
        graph: &'a PassiveGraph,
        index: Option<&'a ExportIndex>,
        db: &'a IndexDb,
        strict_ws_pool: bool,
    ) -> Self {
        Self {
            milestone,
            guardrail: Some(guardrail),
            starter_profiles: Some(starter_profiles),
            graph,
            index,
            db: Some(db),
            strict_ws_pool,
        }
    }
}

/// Derive or load a single milestone variant from `target_spec`.
pub fn derive_milestone_variant(
    target_spec: &BuildSpec,
    base_spec_path: Option<&Path>,
    ctx: &MilestoneStageContext<'_>,
    stage_index: usize,
) -> Result<StagedMilestoneSpec> {
    derive_milestone_variant_inner(target_spec, base_spec_path, ctx, stage_index, false)
}

/// Cut `spec`'s passive tree to a legal, connected prefix for a character at `level` under
/// `milestone_profile`'s point grants, keeping its skills and items.
pub fn derive_tree_prefix_for_level(
    spec: &BuildSpec,
    milestone_profile: &MilestoneProfile,
    graph: &PassiveGraph,
    level: u8,
) -> Result<BuildSpec> {
    let ctx = MilestoneStageContext {
        milestone: milestone_profile,
        guardrail: None,
        starter_profiles: None,
        graph,
        index: None,
        db: None,
        strict_ws_pool: false,
    };
    build_derived_prefix_spec_with_options(spec, &ctx, DerivePrefixOptions::tree_only(Some(level)))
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
    let ctx = MilestoneStageContext {
        milestone: milestone_profile,
        guardrail: None,
        starter_profiles: None,
        graph,
        index: None,
        db: None,
        strict_ws_pool,
    };
    derive_milestone_variant_inner(target_spec, base_spec_path, &ctx, stage_index, true)
}

fn derive_milestone_variant_inner(
    target_spec: &BuildSpec,
    base_spec_path: Option<&Path>,
    ctx: &MilestoneStageContext<'_>,
    stage_index: usize,
    tree_only: bool,
) -> Result<StagedMilestoneSpec> {
    let milestone_profile = ctx.milestone;
    let target_milestone = if target_spec.meta.milestone.trim().is_empty() {
        "endgame"
    } else {
        target_spec.meta.milestone.trim()
    };

    let (source, skills_derived, spec) = if let Some(base_path) = base_spec_path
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
        let mut skills_derived = false;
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
            skills_derived = derived_opts.derive_skills;
            let mut derived = build_derived_prefix_spec_with_options(&spec, ctx, derived_opts)?;
            for key in explicit_config_keys {
                if let Some(val) = spec.config.get(&key) {
                    derived.config.insert(key, val.clone());
                }
            }
            spec = derived;
        }

        (
            MilestoneVariantSource::OverrideFile(override_path.display().to_string()),
            skills_derived,
            spec,
        )
    } else if milestone_profile.name == target_milestone {
        let mut spec = target_spec.clone();
        spec.meta.milestone = milestone_profile.name.clone();
        (MilestoneVariantSource::TargetSpec, false, spec)
    } else {
        let derived_opts = if tree_only {
            DerivePrefixOptions::tree_only(None)
        } else {
            DerivePrefixOptions::all()
        };
        let derived = build_derived_prefix_spec_with_options(target_spec, ctx, derived_opts)?;
        (
            MilestoneVariantSource::DerivedPrefix,
            derived_opts.derive_skills,
            derived,
        )
    };

    let ms_ctx = milestone_profile.to_milestone_context();
    let (_, tree_validation) =
        validate_tree_inferred(ctx.graph, &spec, &ms_ctx, ctx.strict_ws_pool);
    Ok(StagedMilestoneSpec {
        index: stage_index,
        milestone: milestone_profile.name.clone(),
        level: spec.character.level,
        source,
        spec,
        tree_validation,
        skills_derived,
    })
}

/// Returns true if a sibling `<stem>.<milestone>.toml/.json` or `spec.<milestone>.toml/.json`
/// override file exists alongside `spec_path`.
pub fn has_sibling_milestone_override(spec_path: &Path, milestone: &str) -> bool {
    find_sibling_override(spec_path, milestone).is_some()
}

pub(crate) fn find_sibling_override(base_path: &Path, milestone: &str) -> Option<PathBuf> {
    let parent = base_path.parent()?;
    let stem = base_path.file_stem().and_then(|s| s.to_str());
    let find_for = |prefix: &str| {
        ["toml", "json"]
            .into_iter()
            .map(|ext| parent.join(format!("{prefix}.{milestone}.{ext}")))
            .find(|p| p.is_file())
    };
    stem.filter(|s| !s.is_empty())
        .and_then(find_for)
        .or_else(|| {
            if stem != Some("spec") && stem != Some("live") {
                find_for("spec")
            } else {
                None
            }
        })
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
        let stage_ctx =
            MilestoneStageContext::full(act3, balanced, &starters, &graph, None, &db, false);
        let full = derive_milestone_variant(&spec, Some(&spec_path), &stage_ctx, 1)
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
