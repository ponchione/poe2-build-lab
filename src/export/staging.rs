use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, QUEST_REWARD_CHECKBOXES};
use crate::db::IndexDb;
use crate::guardrails::{
    GuardrailProfile, MilestoneProfile, MilestonesFile, StarterGearProfileFile,
    generate_starter_build,
};
use crate::tree::{
    EngineTreeGrants, PassiveGraph, PassiveNode, TreeValidationReport, validate_tree,
};

use super::ggg_build::{
    Build, BuildInventorySlot, BuildPassive, BuildPassiveEntry, BuildSkill, BuildSkillEntry,
    BuildSupport, BuildSupportEntry, ExportIndex, ExportWarning, SerializeBuildOptions,
    SerializedGggBuild, serialize_ggg_build, validate_ggg_build,
};

/// Canonical campaign-to-endgame milestone progression order (`profiles/milestones.toml`, §6.5).
pub const CANONICAL_MILESTONES: &[&str] = &["act1", "act3", "act6", "early-maps", "endgame"];

fn canonical_milestone_rank(milestone: &str) -> usize {
    CANONICAL_MILESTONES
        .iter()
        .position(|&m| m == milestone)
        .unwrap_or(usize::MAX)
}

/// Controls how staged `.build` files are emitted (§6.7, §8 Q1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StagingMode {
    /// Default until §8 Q1 is confirmed in-game: one `.build` file per milestone, each with
    /// a legal, connected prefix of the final tree.
    #[default]
    PerMilestone,
    /// Opt-in unified `.build` file using `level_interval` spans across milestones.
    UnifiedLevelInterval,
}

/// How a milestone's `BuildSpec` was produced during staging (§6.3).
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

/// A serialized `.build` artifact ready to be written to disk.
#[derive(Debug, Clone)]
pub struct StagedBuildArtifact {
    pub filename: String,
    pub milestone: String,
    pub level: u8,
    pub source: MilestoneVariantSource,
    pub tree_validation: TreeValidationReport,
    pub serialized: SerializedGggBuild,
}

/// Resolve the ordered list of milestone names to stage for a build.
///
/// When `explicit` is empty/None, returns all canonical milestones from `act1` up to and
/// including `target_milestone`.
pub fn resolve_milestones_to_stage(
    milestones_file: &MilestonesFile,
    target_milestone: &str,
    explicit: Option<&[String]>,
) -> Result<Vec<String>> {
    if let Some(list) = explicit
        && !list.is_empty()
    {
        let mut out = Vec::with_capacity(list.len());
        for name in list {
            let trimmed = name.trim();
            milestones_file.get(trimmed)?;
            if !out.iter().any(|existing| existing == trimmed) {
                out.push(trimmed.to_string());
            }
        }
        // Sort canonically so out-of-order `--milestone` flags never scramble progression or
        // collapse `UnifiedLevelInterval` level spans (`docs/AUDIT.md` M16).
        out.sort_by_key(|m| canonical_milestone_rank(m));
        return Ok(out);
    }

    let target = if target_milestone.trim().is_empty() {
        "endgame"
    } else {
        target_milestone.trim()
    };
    milestones_file.get(target)?;

    if let Some(pos) = CANONICAL_MILESTONES.iter().position(|&m| m == target) {
        let mut out = Vec::with_capacity(pos + 1);
        for &m in &CANONICAL_MILESTONES[..=pos] {
            if milestones_file.milestones.contains_key(m) {
                out.push(m.to_string());
            }
        }
        Ok(out)
    } else {
        Ok(vec![target.to_string()])
    }
}

/// Sanitize a build slug or label into a Windows/NTFS- and POSIX-safe filename stem,
/// matching `BuildExportPoE2.lua:21-25` while preventing `.`/`..` traversal, trailing dots/spaces,
/// and Windows reserved device names (`docs/AUDIT.md` H23).
pub fn sanitize_filename_component(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "unnamed-build".to_string();
    }
    let cleaned: String = trimmed
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                || c.is_control()
                || c.is_whitespace()
            {
                '-'
            } else {
                c
            }
        })
        .collect();
    let collapsed = cleaned.trim_matches(|c: char| c == '-' || c == '.' || c.is_whitespace());
    if collapsed.is_empty() {
        return "unnamed-build".to_string();
    }
    if is_windows_reserved_device_name(collapsed) {
        return format!("build-{collapsed}");
    }
    collapsed.to_string()
}

fn is_windows_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Human-friendly milestone title for `.build` `name` headers.
pub fn milestone_display_label(milestone: &str) -> &str {
    match milestone {
        "act1" => "Act 1",
        "act3" => "Act 3",
        "act6" => "Act 6",
        "early-maps" => "Early Maps",
        "endgame" => "Endgame",
        other => other,
    }
}

