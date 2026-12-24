use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, load_buildspec_input};
use crate::character::store::write_file_atomic;
use crate::config::WorkspacePaths;
use crate::db::{IndexDb, default_db_path};
use crate::guardrails::MilestonesFile;
use crate::optimizer::GearTarget;

use super::filter_catalog::{DbFilterCatalog, LootTiers, filter_class};
use super::filter_gear::append_equipment;
use super::filter_loot::append_loot;
use super::filter_style::{FilterLegendEntry, RuleSet, UNKNOWN};
use super::filter_syntax::validate_filter_syntax;
use super::ggg_item_text::parse_item_text;
use super::install::{normalize_install_path, resolve_build_planner_dir};
use super::staging::sanitize_filename_component;

pub const FILTER_DIR_ENV: &str = "POE2LAB_FILTER_DIR";

/// How much worthless equipment the filter hides. Currency, gems, uniques, waystones, and keys are
/// never hidden.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum FilterStrictness {
    /// Hide nothing and give worthless items small labels
    Relaxed,
    /// Hide plain gear and outgrown flasks after act 1, and magic gear in maps
    #[default]
    Regular,
    /// Also hide magic gear after act 2, and rares with a low unidentified tier in maps
    Strict,
}

/// Area level from which each rarity of unwanted equipment is hidden.
pub(super) struct HiddenFrom {
    pub(super) rare: Option<u8>,
    pub(super) magic: Option<u8>,
    pub(super) normal: Option<u8>,
}

impl FilterStrictness {
    pub(super) fn hides_from(self, first_map: u8) -> HiddenFrom {
        let (rare, magic, normal) = match self {
            Self::Relaxed => (None, None, None),
            Self::Regular => (None, Some(first_map), Some(16)),
            Self::Strict => (Some(first_map), Some(33), Some(4)),
        };
        HiddenFrom {
            rare,
            magic,
            normal,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Relaxed => "relaxed",
            Self::Regular => "regular",
            Self::Strict => "strict",
        }
    }
}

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
    pub strictness: FilterStrictness,
}

/// Structured report returned by CLI `poe2lab export --filter` and `POST /api/characters/{slug}/export-filter`.
#[derive(Debug, Clone, Serialize)]
pub struct FilterExportReport {
    pub slug: String,
    pub milestone: String,
    pub level: u8,
    pub strictness: FilterStrictness,
    /// Whether upgrades were measured on the live character rather than taken from the plan.
    pub measured: bool,
    pub filename: String,
    pub output_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_path: Option<String>,
    #[serde(flatten)]
    pub filter: GeneratedBuildFilter,
}

/// Everything a filter is built from.
pub struct FilterInput<'a> {
    pub spec: &'a BuildSpec,
    pub db: &'a IndexDb,
    pub tiers: &'a LootTiers,
    pub slug: &'a str,
    pub level: u8,
    pub milestone: &'a str,
    pub gear_targets: &'a [GearTarget],
    pub strictness: FilterStrictness,
}

/// Generated filter text plus metadata before writing/installing to disk.
#[derive(Debug, Clone, Serialize)]
pub struct GeneratedBuildFilter {
    pub weapon_types: Vec<String>,
    pub armour_archetypes: Vec<String>,
    pub target_unique_bases: Vec<String>,
    pub base_types_count: usize,
    pub rule_blocks_count: usize,
    /// What each kind of drop looks like, in match order.
    pub legend: Vec<FilterLegendEntry>,
    pub filter_text: String,
}

/// What the build wants from the ground, resolved against the item database.
pub(super) struct FilterPlan<'a> {
    pub(super) level: u8,
    pub(super) strictness: FilterStrictness,
    pub(super) tiers: &'a LootTiers,
    pub(super) catalog: &'a DbFilterCatalog,
    pub(super) gear_targets: &'a [GearTarget],
    /// Bases of the uniques in the plan.
    pub(super) uniques: &'a BTreeSet<String>,
    /// PoB2 type and sub-type of each planned weapon and off-hand.
    pub(super) weapons: &'a BTreeSet<(String, Option<String>)>,
    /// Defence types of the planned armour.
    pub(super) archetypes: &'a BTreeSet<String>,
}

