use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, load_buildspec_input};
use crate::config::WorkspacePaths;
use crate::db::{IndexDb, default_db_path};
use crate::guardrails::MilestonesFile;
use crate::optimizer::GearTarget;

pub use super::filter_rules::validate_filter_syntax;
use super::filter_rules::{
    append_pickup_blocks, append_standard_blocks, format_show_block, is_armour_type,
    load_db_bases_and_uniques, poe2_filter_class_name, quote_list, select_level_bases,
};
use super::ggg_item_text::parse_item_text;
use super::install::{normalize_install_path, resolve_build_planner_dir};
use super::staging::sanitize_filename_component;

pub const FILTER_DIR_ENV: &str = "POE2LAB_FILTER_DIR";

/// Options controlling PoE 2 `.filter` generation and optional Windows install.
#[derive(Debug, Clone, Default)]
pub struct FilterExportOptions {
    pub out_dir: Option<PathBuf>,
    pub milestone: Option<String>,
    pub level_override: Option<u8>,
    pub install: bool,
    pub create: bool,
    pub install_dir: Option<PathBuf>,
    /// What to look for in each slot, measured on the live character. Empty for a bare plan.
    pub gear_targets: Vec<GearTarget>,
}

/// Structured report returned by CLI `poe2lab export --filter` and `POST /api/characters/{slug}/export-filter`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilterExportReport {
    pub slug: String,
    pub milestone: String,
    pub level: u8,
    pub filename: String,
    pub output_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_path: Option<String>,
    pub weapon_types: Vec<String>,
    pub armour_archetypes: Vec<String>,
    pub target_unique_bases: Vec<String>,
    pub base_types_count: usize,
    pub rule_blocks_count: usize,
    pub filter_text: String,
}

/// Generated filter text plus metadata before writing/installing to disk.
#[derive(Debug, Clone)]
pub struct GeneratedBuildFilter {
    pub weapon_types: Vec<String>,
    pub armour_archetypes: Vec<String>,
    pub target_unique_bases: Vec<String>,
    pub base_types_count: usize,
    pub rule_blocks_count: usize,
    pub filter_text: String,
}