/// Derive or load a single milestone variant from `target_spec` (§6.3, §6.7).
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

    // 1. Sibling `<stem>.<milestone>.toml`/`.json` or `spec.<milestone>.toml`/`.json` override file.
    if let Some(base_path) = base_spec_path
        && let Some(override_path) = find_sibling_override(base_path, &milestone_profile.name)
    {
        let ov = crate::buildspec::BuildSpecOverride::from_file(&override_path)
            .with_context(|| {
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

        // M16: When sibling override omits `character.level`, default/cap to milestone level
        // instead of inheriting the endgame target level (which would collapse intervals).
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

        // For partial earlier-milestone overrides that omit `[tree]`, `[[skills]]`, or `[[items]]`,
        // derive those omitted sections for this milestone's level/budget while preserving any
        // sections the override explicitly supplied.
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

    // 2. When staging the spec's own target milestone, keep target tree, gems, level, and gear intact.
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

    // 3. Otherwise derive an earlier milestone variant: legal connected prefix tree,
    //    capped gems, and Pass 3 deterministic starter gear (§6.3).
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

fn find_sibling_override(base_path: &Path, milestone: &str) -> Option<PathBuf> {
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

#[derive(Debug, Clone, Copy)]
struct DerivePrefixOptions {
    level_override: Option<u8>,
    derive_tree: bool,
    derive_skills: bool,
    derive_items: bool,
}

impl DerivePrefixOptions {
    fn all() -> Self {
        Self {
            level_override: None,
            derive_tree: true,
            derive_skills: true,
            derive_items: true,
        }
    }
}

/// Derive a legal, connected prefix [`BuildSpec`] for an earlier milestone (§6.3, §6.4).
#[allow(clippy::too_many_arguments)]
fn build_derived_prefix_spec_with_options(
    target_spec: &BuildSpec,
    milestone: &MilestoneProfile,
    guardrail_profile: &GuardrailProfile,
    starter_profiles: &StarterGearProfileFile,
    graph: &PassiveGraph,
    index: &ExportIndex,
    db: &IndexDb,
    strict_ws_pool: bool,
    opts: DerivePrefixOptions,
) -> Result<BuildSpec> {
    let mut derived = target_spec.clone();
    derived.meta.milestone = milestone.name.clone();
    derived.character.level = opts
        .level_override
        .unwrap_or_else(|| milestone.level.min(target_spec.character.level))
        .max(1);

    // Strip milestone-owned config keys so this milestone's MilestoneContext applies cleanly.
    derived.config.remove("resistancePenalty");
    derived.config.remove("enemyIsBoss");
    for &(_, key) in QUEST_REWARD_CHECKBOXES {
        derived.config.remove(key);
    }

    let Some(class_info) = graph.class(&derived.character.class) else {
        bail!(
            "cannot derive milestone prefix for unknown class '{}'",
            derived.character.class
        );
    };
    let asc_info = if derived.character.ascendancy.is_empty() {
        None
    } else {
        graph
            .ascendancy(&derived.character.ascendancy)
            .filter(|a| a.class_name == class_info.name)
    };

    let grants = if opts.derive_tree {
        // -------------------------------------------------------------------
        // A. Ascendancy prefix (BFS from ascendancy start within `milestone.ascendancy_points`)
        // -------------------------------------------------------------------
        let asc_cap = u32::from(milestone.ascendancy_points.min(8));
        let (kept_asc, allocated_asc) = if let Some(asc) = asc_info
            && asc_cap > 0
        {
            select_ascendancy_prefix(
                graph,
                target_spec,
                &class_info.name,
                asc.id.as_str(),
                asc.start_node_id,
                asc_cap,
            )
        } else {
            (Vec::new(), BTreeSet::new())
        };

        // Infer grants (`E`, `C`, `AdditionalWeaponSet`, `AlternateClassStart`) from kept ascendancy.
        let mut asc_probe = derived.clone();
        asc_probe.tree.nodes = kept_asc.clone();
        asc_probe.tree.weapon_set_1.clear();
        asc_probe.tree.weapon_set_2.clear();
        asc_probe.tree.weapon_set_3.clear();
        asc_probe.tree.variants.retain(|nid, _| allocated_asc.contains(nid));
        let grants =
            EngineTreeGrants::infer_from_tree_with_strict(graph, &asc_probe, strict_ws_pool);

        // -------------------------------------------------------------------
        // B. Main-tree Set 0 prefix (`allocation_order` first, then BFS)
        // -------------------------------------------------------------------
        let level = u32::from(derived.character.level);
        let q = u32::from(milestone.quest_weapon_set_points);
        let e = grants.extra_points;
        let c = grants.passive_points_to_weapon_set_points;
        let total_cap = level.saturating_sub(1) + q + e;
        let ws_cap = q + c;
        // Align with F4 Rule 3c: never subtract converted `C` from Set 0 cap.
        let set0_cap = if strict_ws_pool {
            level.saturating_sub(1) + e
        } else {
            total_cap
        };

        let mut main_roots = vec![class_info.start_node_id];
        for &alt in &grants.alternate_class_start_nodes {
            if !main_roots.contains(&alt) {
                main_roots.push(alt);
            }
        }

        let (kept_set0, allocated_set0, set0_used) = select_main_set0_prefix(
            graph,
            target_spec,
            &main_roots,
            &allocated_asc,
            asc_info.map(|a| a.id.as_str()),
            set0_cap,
        );

        // -------------------------------------------------------------------
        // C. Weapon Set 1, 2, (and 3 if AdditionalWeaponSet granted) prefixes
        // -------------------------------------------------------------------
        let max_ws_points = ws_cap.min(total_cap.saturating_sub(set0_used));

        let kept_ws1 = select_weapon_set_prefix(
            graph,
            target_spec,
            &target_spec.tree.weapon_set_1,
            &allocated_set0,
            &allocated_asc,
            asc_info.map(|a| a.id.as_str()),
            max_ws_points,
        );
        let kept_ws2 = select_weapon_set_prefix(
            graph,
            target_spec,
            &target_spec.tree.weapon_set_2,
            &allocated_set0,
            &allocated_asc,
            asc_info.map(|a| a.id.as_str()),
            max_ws_points,
        );
        let kept_ws3 = if grants.additional_weapon_set {
            select_weapon_set_prefix(
                graph,
                target_spec,
                &target_spec.tree.weapon_set_3,
                &allocated_set0,
                &allocated_asc,
                asc_info.map(|a| a.id.as_str()),
                max_ws_points,
            )
        } else {
            Vec::new()
        };

        // Assemble derived tree & filter node-keyed metadata to allocated nodes only.
        let mut combined_set0 = kept_set0;
        combined_set0.extend(kept_asc);

        let all_allocated: BTreeSet<u32> = combined_set0
            .iter()
            .chain(kept_ws1.iter())
            .chain(kept_ws2.iter())
            .chain(kept_ws3.iter())
            .copied()
            .collect();

        derived.tree.nodes = combined_set0;
        derived.tree.weapon_set_1 = kept_ws1;
        derived.tree.weapon_set_2 = kept_ws2;
        derived.tree.weapon_set_3 = kept_ws3;
        derived
            .tree
            .attributes
            .str
            .retain(|nid| all_allocated.contains(nid));
        derived
            .tree
            .attributes
            .dex
            .retain(|nid| all_allocated.contains(nid));
        derived
            .tree
            .attributes
            .int
            .retain(|nid| all_allocated.contains(nid));
        derived
            .tree
            .variants
            .retain(|nid, _| all_allocated.contains(nid));
        derived
            .tree
            .jewels
            .retain(|nid, _| all_allocated.contains(nid));
        derived
            .tree
            .required
            .retain(|nid| all_allocated.contains(nid));
        derived
            .tree
            .allocation_order
            .retain(|nid| allocated_set0.contains(nid));
        derived
            .tree
            .mastery_effects
            .retain(|nid, _| all_allocated.contains(nid));

        if derived.character.weapon_set == 3 && !grants.additional_weapon_set {
            derived.character.weapon_set = 1;
        }
        grants
    } else {
        EngineTreeGrants::infer_from_tree_with_strict(graph, &derived, strict_ws_pool)
    };

    // -----------------------------------------------------------------------
    // D. Cap gem levels and support counts per milestone (§6.3)
    // -----------------------------------------------------------------------
    if opts.derive_skills {
        let max_gem_level = milestone.max_gem_level.max(1);
        let max_supports = milestone.max_support_gems as usize;

        for group in &mut derived.skills {
            if !grants.additional_weapon_set {
                group.sets.retain(|&s| s != 3);
                if group.sets.is_empty() {
                    group.enabled = false;
                    group.sets.push(1);
                }
            }

            let mut kept_supports = 0usize;
            let mut filtered_gems = Vec::with_capacity(group.gems.len());
            for mut gem in group.gems.drain(..) {
                let is_support = index
                    .resolve_gem(&gem.id)
                    .is_some_and(|rec| rec.is_support);
                if is_support && gem.enabled {
                    if kept_supports >= max_supports {
                        continue;
                    }
                    kept_supports += 1;
                }
                gem.level = gem.level.min(max_gem_level);
                filtered_gems.push(gem);
            }
            group.gems = filtered_gems;
        }

        // Keep `main_socket_group` pointing at an enabled group when possible.
        let cur_group_ok = derived
            .skills
            .get(derived.character.main_socket_group.saturating_sub(1) as usize)
            .is_some_and(|g| g.enabled && !g.gems.is_empty());
        if !cur_group_ok
            && let Some((idx, _)) = derived
                .skills
                .iter()
                .enumerate()
                .find(|(_, g)| g.enabled && !g.gems.is_empty())
        {
            derived.character.main_socket_group = (idx + 1) as u32;
        }
    }

    // -----------------------------------------------------------------------
    // E. Starter gear for this milestone (§6.3 + Pass 3)
    // -----------------------------------------------------------------------
    if opts.derive_items {
        let kept_jewel_keys: BTreeSet<String> = derived.tree.jewels.values().cloned().collect();
        derived.items.retain(|it| {
            if let Some(slot) = it.slot.as_deref() {
                let lower = slot.trim().to_ascii_lowercase();
                grants.additional_weapon_set || !lower.contains("set 3")
            } else {
                kept_jewel_keys.contains(&it.key)
            }
        });

        if !derived.items.is_empty() {
            let generated = generate_starter_build(
                &derived,
                milestone,
                guardrail_profile,
                starter_profiles,
                db,
            )?;
            derived.items = generated.starter_spec.items;
            derived.runes = generated.starter_spec.runes;
            derived.uptime_claims = generated.starter_spec.uptime_claims;
        } else {
            derived.runes.clear();
        }

        // Retain ailment answers that still have their backing item/passive/gem in the derived spec.
        let kept_item_keys: BTreeSet<&str> = derived.items.iter().map(|i| i.key.as_str()).collect();
        derived.answers.retain(|ans| {
            if let Some(ref item_key) = ans.item {
                kept_item_keys.contains(item_key.as_str())
            } else {
                true
            }
        });
    }

    Ok(derived)
}

/// Select a legal, connected prefix of target ascendancy nodes using BFS from `asc_start`.
fn select_ascendancy_prefix(
    graph: &PassiveGraph,
    target_spec: &BuildSpec,
    class_name: &str,
    asc_id: &str,
    asc_start: u32,
    asc_cap: u32,
) -> (Vec<u32>, BTreeSet<u32>) {
    let Some(asc_info) = graph.ascendancy(asc_id) else {
        return (Vec::new(), BTreeSet::new());
    };

    let mut target_order: HashMap<u32, usize> = HashMap::new();
    let mut candidate_set: BTreeSet<u32> = BTreeSet::new();
    for (idx, &nid) in target_spec.tree.nodes.iter().enumerate() {
        if let Some(node) = graph.node(nid)
            && !node.is_start_node()
            && !node.is_blighted
            && !node.is_unallocatable()
            && graph.node_belongs_to_ascendancy(node, asc_info)
        {
            target_order.entry(nid).or_insert(idx);
            candidate_set.insert(nid);
        }
    }

    let bfs_dist = compute_bfs_distances(graph, &[asc_start], &candidate_set);

    let mut allocated: BTreeSet<u32> = BTreeSet::new();
    allocated.insert(asc_start);
    let mut kept: Vec<u32> = Vec::new();
    let mut asc_used = 0u32;
    let mut chosen_mc_parents: BTreeSet<u32> = BTreeSet::new();
    let mut weapon_masteries = 0usize;
    let mut has_additional_ws = false;

    loop {
        let mut best: Option<(usize, usize, u32)> = None;
        for &nid in &candidate_set {
            if allocated.contains(&nid) {
                continue;
            }
            let Some(&dist) = bfs_dist.get(&nid) else {
                continue;
            };
            if !graph
                .neighbors(nid)
                .iter()
                .any(|nbr| allocated.contains(nbr))
            {
                continue;
            }
            let node = graph.node(nid).expect("candidate exists");
            let cost = if node.is_free || node.is_multiple_choice_option {
                0
            } else {
                1
            };
            if asc_used + cost > asc_cap {
                continue;
            }
            if !constraints_satisfied(node, &allocated, Some(asc_id), &target_spec.tree.variants) {
                continue;
            }
            if node.is_multiple_choice_option {
                let Some(parent) = node.multiple_choice_parent else {
                    continue;
                };
                if !allocated.contains(&parent) || chosen_mc_parents.contains(&parent) {
                    continue;
                }
            }
            if node.is_free
                && node.ascendancy_id.as_deref() == Some("Duelist1")
                && node.name.starts_with("Weapon Mastery:")
            {
                let max_wm = if has_additional_ws { 3 } else { 2 };
                if weapon_masteries >= max_wm {
                    continue;
                }
            }

            let key = (dist, target_order[&nid], nid);
            if best.is_none_or(|b| key < b) {
                best = Some(key);
            }
        }

        let Some((_, _, chosen)) = best else {
            break;
        };

        let node = graph.node(chosen).expect("chosen exists");
        let cost = if node.is_free || node.is_multiple_choice_option {
            0
        } else {
            1
        };
        asc_used += cost;
        if node.is_multiple_choice_option
            && let Some(parent) = node.multiple_choice_parent
        {
            chosen_mc_parents.insert(parent);
        }
        if node.is_free
            && node.ascendancy_id.as_deref() == Some("Duelist1")
            && node.name.starts_with("Weapon Mastery:")
        {
            weapon_masteries += 1;
        }
        if let Some(resolved) = graph.resolve_node(chosen, Some(class_name), Some(asc_id))
            && resolved.grants_additional_weapon_set
        {
            has_additional_ws = true;
        }
        allocated.insert(chosen);
        kept.push(chosen);
    }

    (kept, allocated)
}

/// Select a legal, connected prefix of Weapon Set 0 main-tree nodes, following
/// `target_spec.tree.allocation_order` when present and falling back to BFS from `roots`
/// only when `allocation_order` is empty or after consuming it (`docs/SPEC.md` §6.3, M15).
fn select_main_set0_prefix(
    graph: &PassiveGraph,
    target_spec: &BuildSpec,
    roots: &[u32],
    allocated_asc: &BTreeSet<u32>,
    asc_id: Option<&str>,
    set0_cap: u32,
) -> (Vec<u32>, BTreeSet<u32>, u32) {
    let mut target_order: HashMap<u32, usize> = HashMap::new();
    let mut candidate_set: BTreeSet<u32> = BTreeSet::new();
    for (idx, &nid) in target_spec.tree.nodes.iter().enumerate() {
        if let Some(node) = graph.node(nid)
            && !node.is_start_node()
            && !node.is_blighted
            && !node.is_unallocatable()
            && node.ascendancy_id.is_none()
        {
            target_order.entry(nid).or_insert(idx);
            candidate_set.insert(nid);
        }
    }

    let bfs_dist = compute_bfs_distances(graph, roots, &candidate_set);

    let mut allocated: BTreeSet<u32> = roots.iter().copied().collect();
    let mut combined_check: BTreeSet<u32> = allocated.union(allocated_asc).copied().collect();
    let mut kept: Vec<u32> = Vec::new();
    let mut used = 0u32;
    let mut chosen_mc_parents: BTreeSet<u32> = BTreeSet::new();

    let is_allocatable_now = |nid: u32,
                              allocated: &BTreeSet<u32>,
                              combined_check: &BTreeSet<u32>,
                              chosen_mc_parents: &BTreeSet<u32>,
                              used: u32|
     -> Option<u32> {
        if allocated.contains(&nid) {
            return None;
        }
        bfs_dist.get(&nid)?;
        if !graph
            .neighbors(nid)
            .iter()
            .any(|nbr| allocated.contains(nbr))
        {
            return None;
        }
        let node = graph.node(nid)?;
        let cost = if node.is_free { 0 } else { 1 };
        if used + cost > set0_cap {
            return None;
        }
        if !constraints_satisfied(node, combined_check, asc_id, &target_spec.tree.variants) {
            return None;
        }
        if node.is_multiple_choice_option {
            let parent = node.multiple_choice_parent?;
            if !allocated.contains(&parent) || chosen_mc_parents.contains(&parent) {
                return None;
            }
        }
        Some(cost)
    };

    // 1. Consume `allocation_order` first when present.
    if !target_spec.tree.allocation_order.is_empty() {
        let mut seen_order = BTreeSet::new();
        let mut remaining_order: Vec<u32> = target_spec
            .tree
            .allocation_order
            .iter()
            .copied()
            .filter(|nid| candidate_set.contains(nid) && seen_order.insert(*nid))
            .collect();

        while !remaining_order.is_empty() {
            let mut picked: Option<(usize, u32, u32)> = None;
            for (pos, &nid) in remaining_order.iter().enumerate() {
                if let Some(cost) =
                    is_allocatable_now(nid, &allocated, &combined_check, &chosen_mc_parents, used)
                {
                    picked = Some((pos, nid, cost));
                    break;
                }
            }
            let Some((pos, chosen, cost)) = picked else {
                break;
            };
            remaining_order.remove(pos);
            used += cost;
            let node = graph.node(chosen).expect("chosen exists");
            if node.is_multiple_choice_option
                && let Some(parent) = node.multiple_choice_parent
            {
                chosen_mc_parents.insert(parent);
            }
            allocated.insert(chosen);
            combined_check.insert(chosen);
            kept.push(chosen);
        }
    }

    // 2. Fall back to BFS when `allocation_order` is empty or exhausted with budget remaining.
    loop {
        let mut best: Option<(usize, usize, u32)> = None;
        for &nid in &candidate_set {
            let Some(&dist) = bfs_dist.get(&nid) else {
                continue;
            };
            if is_allocatable_now(nid, &allocated, &combined_check, &chosen_mc_parents, used)
                .is_none()
            {
                continue;
            }

            let key = (dist, target_order[&nid], nid);
            if best.is_none_or(|b| key < b) {
                best = Some(key);
            }
        }

        let Some((_, _, chosen)) = best else {
            break;
        };

        let node = graph.node(chosen).expect("chosen exists");
        if !node.is_free {
            used += 1;
        }
        if node.is_multiple_choice_option
            && let Some(parent) = node.multiple_choice_parent
        {
            chosen_mc_parents.insert(parent);
        }
        allocated.insert(chosen);
        combined_check.insert(chosen);
        kept.push(chosen);
    }

    (kept, allocated, used)
}

/// Select a legal, connected prefix of Weapon Set *i* (`1..=3`) nodes anchored to `allocated_set0`.
fn select_weapon_set_prefix(
    graph: &PassiveGraph,
    target_spec: &BuildSpec,
    target_ws_nodes: &[u32],
    allocated_set0: &BTreeSet<u32>,
    allocated_asc: &BTreeSet<u32>,
    asc_id: Option<&str>,
    max_ws_points: u32,
) -> Vec<u32> {
    if max_ws_points == 0 || target_ws_nodes.is_empty() {
        return Vec::new();
    }

    let mut target_order: HashMap<u32, usize> = HashMap::new();
    let mut candidate_set: BTreeSet<u32> = BTreeSet::new();
    for (idx, &nid) in target_ws_nodes.iter().enumerate() {
        if allocated_set0.contains(&nid) {
            continue;
        }
        if let Some(node) = graph.node(nid)
            && !node.is_global_only()
            && !node.is_blighted
            && !node.is_unallocatable()
        {
            target_order.entry(nid).or_insert(idx);
            candidate_set.insert(nid);
        }
    }

    let seeds: Vec<u32> = allocated_set0.iter().copied().collect();
    let bfs_dist = compute_bfs_distances(graph, &seeds, &candidate_set);

    let mut allocated_ws: BTreeSet<u32> = allocated_set0.clone();
    let mut combined_check: BTreeSet<u32> = allocated_set0.union(allocated_asc).copied().collect();
    let mut kept: Vec<u32> = Vec::new();
    let mut used = 0u32;

    loop {
        let mut best: Option<(usize, usize, u32)> = None;
        for &nid in &candidate_set {
            if allocated_ws.contains(&nid) {
                continue;
            }
            let Some(&dist) = bfs_dist.get(&nid) else {
                continue;
            };
            if !graph
                .neighbors(nid)
                .iter()
                .any(|nbr| allocated_ws.contains(nbr))
            {
                continue;
            }
            let node = graph.node(nid).expect("candidate exists");
            let cost = if node.is_free { 0 } else { 1 };
            if used + cost > max_ws_points {
                continue;
            }
            if !constraints_satisfied(node, &combined_check, asc_id, &target_spec.tree.variants) {
                continue;
            }

            let key = (dist, target_order[&nid], nid);
            if best.is_none_or(|b| key < b) {
                best = Some(key);
            }
        }

        let Some((_, _, chosen)) = best else {
            break;
        };

        let node = graph.node(chosen).expect("chosen exists");
        if !node.is_free {
            used += 1;
        }
        allocated_ws.insert(chosen);
        combined_check.insert(chosen);
        kept.push(chosen);
    }

    kept
}

fn constraints_satisfied(
    node: &PassiveNode,
    allocated: &BTreeSet<u32>,
    active_asc_id: Option<&str>,
    variants: &BTreeMap<u32, u32>,
) -> bool {
    if let Some(ref req_asc) = node.unlock_constraint_ascendancy
        && active_asc_id != Some(req_asc.as_str())
    {
        return false;
    }
    for &req_node in &node.unlock_constraint_nodes {
        if !allocated.contains(&req_node) {
            return false;
        }
    }
    if let Some(vreq) = node.variant_requirement
        && (!allocated.contains(&vreq.parent_node_id)
            || variants.get(&vreq.parent_node_id) != Some(&vreq.effect_id))
    {
        return false;
    }
    true
}

fn compute_bfs_distances(
    graph: &PassiveGraph,
    seeds: &[u32],
    allowed: &BTreeSet<u32>,
) -> HashMap<u32, usize> {
    let mut dist: HashMap<u32, usize> = HashMap::new();
    let mut queue: VecDeque<(u32, usize)> = VecDeque::new();
    for &seed in seeds {
        if dist.insert(seed, 0).is_none() {
            queue.push_back((seed, 0));
        }
    }
    while let Some((cur, d)) = queue.pop_front() {
        for &nbr in graph.neighbors(cur) {
            if allowed.contains(&nbr) && !dist.contains_key(&nbr) {
                dist.insert(nbr, d + 1);
                queue.push_back((nbr, d + 1));
            }
        }
    }
    dist
}

// ---------------------------------------------------------------------------
// Staging Pipeline: Per-Milestone (Default) & Unified `level_interval` (Q1 Opt-in)
// ---------------------------------------------------------------------------

/// Stage serialized `.build` artifacts across the requested milestones.
pub fn build_staged_artifacts(
    slug: &str,
    staged_specs: &[StagedMilestoneSpec],
    graph: &PassiveGraph,
    index: &ExportIndex,
    mode: StagingMode,
    link: Option<&str>,
) -> Result<Vec<StagedBuildArtifact>> {
    if staged_specs.is_empty() {
        bail!("no milestones selected for staging");
    }

    let safe_slug = sanitize_filename_component(slug);

    match mode {
        StagingMode::PerMilestone => {
            let mut out = Vec::with_capacity(staged_specs.len());
            for stage in staged_specs {
                let display_ms = milestone_display_label(&stage.milestone);
                let build_name = format!("{slug} - {display_ms} (Lv {})", stage.level);
                let mut opts = SerializeBuildOptions::for_milestone(
                    build_name,
                    Some(stage.milestone.clone()),
                );
                opts.link = link.map(ToOwned::to_owned);

                let serialized = serialize_ggg_build(&stage.spec, graph, index, &opts)?;
                let filename = format!(
                    "{safe_slug}_{:02}_{}.build",
                    stage.index + 1,
                    sanitize_filename_component(&stage.milestone)
                );
                out.push(StagedBuildArtifact {
                    filename,
                    milestone: stage.milestone.clone(),
                    level: stage.level,
                    source: stage.source.clone(),
                    tree_validation: stage.tree_validation.clone(),
                    serialized,
                });
            }
            Ok(out)
        }
        StagingMode::UnifiedLevelInterval => {
            let artifact = build_unified_level_interval_artifact(
                slug,
                &safe_slug,
                staged_specs,
                graph,
                index,
                link,
            )?;
            Ok(vec![artifact])
        }
    }
}

fn build_unified_level_interval_artifact(
    slug: &str,
    safe_slug: &str,
    staged_specs: &[StagedMilestoneSpec],
    graph: &PassiveGraph,
    index: &ExportIndex,
    link: Option<&str>,
) -> Result<StagedBuildArtifact> {
    // M16: Sort stages canonically before computing level intervals or picking the final stage.
    let mut ordered_stages: Vec<&StagedMilestoneSpec> = staged_specs.iter().collect();
    ordered_stages.sort_by_key(|st| {
        (
            canonical_milestone_rank(&st.milestone),
            st.level,
            st.index,
        )
    });

    let mut intervals: Vec<[u8; 2]> = Vec::with_capacity(ordered_stages.len());
    let mut prev_end = 0u8;
    for (i, st) in ordered_stages.iter().enumerate() {
        let start = if i == 0 {
            1
        } else {
            prev_end.saturating_add(1).min(100)
        };
        let end = if i + 1 == ordered_stages.len() {
            100
        } else {
            st.level.max(start).min(100)
        };
        intervals.push([start, end]);
        prev_end = end;
    }

    // Serialize each milestone independently first so we reuse all index/warning/markup logic.
    let mut per_stage: Vec<(usize, SerializedGggBuild)> = Vec::with_capacity(ordered_stages.len());
    for (i, st) in ordered_stages.iter().enumerate() {
        let mut opts = SerializeBuildOptions::for_milestone(
            slug.to_string(),
            Some(st.milestone.clone()),
        );
        opts.link = link.map(ToOwned::to_owned);
        let ser = serialize_ggg_build(&st.spec, graph, index, &opts)?;
        per_stage.push((i, ser));
    }

    let final_stage = *ordered_stages.last().expect("non-empty ordered_stages");
    let (_, final_ser) = per_stage.last().expect("non-empty per_stage");

    // Union passives across all stages, preserving respecced earlier-only passives with their
    // active contiguous `[start, end]` level intervals.
    let mut passive_timelines: BTreeMap<(String, u8), Vec<StageAppearance>> = BTreeMap::new();
    for (idx, ser) in &per_stage {
        if let Some(passives) = &ser.build.passives {
            for p in passives {
                let entry = passive_timelines
                    .entry((p.id().to_string(), p.weapon_set()))
                    .or_default();
                if entry.last().is_none_or(|(last_idx, _)| *last_idx != *idx) {
                    entry.push((*idx, p.additional_text().map(ToOwned::to_owned)));
                }
            }
        }
    }

    let mut unified_passives: Vec<BuildPassiveEntry> = Vec::new();
    for ((id, ws), appearances) in passive_timelines {
        for (lo, hi, additional_text) in contiguous_stage_runs(&appearances) {
            unified_passives.push(BuildPassiveEntry::Object(BuildPassive {
                id: id.clone(),
                level_interval: Some([intervals[lo][0], intervals[hi][1]]),
                weapon_set: Some(ws),
                additional_text,
            }));
        }
    }

    // Union skills and support gems across all stages, preserving earlier-milestone leveling
    // skills (e.g. `Arc` in `spec.act1.toml`) alongside endgame skills.
    let unified_skills = build_unified_skills(&per_stage, &intervals);

    // Inventory slots carry each milestone's exact `[start, end]` interval.
    let mut unified_slots: Vec<BuildInventorySlot> = Vec::new();
    for (idx, ser) in &per_stage {
        let interval = intervals[*idx];
        if let Some(slots) = &ser.build.inventory_slots {
            for slot in slots {
                let mut cloned = slot.clone();
                cloned.level_interval = Some(interval);
                unified_slots.push(cloned);
            }
        }
    }

    // Collect warnings from the final stage plus any distinct warnings from earlier stages.
    let all_warnings = collect_deduplicated_stage_warnings(&per_stage, final_ser);

    let build = Build {
        name: final_ser.build.name.clone(),
        author: final_ser.build.author.clone(),
        link: final_ser.build.link.clone(),
        description: final_ser.build.description.clone(),
        ascendancy: final_ser.build.ascendancy.clone(),
        passives: Some(unified_passives),
        skills: Some(unified_skills),
        inventory_slots: Some(unified_slots),
    };

    validate_ggg_build(&build)?;
    let json = serde_json::to_string_pretty(&build)
        .context("failed to serialize unified GGG .build JSON")?;

    Ok(StagedBuildArtifact {
        filename: format!("{safe_slug}.build"),
        milestone: final_stage.milestone.clone(),
        level: final_stage.level,
        source: final_stage.source.clone(),
        tree_validation: final_stage.tree_validation.clone(),
        serialized: SerializedGggBuild {
            build,
            json,
            warnings: all_warnings,
        },
    })
}

type StageAppearance = (usize, Option<String>);
type StageRun = (usize, usize, Option<String>);

#[derive(Debug, Default)]
struct UnifiedSupportTimeline {
    first_seen: (usize, usize),
    appearances: Vec<StageAppearance>,
}

#[derive(Debug, Default)]
struct UnifiedSkillTimeline {
    first_seen: (usize, usize),
    appearances: Vec<StageAppearance>,
    supports: BTreeMap<(String, usize), UnifiedSupportTimeline>,
}

fn build_unified_skills(
    per_stage: &[(usize, SerializedGggBuild)],
    intervals: &[[u8; 2]],
) -> Vec<BuildSkillEntry> {
    let mut timelines: BTreeMap<(String, usize), UnifiedSkillTimeline> = BTreeMap::new();

    for (stage_idx, ser) in per_stage {
        let Some(skills) = &ser.build.skills else {
            continue;
        };
        let mut skill_occ: HashMap<String, usize> = HashMap::new();
        for (group_pos, entry) in skills.iter().enumerate() {
            let sid = entry.id().to_string();
            let occ = {
                let count = skill_occ.entry(sid.clone()).or_insert(0);
                let cur = *count;
                *count += 1;
                cur
            };
            let skill_text = entry
                .as_object()
                .and_then(|s| s.additional_text.clone());

            let tl = timelines.entry((sid, occ)).or_insert_with(|| UnifiedSkillTimeline {
                first_seen: (*stage_idx, group_pos),
                appearances: Vec::new(),
                supports: BTreeMap::new(),
            });
            if tl.appearances.last().is_none_or(|(s, _)| *s != *stage_idx) {
                tl.appearances.push((*stage_idx, skill_text));
            }

            if let Some(sups) = entry.as_object().and_then(|s| s.support_skills.as_deref()) {
                let mut sup_occ_map: HashMap<String, usize> = HashMap::new();
                for (sup_pos, sup) in sups.iter().enumerate() {
                    let sup_id = sup.id().to_string();
                    let sup_occ = {
                        let count = sup_occ_map.entry(sup_id.clone()).or_insert(0);
                        let cur = *count;
                        *count += 1;
                        cur
                    };
                    let stl = tl.supports.entry((sup_id, sup_occ)).or_insert_with(|| {
                        UnifiedSupportTimeline {
                            first_seen: (*stage_idx, sup_pos),
                            appearances: Vec::new(),
                        }
                    });
                    if stl.appearances.last().is_none_or(|(s, _)| *s != *stage_idx) {
                        stl.appearances
                            .push((*stage_idx, sup.additional_text().map(ToOwned::to_owned)));
                    }
                }
            }
        }
    }

    let mut ordered_skills: Vec<((String, usize), UnifiedSkillTimeline)> =
        timelines.into_iter().collect();
    ordered_skills.sort_by_key(|(_, tl)| tl.first_seen);

    let mut out = Vec::new();
    for ((sid, _), tl) in ordered_skills {
        let mut ordered_sups: Vec<((String, usize), UnifiedSupportTimeline)> =
            tl.supports.into_iter().collect();
        ordered_sups.sort_by_key(|(_, stl)| stl.first_seen);

        for (lo, hi, additional_text) in contiguous_stage_runs(&tl.appearances) {
            let mut support_entries = Vec::new();
            for ((sup_id, _), stl) in &ordered_sups {
                let in_span: Vec<StageAppearance> = stl
                    .appearances
                    .iter()
                    .filter(|(s, _)| *s >= lo && *s <= hi)
                    .cloned()
                    .collect();
                for (slo, shi, sup_text) in contiguous_stage_runs(&in_span) {
                    support_entries.push(BuildSupportEntry::Object(BuildSupport {
                        id: sup_id.clone(),
                        level_interval: Some([intervals[slo][0], intervals[shi][1]]),
                        additional_text: sup_text,
                    }));
                }
            }

            out.push(BuildSkillEntry::Object(BuildSkill {
                id: sid.clone(),
                level_interval: Some([intervals[lo][0], intervals[hi][1]]),
                additional_text,
                support_skills: if support_entries.is_empty() {
                    None
                } else {
                    Some(support_entries)
                },
            }));
        }
    }

    out
}

fn contiguous_stage_runs(appearances: &[StageAppearance]) -> Vec<StageRun> {
    let mut runs: Vec<(usize, usize, Option<String>)> = Vec::new();
    for (stage_idx, text) in appearances {
        if let Some((_lo, hi, cur_text)) = runs.last_mut()
            && *stage_idx == *hi + 1
        {
            *hi = *stage_idx;
            if text.is_some() {
                *cur_text = text.clone();
            }
        } else {
            runs.push((*stage_idx, *stage_idx, text.clone()));
        }
    }
    runs
}

fn collect_deduplicated_stage_warnings(
    per_stage: &[(usize, SerializedGggBuild)],
    final_ser: &SerializedGggBuild,
) -> Vec<ExportWarning> {
    let mut all_warnings: Vec<ExportWarning> = Vec::new();
    let mut seen = BTreeSet::new();

    let mut push_unique = |w: &ExportWarning| {
        let key = (
            w.code,
            w.entity_id.clone(),
            w.entity_name.clone(),
            w.dropped,
            w.message.clone(),
        );
        if seen.insert(key) {
            all_warnings.push(w.clone());
        }
    };

    for w in &final_ser.warnings {
        push_unique(w);
    }
    for (_, ser) in &per_stage[..per_stage.len().saturating_sub(1)] {
        for w in &ser.warnings {
            push_unique(w);
        }
    }

    all_warnings
}