/// Generate a build-tailored PoE 2 v1.0 `.filter`.
///
/// Rules depend on the area level, so one file stays right from act 1 into maps. With
/// `gear_targets`, bases that beat what the character wears stand out most.
pub fn generate_build_filter(input: &FilterInput<'_>) -> Result<GeneratedBuildFilter> {
    let catalog = DbFilterCatalog::load(input.db)?;
    let mut uniques = BTreeSet::new();
    let mut weapons = BTreeSet::new();
    let mut archetypes = BTreeSet::new();
    let mut add_kind = |name: &str| {
        let Some(base) = catalog.base(name) else {
            return;
        };
        match base.item_type.as_str() {
            "Body Armour" | "Boots" | "Gloves" | "Helmet" => {
                archetypes.extend(base.sub_type.clone());
            }
            "Amulet" | "Belt" | "Charm" | "Flask" | "Ring" => {}
            item_type => {
                if filter_class(item_type, base.sub_type.as_deref()).is_some() {
                    weapons.insert((item_type.to_string(), base.sub_type.clone()));
                }
            }
        }
    };
    let goals = input.gear_targets.iter().filter_map(|t| t.goal.as_ref());
    let raws = input.spec.items.iter().map(|item| item.raw.as_str());
    for raw in raws.chain(goals.map(|goal| goal.raw.as_str())) {
        let item = parse_item_text(raw);
        let (base, title) = (item.base_name.as_deref(), item.title.as_deref());
        if item.rarity.eq_ignore_ascii_case("UNIQUE")
            && let Some(base) = catalog.unique_drop_base(base, title)
        {
            uniques.insert(base.to_string());
            add_kind(base);
        } else if let Some(name) = base.or(title) {
            add_kind(name);
        }
    }
    for target in input.gear_targets {
        if target.slot.starts_with("Weapon") {
            add_kind(&target.base.name);
        }
    }

    let plan = FilterPlan {
        level: input.level,
        strictness: input.strictness,
        tiers: input.tiers,
        catalog: &catalog,
        gear_targets: input.gear_targets,
        uniques: &uniques,
        weapons: &weapons,
        archetypes: &archetypes,
    };
    let mut rules = RuleSet::default();
    append_loot(&mut rules, &plan);
    let base_types_count = append_equipment(&mut rules, &plan);
    rules.show("Items This Filter Does Not Know", UNKNOWN, &[]);

    let weapon_types: Vec<String> = plan
        .weapon_classes()
        .into_iter()
        .map(str::to_string)
        .collect();
    let armour_archetypes: Vec<String> = archetypes.iter().cloned().collect();
    let or_any = |names: &[String]| match names {
        [] => "any".to_string(),
        names => names.join(", "),
    };
    let header = format!(
        "# Path of Exile 2 loot filter for {}, made by poe2-build-lab\n\
         # Level {} ({}), strictness {}, trade prices from {} ({})\n\
         # Weapons: {}. Armour: {}.\n\
         # Turn it on under Options > Game > Item Filter. After an update, type /reloaditemfilter in chat.\n",
        input.slug,
        input.level,
        input.milestone,
        input.strictness.as_str(),
        input.tiers.priced_on,
        input.tiers.league,
        or_any(&weapon_types),
        or_any(&armour_archetypes),
    );
    let (rule_blocks_count, legend) = (rules.count, std::mem::take(&mut rules.legend));
    let filter_text = rules.into_text(&header);
    validate_filter_syntax(&filter_text)?;

    Ok(GeneratedBuildFilter {
        weapon_types,
        armour_archetypes,
        target_unique_bases: uniques.iter().cloned().collect(),
        base_types_count,
        rule_blocks_count,
        legend,
        filter_text,
    })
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
    let filter = generate_build_filter(&FilterInput {
        spec,
        db,
        tiers: &LootTiers::load_from_workspace(paths)?,
        slug: &safe_slug,
        level,
        milestone,
        gear_targets: &opts.gear_targets,
        strictness: opts.strictness,
    })?;
    let filename = format!("poe2lab_{safe_slug}.filter");

    let out_dir = opts
        .out_dir
        .clone()
        .unwrap_or_else(|| paths.root.join("builds").join(&safe_slug).join("export"));
    let output_path = out_dir.join(&filename);
    write_file_atomic(&output_path, filter.filter_text.as_bytes())?;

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
        write_file_atomic(&dest, filter.filter_text.as_bytes())?;
        Some(dest.display().to_string())
    } else {
        None
    };

    Ok(FilterExportReport {
        slug: safe_slug,
        milestone: milestone.to_string(),
        level,
        strictness: opts.strictness,
        measured: !opts.gear_targets.is_empty(),
        filename,
        output_path: output_path.display().to_string(),
        installed_path,
        filter,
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