/// Generate a valid, build-tailored PoE 2 v1.0 `.filter` from `spec` and `data/poe2.db`.
///
/// With `gear_targets`, only the bases that beat what the character wears stand out. Without them
/// (a plan with no live character) every base of the plan's weapon and armour types does.
pub fn generate_build_filter(
    spec: &BuildSpec,
    db: &IndexDb,
    slug: &str,
    level: u8,
    milestone: &str,
    gear_targets: &[GearTarget],
) -> Result<GeneratedBuildFilter> {
    let catalog = load_db_bases_and_uniques(db)?;
    let (bases, by_name_lower, unique_to_base) = (
        &catalog.bases,
        &catalog.by_name_lower,
        &catalog.unique_to_base,
    );
    let mut weapon_pairs: BTreeSet<(String, Option<String>)> = BTreeSet::new();
    let mut armour_archetypes: BTreeSet<String> = BTreeSet::new();
    let mut target_unique_bases: BTreeSet<String> = BTreeSet::new();

    for item in &spec.items {
        let parsed = parse_item_text(&item.raw);
        let is_unique = parsed.rarity.eq_ignore_ascii_case("UNIQUE");
        if is_unique {
            if let Some(base) = parsed.base_name.as_deref().filter(|s| !s.trim().is_empty()) {
                target_unique_bases.insert(base.trim().to_string());
            } else if let Some(title) = parsed.title.as_deref()
                && let Some(base) = unique_to_base.get(&title.trim().to_ascii_lowercase())
            {
                target_unique_bases.insert(base.clone());
            }
        }
        let Some(base_name) = parsed
            .base_name
            .as_deref()
            .or(parsed.title.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(&idx) = by_name_lower.get(&base_name.to_ascii_lowercase()) else {
            continue;
        };
        let row = &bases[idx];
        if is_armour_type(&row.item_type) {
            if let Some(sub) = row.sub_type.as_deref().filter(|s| !s.trim().is_empty()) {
                armour_archetypes.insert(sub.to_string());
            }
        } else if poe2_filter_class_name(&row.item_type, row.sub_type.as_deref()).is_some() {
            weapon_pairs.insert((row.item_type.clone(), row.sub_type.clone()));
        }
    }

    let mut weapon_bases: BTreeSet<String> = BTreeSet::new();
    let mut weapon_classes: BTreeSet<String> = BTreeSet::new();
    for (item_type, sub_type) in &weapon_pairs {
        if let Some(cls) = poe2_filter_class_name(item_type, sub_type.as_deref()) {
            weapon_classes.insert(cls.to_string());
        }
        for name in select_level_bases(bases, item_type, sub_type.as_deref(), level) {
            weapon_bases.insert(name);
        }
    }

    let mut armour_bases_by_slot: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    let mut total_selected_bases = weapon_bases.len();
    for slot_type in ["Body Armour", "Helmet", "Gloves", "Boots"] {
        let mut slot_bases = BTreeSet::new();
        for arch in &armour_archetypes {
            for name in select_level_bases(bases, slot_type, Some(arch.as_str()), level) {
                slot_bases.insert(name);
            }
        }
        if !slot_bases.is_empty() {
            total_selected_bases += slot_bases.len();
            armour_bases_by_slot.insert(slot_type, slot_bases.into_iter().collect());
        }
    }

    let is_endgame = matches!(milestone, "early-maps" | "endgame") || level >= 65;
    let target_gem_level = ((u32::from(level) / 4).clamp(1, 20)) as u8;
    let target_support_tier = match milestone {
        "act1" => 1,
        "act2" => 2,
        "act3" => 3,
        "act4" => 4,
        _ => 5,
    };

    let mut blocks: Vec<String> = Vec::new();
    let target_uniques_vec: Vec<String> = target_unique_bases.into_iter().collect();
    if !target_uniques_vec.is_empty() {
        let base_cond = format!("BaseType == {}", quote_list(&target_uniques_vec));
        blocks.push(format_show_block(
            "Target Build Uniques (from spec.toml)",
            &[
                "Rarity == Unique",
                &base_cond,
                "SetFontSize 45",
                "SetTextColor 255 175 60 255",
                "SetBorderColor 255 175 60 255",
                "SetBackgroundColor 45 20 5 245",
                "PlayAlertSound 6 300",
                "PlayEffect Orange",
                "MinimapIcon 0 Orange Star",
            ],
        ));
    }

    blocks.push(format_show_block(
        "All Other Uniques",
        &[
            "Rarity == Unique",
            "SetFontSize 40",
            "SetTextColor 175 96 37 255",
            "SetBorderColor 175 96 37 255",
            "SetBackgroundColor 25 12 5 235",
            "PlayAlertSound 3 250",
            "PlayEffect Brown",
            "MinimapIcon 1 Brown Star",
        ],
    ));

    let gem_level = format!("GemLevel >= {target_gem_level}");
    blocks.push(format_show_block(
        &format!("Uncut Spirit & Skill Gems (Target Gem Level >= {target_gem_level})"),
        &[
            "BaseType \"Uncut Spirit Gem\" \"Uncut Skill Gem\"",
            &gem_level,
            "SetFontSize 42",
            "SetTextColor 40 240 220 255",
            "SetBorderColor 40 240 220 255",
            "SetBackgroundColor 8 36 42 245",
            "PlayAlertSound 2 280",
            "PlayEffect Cyan",
            "MinimapIcon 1 Cyan Triangle",
        ],
    ));

    blocks.push(format_show_block(
        &format!("Uncut Support Gems (Tier {target_support_tier}+)"),
        &[
            "BaseType \"Uncut Support Gem\"",
            "SetFontSize 38",
            "SetTextColor 120 230 255 255",
            "SetBorderColor 90 200 240 255",
            "SetBackgroundColor 10 28 38 235",
            "PlayEffect Cyan Temp",
            "MinimapIcon 2 Cyan Triangle",
        ],
    ));

    if gear_targets.is_empty() {
        append_plan_gear_blocks(
            &mut blocks,
            weapon_bases.into_iter().collect(),
            &armour_bases_by_slot,
            is_endgame,
        );
    } else {
        total_selected_bases = append_pickup_blocks(&mut blocks, gear_targets);
    }
    append_standard_blocks(&mut blocks, is_endgame, !gear_targets.is_empty());

    let join_or_any = |set: &BTreeSet<String>| {
        if set.is_empty() {
            "Any".to_string()
        } else {
            set.iter().cloned().collect::<Vec<_>>().join(", ")
        }
    };
    let header = format!(
        "# Path of Exile 2 v1.0 Build-Tailored Loot Filter\n\
         # Generated by poe2-build-lab for {slug} (Lv {level}, {milestone})\n\
         # Weapons: {}\n\
         # Armour Archetypes: {}\n\n",
        join_or_any(&weapon_classes),
        join_or_any(&armour_archetypes)
    );
    let filter_text = format!("{header}{}", blocks.join("\n"));
    validate_filter_syntax(&filter_text)?;

    Ok(GeneratedBuildFilter {
        weapon_types: weapon_classes.into_iter().collect(),
        armour_archetypes: armour_archetypes.into_iter().collect(),
        target_unique_bases: target_uniques_vec,
        base_types_count: total_selected_bases,
        rule_blocks_count: blocks.len(),
        filter_text,
    })
}

/// Highlights every base of the plan's weapon and armour types near the character's level.
fn append_plan_gear_blocks(
    blocks: &mut Vec<String>,
    weapon_bases_vec: Vec<String>,
    armour_bases_by_slot: &BTreeMap<&'static str, Vec<String>>,
    is_endgame: bool,
) {
    let min_rarity = if is_endgame {
        "Rarity >= Rare"
    } else {
        "Rarity >= Magic"
    };
    if !weapon_bases_vec.is_empty() {
        let base_cond = format!("BaseType == {}", quote_list(&weapon_bases_vec));
        blocks.push(format_show_block(
            "Build Weapon Upgrade Bases",
            &[
                min_rarity,
                &base_cond,
                "SetFontSize 42",
                "SetTextColor 255 230 120 255",
                "SetBorderColor 240 190 70 255",
                "SetBackgroundColor 38 28 10 245",
                "PlayAlertSound 1 250",
                "PlayEffect Yellow",
                "MinimapIcon 1 Yellow Diamond",
            ],
        ));
        if is_endgame {
            blocks.push(format_show_block(
                "Build Weapon Normal Crafting Bases (Endgame)",
                &[
                    "Rarity == Normal",
                    "ItemLevel >= 78",
                    &base_cond,
                    "SetFontSize 36",
                    "SetTextColor 235 235 235 255",
                    "SetBorderColor 210 175 80 255",
                    "SetBackgroundColor 24 20 12 230",
                ],
            ));
        }
    }

    for (slot_type, slot_bases) in armour_bases_by_slot {
        let base_cond = format!("BaseType == {}", quote_list(slot_bases));
        blocks.push(format_show_block(
            &format!("Build Armour Upgrades ({slot_type})"),
            &[
                min_rarity,
                &base_cond,
                "SetFontSize 38",
                "SetTextColor 165 235 165 255",
                "SetBorderColor 110 210 130 255",
                "SetBackgroundColor 12 32 18 240",
                "MinimapIcon 2 Green Square",
            ],
        ));
    }
}

/// Resolve the Windows `Documents\My Games\Path of Exile 2\` directory for `.filter` installs.
pub fn resolve_poe2_filter_dir(
    paths: &WorkspacePaths,
    explicit_dir: Option<&Path>,
) -> Result<PathBuf> {
    if let Some(dir) = explicit_dir {
        let (norm, _) = normalize_install_path(&dir.to_string_lossy());
        return Ok(norm);
    }
    if let Ok(env_val) = std::env::var(FILTER_DIR_ENV) {
        let trimmed = env_val.trim();
        if !trimmed.is_empty() {
            let (norm, _) = normalize_install_path(trimmed);
            return Ok(norm);
        }
    }
    let bp = resolve_build_planner_dir(paths, None)?;
    let parent = bp
        .path
        .parent()
        .context("resolved BuildPlanner path has no parent Path of Exile 2 directory")?;
    Ok(parent.to_path_buf())
}

/// Write a generated `.filter` to `out_dir` and optionally install it into the PoE 2 Documents folder.
pub fn run_filter_export_with_db(
    paths: &WorkspacePaths,
    spec: &BuildSpec,
    db: &IndexDb,
    slug: &str,
    level: u8,
    milestone: &str,
    opts: &FilterExportOptions,
) -> Result<FilterExportReport> {
    let safe_slug = sanitize_filename_component(slug);
    let generated =
        generate_build_filter(spec, db, &safe_slug, level, milestone, &opts.gear_targets)?;
    let filename = format!("poe2lab_{safe_slug}.filter");

    let out_dir = opts
        .out_dir
        .clone()
        .unwrap_or_else(|| paths.root.join("builds").join(&safe_slug).join("export"));
    fs::create_dir_all(&out_dir)
        .with_context(|| format!("failed to create export directory {}", out_dir.display()))?;
    let output_path = out_dir.join(&filename);
    fs::write(&output_path, &generated.filter_text)
        .with_context(|| format!("failed to write filter {}", output_path.display()))?;

    let installed_path = if opts.install {
        let target_dir = resolve_poe2_filter_dir(paths, opts.install_dir.as_deref())?;
        if !target_dir.exists() {
            if !opts.create {
                bail!(
                    "PoE 2 filter directory does not exist: {} (pass --create to create it)",
                    target_dir.display()
                );
            }
            fs::create_dir_all(&target_dir)
                .with_context(|| format!("failed to create {}", target_dir.display()))?;
        }
        let dest = target_dir.join(&filename);
        fs::write(&dest, &generated.filter_text)
            .with_context(|| format!("failed to install filter to {}", dest.display()))?;
        Some(dest.display().to_string())
    } else {
        None
    };

    Ok(FilterExportReport {
        slug: safe_slug,
        milestone: milestone.to_string(),
        level,
        filename,
        output_path: output_path.display().to_string(),
        installed_path,
        weapon_types: generated.weapon_types,
        armour_archetypes: generated.armour_archetypes,
        target_unique_bases: generated.target_unique_bases,
        base_types_count: generated.base_types_count,
        rule_blocks_count: generated.rule_blocks_count,
        filter_text: generated.filter_text,
    })
}

/// Top-level CLI helper for `poe2lab export --filter`.
pub fn run_filter_export(
    paths: &WorkspacePaths,
    spec_input: &str,
    slug_override: Option<&str>,
    opts: &FilterExportOptions,
) -> Result<FilterExportReport> {
    let db_path = default_db_path(paths);
    let db = IndexDb::open_readonly(&db_path)?;
    let loaded = load_buildspec_input(spec_input, opts.milestone.as_deref(), Some(paths))?;
    let milestones = MilestonesFile::load_from_workspace(paths)?;
    let milestone = opts
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let m = loaded.spec.meta.milestone.trim();
            (!m.is_empty()).then_some(m)
        })
        .unwrap_or(&milestones.default_milestone)
        .to_string();
    let level = opts.level_override.unwrap_or(loaded.spec.character.level);
    let slug = slug_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let s = loaded.spec.meta.slug.trim();
            (!s.is_empty()).then_some(s)
        })
        .unwrap_or("unnamed-build");
    run_filter_export_with_db(paths, &loaded.spec, &db, slug, level, &milestone, opts)
}
