use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{
    ASCENDANCIES_1_0, AscendancyInfo, BuildSpec, CLASSES_1_0, CharacterSpec, ClassInfo, MetaSpec,
    MilestoneContext, ObjectiveSpec, StarterGearSpec, TreeSpec, load_buildspec_input,
    lookup_ascendancy, lookup_ascendancy_by_name, lookup_class,
};
use crate::config::WorkspacePaths;
use crate::copilot::format_unix_secs_utc;
use crate::guardrails::{GuardrailsFile, guardrails_profile_path};
use crate::synergy::radar::DEFAULT_LEAGUE;

pub const CHARACTER_SCHEMA_VERSION: u32 = 1;
pub const ACTIVE_CHARACTER_ENV: &str = "POE2LAB_CHAR";
pub const DEFAULT_ACTIVE_SPEC: &str = "spec.toml";
pub const DEFAULT_GUARDRAIL_PROFILE: &str = "balanced";

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com0", "com1", "com2", "com3", "com4", "com5", "com6", "com7",
    "com8", "com9", "lpt0", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterProfile {
    pub schema_version: u32,
    pub slug: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_game_name: Option<String>,
    pub class: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy: Option<String>,
    #[serde(default = "default_league")]
    pub league: String,
    #[serde(default = "default_level_one")]
    pub current_level: u8,
    #[serde(default = "default_milestone_act1")]
    pub current_milestone: String,
    #[serde(default = "default_guardrail_profile")]
    pub guardrail_profile: String,
    #[serde(default = "default_active_spec")]
    pub active_spec: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default)]
    pub archived: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterSummary {
    pub slug: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_game_name: Option<String>,
    pub class: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy: Option<String>,
    pub league: String,
    pub current_level: u8,
    pub current_milestone: String,
    pub guardrail_profile: String,
    pub active_spec: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    pub archived: bool,
    pub active: bool,
    pub has_planned_spec: bool,
    pub has_live_spec: bool,
    pub snapshot_count: usize,
    pub death_count: usize,
    pub loot_eval_count: usize,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterListReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_slug: Option<String>,
    pub characters: Vec<CharacterSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterShowReport {
    pub active: bool,
    pub character: CharacterProfile,
    pub character_dir: String,
    pub spec_path: String,
    pub planned_spec_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_spec_path: Option<String>,
    pub snapshot_count: usize,
    pub death_count: usize,
    pub loot_eval_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterUseReport {
    pub active_slug: String,
    pub character: CharacterProfile,
}

#[derive(Debug, Clone, Default)]
pub struct CreateCharacterOptions {
    pub slug: String,
    pub display_name: Option<String>,
    pub class: Option<String>,
    pub ascendancy: Option<String>,
    pub league: Option<String>,
    pub current_level: Option<u8>,
    pub current_milestone: Option<String>,
    pub guardrail_profile: Option<String>,
    pub from: Option<String>,
    pub tags: Vec<String>,
    pub notes: Option<String>,
    pub activate: bool,
}

#[derive(Debug, Clone, Default)]
pub struct UpdateCharacterOptions {
    pub display_name: Option<String>,
    /// `Some(None)` clears `in_game_name`; `Some(Some(s))` sets it; `None` leaves unchanged.
    pub in_game_name: Option<Option<String>>,
    /// `Some(None)` clears ascendancy; `Some(Some(s))` sets it; `None` leaves unchanged.
    pub ascendancy: Option<Option<String>>,
    pub league: Option<String>,
    pub current_level: Option<u8>,
    pub current_milestone: Option<String>,
    pub guardrail_profile: Option<String>,
    pub active_spec: Option<String>,
    pub tags: Option<Vec<String>>,
    /// `Some(None)` clears notes; `Some(Some(s))` sets them; `None` leaves unchanged.
    pub notes: Option<Option<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetResolutionSource {
    ExplicitInput,
    CharFlag,
    EnvVar,
    ActiveFile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedSpecTarget {
    pub input: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_milestone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character: Option<CharacterProfile>,
    pub source: TargetResolutionSource,
}

/// Validate a character slug with strict filename-safe rules: `[a-z0-9_-]+`, rejecting `.`, `..`,
/// path separators, whitespace, uppercase, and Windows reserved device names.
pub fn validate_slug(slug: &str) -> Result<String> {
    if slug.is_empty() {
        bail!("character slug must not be empty");
    }
    if slug.len() > 128 {
        bail!("character slug '{slug}' exceeds 128 characters");
    }
    if slug == "." || slug == ".." || slug.contains('/') || slug.contains('\\') {
        bail!("invalid character slug '{slug}': must be a single path-safe directory name");
    }
    if !slug
        .chars()
        .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '-'))
    {
        bail!(
            "invalid character slug '{slug}': must match [a-z0-9_-]+ (lowercase ASCII letters, digits, '-' or '_')"
        );
    }
    let stem = slug.split('.').next().unwrap_or(slug);
    let lower_stem = stem.to_ascii_lowercase();
    if WINDOWS_RESERVED_NAMES.contains(&lower_stem.as_str()) {
        bail!("invalid character slug '{slug}': '{stem}' is a Windows reserved filename");
    }
    Ok(slug.to_string())
}

/// Return `<workspace>/builds/<slug>` after validating `slug`.
pub fn character_dir(paths: &WorkspacePaths, slug: &str) -> Result<PathBuf> {
    let clean = validate_slug(slug)?;
    Ok(paths.builds_dir().join(clean))
}

/// Return `<workspace>/builds/<slug>/character.toml` after validating `slug`.
pub fn character_toml_path(paths: &WorkspacePaths, slug: &str) -> Result<PathBuf> {
    Ok(character_dir(paths, slug)?.join("character.toml"))
}

/// Return `<workspace>/builds/.active`.
pub fn active_character_file(paths: &WorkspacePaths) -> PathBuf {
    paths.builds_dir().join(".active")
}

/// Return the current UTC timestamp formatted as ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn current_utc_iso8601() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_unix_secs_utc(secs)
}

fn read_active_slug_raw(paths: &WorkspacePaths) -> Result<Option<String>> {
    let active_path = active_character_file(paths);
    if !active_path.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&active_path)
        .with_context(|| format!("failed to read {}", active_path.display()))?;
    let Some(trimmed) = non_empty_trimmed(Some(&raw)) else {
        return Ok(None);
    };
    let slug = validate_slug(trimmed).with_context(|| {
        format!(
            "invalid slug in {} (fix or remove {})",
            active_path.display(),
            active_path.display()
        )
    })?;
    Ok(Some(slug))
}

pub(crate) fn get_active_character_profile(
    paths: &WorkspacePaths,
) -> Result<Option<(String, CharacterProfile)>> {
    let Some(slug) = read_active_slug_raw(paths)? else {
        return Ok(None);
    };
    let profile_path = paths.builds_dir().join(&slug).join("character.toml");
    if !profile_path.is_file() {
        return Ok(None);
    }
    let profile = load_character(paths, &slug)?;
    if profile.archived {
        return Ok(None);
    }
    Ok(Some((slug, profile)))
}

/// Read the active character slug from `builds/.active`, if present and pointing to an existing
/// non-archived character.
pub fn get_active_character(paths: &WorkspacePaths) -> Result<Option<String>> {
    Ok(get_active_character_profile(paths)?.map(|(slug, _)| slug))
}

fn write_active_character_file(paths: &WorkspacePaths, clean_slug: &str) -> Result<()> {
    let builds_dir = paths.builds_dir();
    fs::create_dir_all(&builds_dir)
        .with_context(|| format!("failed to create {}", builds_dir.display()))?;
    let active_path = active_character_file(paths);
    fs::write(&active_path, format!("{clean_slug}\n"))
        .with_context(|| format!("failed to write {}", active_path.display()))?;
    Ok(())
}

/// Set the active character in `builds/.active` after verifying the character exists and is not
/// archived.
pub fn set_active_character(paths: &WorkspacePaths, slug: &str) -> Result<CharacterProfile> {
    let clean = validate_slug(slug)?;
    let profile = load_character(paths, &clean)?;
    if profile.archived {
        bail!(
            "cannot activate archived character '{clean}'; run 'poe2lab char archive {clean} --unarchive' first"
        );
    }
    write_active_character_file(paths, &clean)?;
    Ok(profile)
}

/// Resolve a character slug via precedence: explicit `char_override` > `POE2LAB_CHAR` >
/// `builds/.active`. Rejects archived characters.
pub fn resolve_character_slug(
    paths: &WorkspacePaths,
    char_override: Option<&str>,
) -> Result<(String, TargetResolutionSource, CharacterProfile)> {
    let (slug, source) = if let Some(explicit_char) = char_override {
        (
            validate_slug(explicit_char.trim())?,
            TargetResolutionSource::CharFlag,
        )
    } else if let Ok(env_val) = std::env::var(ACTIVE_CHARACTER_ENV)
        && !env_val.trim().is_empty()
    {
        (
            validate_slug(env_val.trim())?,
            TargetResolutionSource::EnvVar,
        )
    } else if let Some((active, profile)) = get_active_character_profile(paths)? {
        return Ok((active, TargetResolutionSource::ActiveFile, profile));
    } else {
        bail!(
            "no character specified and no active character is set (pass --char <slug>, set {ACTIVE_CHARACTER_ENV}, or run 'poe2lab char use <slug>')"
        );
    };

    let profile = load_character(paths, &slug)?;
    if profile.archived {
        bail!(
            "character '{slug}' is archived; run 'poe2lab char archive {slug} --unarchive' to reactivate it"
        );
    }
    Ok((slug, source, profile))
}

/// Resolve a build input from either an explicit spec/XML/share-code OR character workspace
/// (`--char` > `POE2LAB_CHAR` > `builds/.active`).
///
/// When `explicit_input` is `Some(...)` (and `char_override` is `None`), preserves 100% legacy
/// behavior even when `POE2LAB_CHAR` or `builds/.active` is set.
pub fn resolve_spec_target(
    paths: &WorkspacePaths,
    explicit_input: Option<&str>,
    char_override: Option<&str>,
) -> Result<ResolvedSpecTarget> {
    if explicit_input.is_some() && char_override.is_some() {
        bail!("cannot specify both an explicit build input and --char <slug>");
    }

    if let Some(raw_input) = explicit_input {
        return Ok(ResolvedSpecTarget {
            input: raw_input.to_string(),
            slug: None,
            default_milestone: None,
            default_profile: None,
            character: None,
            source: TargetResolutionSource::ExplicitInput,
        });
    }

    let (slug, source, profile) = if char_override.is_none()
        && std::env::var(ACTIVE_CHARACTER_ENV)
            .ok()
            .is_none_or(|v| v.trim().is_empty())
    {
        match get_active_character_profile(paths) {
            Ok(Some((slug, profile))) => (slug, TargetResolutionSource::ActiveFile, profile),
            _ => bail!(
                "no build input provided and no active character is set (pass a build input, --char <slug>, set {ACTIVE_CHARACTER_ENV}, or run 'poe2lab char use <slug>')"
            ),
        }
    } else {
        resolve_character_slug(paths, char_override)?
    };

    let spec_rel = validate_active_spec_relpath(&profile.active_spec)?;
    let spec_path = character_dir(paths, &slug)?.join(&spec_rel);
    if !spec_path.is_file() {
        bail!(
            "active spec '{}' for character '{slug}' does not exist at {}",
            profile.active_spec,
            spec_path.display()
        );
    }

    Ok(ResolvedSpecTarget {
        input: spec_path.display().to_string(),
        slug: Some(slug),
        default_milestone: Some(profile.current_milestone.clone()),
        default_profile: Some(profile.guardrail_profile.clone()),
        character: Some(profile),
        source,
    })
}

/// Create a new isolated character workspace under `builds/<slug>/`, bootstrapping a legal
/// minimal Lv1 `spec.toml` (or importing `--from <spec|xml|code>`).
pub fn create_character(
    paths: &WorkspacePaths,
    opts: CreateCharacterOptions,
) -> Result<CharacterProfile> {
    let slug = validate_slug(&opts.slug)?;
    let dir = character_dir(paths, &slug)?;
    if dir.exists() {
        bail!("character '{slug}' already exists at {}", dir.display());
    }

    let now = current_utc_iso8601();
    let display_name = non_empty_trimmed(opts.display_name.as_deref())
        .map_or_else(|| slug.clone(), ToOwned::to_owned);
    let league =
        non_empty_trimmed(opts.league.as_deref()).map_or_else(default_league, ToOwned::to_owned);
    let notes = non_empty_trimmed(opts.notes.as_deref()).map(ToOwned::to_owned);
    let tags = normalize_tags(&opts.tags);

    let (class_info, asc_info, level, milestone, guardrail_profile, spec) = if let Some(
        from_input,
    ) =
        opts.from.as_deref()
    {
        let loaded =
            load_buildspec_input(from_input, opts.current_milestone.as_deref(), Some(paths))
                .with_context(|| format!("failed to import initial build from '{from_input}'"))?;
        let mut spec = loaded.spec;
        let class_info = lookup_class(spec.character.class.trim()).ok_or_else(|| {
            anyhow::anyhow!(
                "imported build has unknown PoE 2 v1.0 class '{}' (supported: {})",
                spec.character.class,
                playable_class_names_csv()
            )
        })?;
        if let Some(explicit_class) = non_empty_trimmed(opts.class.as_deref()) {
            let requested_cls = resolve_playable_class(explicit_class)?;
            if requested_cls.name != class_info.name {
                bail!(
                    "--class '{}' conflicts with imported build class '{}'",
                    requested_cls.name,
                    class_info.name
                );
            }
        }
        let asc_raw = opts
            .ascendancy
            .as_deref()
            .or_else(|| non_empty_trimmed(Some(&spec.character.ascendancy)));
        let asc_info = resolve_ascendancy_for_class(class_info, asc_raw)?;
        let level = opts.current_level.unwrap_or(spec.character.level);
        validate_level(level)?;
        let milestone = validate_milestone_name(
            paths,
            non_empty_trimmed(opts.current_milestone.as_deref()).unwrap_or(&loaded.milestone),
        )?;
        let profile_raw = non_empty_trimmed(opts.guardrail_profile.as_deref())
            .or_else(|| non_empty_trimmed(Some(&spec.meta.profile)))
            .unwrap_or(DEFAULT_GUARDRAIL_PROFILE);
        let guardrail_profile = validate_guardrail_profile(paths, profile_raw)?;
        spec.meta.slug = slug.clone();
        spec.meta.milestone = milestone.clone();
        spec.meta.profile = guardrail_profile.clone();
        spec.character.class = class_info.name.to_string();
        spec.character.ascendancy =
            asc_info.map_or_else(String::new, |a| a.internal_id.to_string());
        spec.character.level = level;
        (
            class_info,
            asc_info,
            level,
            milestone,
            guardrail_profile,
            spec,
        )
    } else {
        let class_raw = non_empty_trimmed(opts.class.as_deref()).ok_or_else(|| {
                anyhow::anyhow!(
                    "--class is required when creating a character without --from (playable 1.0 classes: {})",
                    playable_class_names_csv()
                )
            })?;
        let class_info = resolve_playable_class(class_raw)?;
        let asc_info = resolve_ascendancy_for_class(class_info, opts.ascendancy.as_deref())?;
        let level = opts.current_level.unwrap_or(1);
        validate_level(level)?;
        let milestone = validate_milestone_name(
            paths,
            non_empty_trimmed(opts.current_milestone.as_deref()).unwrap_or("act1"),
        )?;
        let guardrail_profile = validate_guardrail_profile(
            paths,
            non_empty_trimmed(opts.guardrail_profile.as_deref())
                .unwrap_or(DEFAULT_GUARDRAIL_PROFILE),
        )?;
        let spec = BuildSpec {
            meta: MetaSpec {
                slug: slug.clone(),
                milestone: milestone.clone(),
                profile: guardrail_profile.clone(),
                core_mechanics: Vec::new(),
                author: Some("poe2lab".to_string()),
                description: Some(format!(
                    "Character workspace for {} ({})",
                    display_name, class_info.name
                )),
            },
            character: CharacterSpec {
                class: class_info.name.to_string(),
                ascendancy: asc_info.map_or_else(String::new, |a| a.internal_id.to_string()),
                level,
                main_socket_group: 1,
                weapon_set: 1,
            },
            tree: TreeSpec {
                nodes: vec![class_info.start_node_id],
                ..Default::default()
            },
            skills: Vec::new(),
            items: Vec::new(),
            runes: BTreeMap::new(),
            starter_gear: StarterGearSpec::default(),
            objective: ObjectiveSpec::default(),
            answers: Vec::new(),
            config: BTreeMap::new(),
            custom_modifier_blocks: Vec::new(),
            spectres: Vec::new(),
            beast_companions: Vec::new(),
            uptime_claims: Vec::new(),
        };
        (
            class_info,
            asc_info,
            level,
            milestone,
            guardrail_profile,
            spec,
        )
    };

    let profile = CharacterProfile {
        schema_version: CHARACTER_SCHEMA_VERSION,
        slug: slug.clone(),
        display_name,
        in_game_name: None,
        class: class_info.name.to_string(),
        ascendancy: asc_info.map(|a| a.internal_id.to_string()),
        league,
        current_level: level,
        current_milestone: milestone,
        guardrail_profile,
        active_spec: DEFAULT_ACTIVE_SPEC.to_string(),
        tags,
        notes,
        archived: false,
        created_at: now.clone(),
        updated_at: now,
    };

    fs::create_dir_all(&dir).with_context(|| format!("failed to create {}", dir.display()))?;
    let spec_path = dir.join(DEFAULT_ACTIVE_SPEC);
    let spec_toml = spec
        .to_toml_string()
        .context("failed to serialize bootstrap BuildSpec to TOML")?;
    if let Err(err) = fs::write(&spec_path, spec_toml) {
        let _ = fs::remove_dir_all(&dir);
        return Err(err).with_context(|| format!("failed to write {}", spec_path.display()));
    }

    if let Err(err) = save_character(paths, &profile) {
        let _ = fs::remove_dir_all(&dir);
        return Err(err);
    }

    if opts.activate || get_active_character_profile(paths)?.is_none() {
        write_active_character_file(paths, &slug)?;
    }

    Ok(profile)
}

/// Load `builds/<slug>/character.toml`.
pub fn load_character(paths: &WorkspacePaths, slug: &str) -> Result<CharacterProfile> {
    let clean = validate_slug(slug)?;
    let path = paths.builds_dir().join(&clean).join("character.toml");
    if !path.is_file() {
        bail!("character '{clean}' not found at {}", path.display());
    }
    let raw =
        fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
    let mut profile: CharacterProfile =
        toml::from_str(&raw).with_context(|| format!("failed to parse {}", path.display()))?;
    if profile.schema_version != CHARACTER_SCHEMA_VERSION {
        bail!(
            "unsupported character.toml schema_version {} in {} (expected {CHARACTER_SCHEMA_VERSION})",
            profile.schema_version,
            path.display()
        );
    }
    if profile.slug.trim().is_empty() {
        profile.slug = clean;
    } else if profile.slug != clean {
        bail!(
            "character slug mismatch in {}: expected '{clean}', got '{}'",
            path.display(),
            profile.slug
        );
    }
    profile.ascendancy = non_empty_trimmed(profile.ascendancy.as_deref()).map(ToOwned::to_owned);
    profile.in_game_name =
        non_empty_trimmed(profile.in_game_name.as_deref()).map(ToOwned::to_owned);
    Ok(profile)
}

/// Save `builds/<slug>/character.toml`.
pub fn save_character(paths: &WorkspacePaths, profile: &CharacterProfile) -> Result<()> {
    let clean = validate_slug(&profile.slug)?;
    let dir = character_dir(paths, &clean)?;
    fs::create_dir_all(&dir).with_context(|| format!("failed to create {}", dir.display()))?;
    let path = dir.join("character.toml");
    let toml_text = toml::to_string_pretty(profile)
        .with_context(|| format!("failed to serialize character '{clean}' to TOML"))?;
    fs::write(&path, toml_text).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

/// Update fields on an existing character workspace in `builds/<slug>/character.toml`.
pub fn update_character(
    paths: &WorkspacePaths,
    slug: &str,
    opts: UpdateCharacterOptions,
) -> Result<CharacterProfile> {
    let clean = validate_slug(slug)?;
    let profile = load_character(paths, &clean)?;
    update_character_loaded(paths, profile, opts)
}

pub(crate) fn update_character_loaded(
    paths: &WorkspacePaths,
    mut profile: CharacterProfile,
    opts: UpdateCharacterOptions,
) -> Result<CharacterProfile> {
    let clean = validate_slug(&profile.slug)?;
    let class_info = resolve_playable_class(&profile.class)?;

    if let Some(name) = opts.display_name {
        let trimmed = non_empty_trimmed(Some(&name))
            .ok_or_else(|| anyhow::anyhow!("display_name must not be empty"))?;
        profile.display_name = trimmed.to_string();
    }
    if let Some(ign_opt) = opts.in_game_name {
        profile.in_game_name = non_empty_trimmed(ign_opt.as_deref()).map(ToOwned::to_owned);
    }
    if let Some(asc_opt) = opts.ascendancy {
        profile.ascendancy = resolve_ascendancy_for_class(class_info, asc_opt.as_deref())?
            .map(|a| a.internal_id.to_string());
    }
    if let Some(league) = opts.league {
        let trimmed = non_empty_trimmed(Some(&league))
            .ok_or_else(|| anyhow::anyhow!("league must not be empty"))?;
        profile.league = trimmed.to_string();
    }
    if let Some(level) = opts.current_level {
        validate_level(level)?;
        profile.current_level = level;
    }
    if let Some(ms) = opts.current_milestone {
        profile.current_milestone = validate_milestone_name(paths, &ms)?;
    }
    if let Some(gp) = opts.guardrail_profile {
        profile.guardrail_profile = validate_guardrail_profile(paths, &gp)?;
    }
    if let Some(active_spec) = opts.active_spec {
        let rel = validate_active_spec_relpath(&active_spec)?;
        let candidate = character_dir(paths, &clean)?.join(&rel);
        if !candidate.is_file() {
            bail!(
                "cannot set active_spec to '{}' because {} does not exist",
                active_spec,
                candidate.display()
            );
        }
        profile.active_spec = rel;
    }
    if let Some(tags) = opts.tags {
        profile.tags = normalize_tags(&tags);
    }
    if let Some(notes_opt) = opts.notes {
        profile.notes = non_empty_trimmed(notes_opt.as_deref()).map(ToOwned::to_owned);
    }

    profile.updated_at = current_utc_iso8601();
    save_character(paths, &profile)?;
    Ok(profile)
}

/// Archive or unarchive a character workspace. Archiving the currently active character clears
/// `builds/.active` so subsequent commands do not silently use an archived character.
pub fn archive_character(
    paths: &WorkspacePaths,
    slug: &str,
    archived: bool,
) -> Result<CharacterProfile> {
    let clean = validate_slug(slug)?;
    let mut profile = load_character(paths, &clean)?;
    profile.archived = archived;
    profile.updated_at = current_utc_iso8601();
    save_character(paths, &profile)?;

    if archived {
        let active_path = active_character_file(paths);
        if active_path.is_file()
            && fs::read_to_string(&active_path)
                .ok()
                .is_some_and(|raw| raw.trim() == clean)
        {
            let _ = fs::remove_file(&active_path);
        }
    }

    Ok(profile)
}

/// List all character profiles under `builds/*/character.toml` along with the active slug,
/// reading each `character.toml` at most once.
pub fn list_characters_report(
    paths: &WorkspacePaths,
    include_archived: bool,
) -> Result<CharacterListReport> {
    let builds_dir = paths.builds_dir();
    if !builds_dir.is_dir() {
        return Ok(CharacterListReport {
            active_slug: None,
            characters: Vec::new(),
        });
    }
    let mut active = get_active_character_profile(paths)?;
    let active_slug = active.as_ref().map(|(s, _)| s.clone());

    let mut characters = Vec::new();
    for entry in fs::read_dir(&builds_dir)
        .with_context(|| format!("failed to read {}", builds_dir.display()))?
    {
        let path = entry?.path();
        let Some(name) = path.is_dir().then(|| path.file_name()?.to_str()).flatten() else {
            continue;
        };
        if name.starts_with('.')
            || validate_slug(name).is_err()
            || !path.join("character.toml").is_file()
        {
            continue;
        }
        let (profile, is_active) = if active.as_ref().is_some_and(|(s, _)| s == name) {
            (active.take().expect("active profile").1, true)
        } else {
            (load_character(paths, name)?, false)
        };
        if profile.archived && !include_archived {
            continue;
        }
        characters.push(summarize_profile(&path, profile, is_active));
    }

    characters.sort_by(|a, b| a.slug.cmp(&b.slug));
    Ok(CharacterListReport {
        active_slug,
        characters,
    })
}

/// List all character profiles under `builds/*/character.toml`, sorted deterministically by slug.
pub fn list_characters(
    paths: &WorkspacePaths,
    include_archived: bool,
) -> Result<Vec<CharacterSummary>> {
    Ok(list_characters_report(paths, include_archived)?.characters)
}

pub(crate) fn show_character_profile(
    paths: &WorkspacePaths,
    profile: CharacterProfile,
) -> Result<CharacterShowReport> {
    let is_active =
        !profile.archived && read_active_slug_raw(paths)?.as_deref() == Some(profile.slug.as_str());
    build_show_report(paths, profile, is_active)
}

fn count_character_history(dir: &Path) -> (usize, usize, usize) {
    (
        count_jsonl_records(&dir.join("snapshots").join("index.jsonl")),
        count_jsonl_records(&dir.join("deaths.jsonl")),
        count_jsonl_records(&dir.join("loot_evals.jsonl")),
    )
}

fn build_show_report(
    paths: &WorkspacePaths,
    profile: CharacterProfile,
    is_active: bool,
) -> Result<CharacterShowReport> {
    let dir = character_dir(paths, &profile.slug)?;
    let spec_path = dir.join(validate_active_spec_relpath(&profile.active_spec)?);
    let live_path = dir.join("live.toml");
    let (snapshot_count, death_count, loot_eval_count) = count_character_history(&dir);

    Ok(CharacterShowReport {
        active: is_active,
        character: profile,
        character_dir: dir.display().to_string(),
        spec_path: spec_path.display().to_string(),
        planned_spec_path: dir.join("spec.toml").display().to_string(),
        live_spec_path: live_path.is_file().then(|| live_path.display().to_string()),
        snapshot_count,
        death_count,
        loot_eval_count,
    })
}

/// Build a detailed [`CharacterShowReport`] for `slug` (or the resolved active character if `None`).
pub fn show_character(
    paths: &WorkspacePaths,
    slug_opt: Option<&str>,
) -> Result<CharacterShowReport> {
    let explicit_slug = match slug_opt {
        Some(s) => Some(validate_slug(s.trim())?),
        None => std::env::var(ACTIVE_CHARACTER_ENV)
            .ok()
            .and_then(|v| non_empty_trimmed(Some(&v)).map(ToOwned::to_owned))
            .map(|s| validate_slug(&s))
            .transpose()?,
    };

    if let Some(clean) = explicit_slug {
        let profile = load_character(paths, &clean)?;
        return show_character_profile(paths, profile);
    }

    let Some((_, profile)) = get_active_character_profile(paths)? else {
        bail!(
            "no character specified and no active character is set (pass a slug, set {ACTIVE_CHARACTER_ENV}, or run 'poe2lab char use <slug>')"
        );
    };
    build_show_report(paths, profile, true)
}

pub fn summarize_profile(
    char_dir: &Path,
    profile: CharacterProfile,
    active: bool,
) -> CharacterSummary {
    let (snapshot_count, death_count, loot_eval_count) = count_character_history(char_dir);
    CharacterSummary {
        slug: profile.slug,
        display_name: profile.display_name,
        in_game_name: profile.in_game_name,
        class: profile.class,
        ascendancy: profile.ascendancy,
        league: profile.league,
        current_level: profile.current_level,
        current_milestone: profile.current_milestone,
        guardrail_profile: profile.guardrail_profile,
        active_spec: profile.active_spec,
        tags: profile.tags,
        notes: profile.notes,
        archived: profile.archived,
        active,
        has_planned_spec: char_dir.join("spec.toml").is_file(),
        has_live_spec: char_dir.join("live.toml").is_file(),
        snapshot_count,
        death_count,
        loot_eval_count,
        created_at: profile.created_at,
        updated_at: profile.updated_at,
    }
}

#[path = "jsonl.rs"]
mod jsonl;
pub use super::matching::match_character_for_game_event;
pub use jsonl::count_jsonl_records;

pub fn resolve_playable_class(class_raw: &str) -> Result<&'static ClassInfo> {
    let trimmed = class_raw.trim();
    lookup_class(trimmed).ok_or_else(|| {
        anyhow::anyhow!(
            "unknown PoE 2 v1.0 class '{}' (playable classes: {})",
            trimmed,
            playable_class_names_csv()
        )
    })
}

pub fn resolve_ascendancy_for_class(
    class_info: &ClassInfo,
    asc_raw: Option<&str>,
) -> Result<Option<&'static AscendancyInfo>> {
    let Some(raw) = non_empty_trimmed(asc_raw).filter(|r| !r.eq_ignore_ascii_case("none")) else {
        return Ok(None);
    };
    let asc = lookup_ascendancy(raw)
        .or_else(|| {
            ASCENDANCIES_1_0
                .iter()
                .find(|a| a.internal_id.eq_ignore_ascii_case(raw))
        })
        .or_else(|| lookup_ascendancy_by_name(raw))
        .ok_or_else(|| {
            let valid: Vec<&str> = ASCENDANCIES_1_0
                .iter()
                .filter(|a| a.class_name == class_info.name)
                .map(|a| a.display_name)
                .collect();
            anyhow::anyhow!(
                "unknown PoE 2 v1.0 ascendancy '{raw}' for class '{}' (available: {})",
                class_info.name,
                valid.join(", ")
            )
        })?;
    if asc.class_name != class_info.name {
        bail!(
            "ascendancy '{}' ({}) belongs to class '{}', not '{}'",
            asc.display_name,
            asc.internal_id,
            asc.class_name,
            class_info.name
        );
    }
    Ok(Some(asc))
}

fn playable_class_names_csv() -> String {
    CLASSES_1_0
        .iter()
        .map(|c| c.name)
        .collect::<Vec<_>>()
        .join(", ")
}

fn validate_level(level: u8) -> Result<()> {
    if !(1..=100).contains(&level) {
        bail!("invalid level {level}: must be within 1..=100");
    }
    Ok(())
}

fn validate_milestone_name(paths: &WorkspacePaths, milestone: &str) -> Result<String> {
    let trimmed = milestone.trim();
    if trimmed.is_empty() {
        bail!("milestone must not be empty");
    }
    let ctx = MilestoneContext::resolve_for_workspace(trimmed, Some(paths))
        .with_context(|| format!("invalid milestone '{trimmed}'"))?;
    Ok(ctx.name)
}

fn validate_guardrail_profile(paths: &WorkspacePaths, profile: &str) -> Result<String> {
    let trimmed = profile.trim();
    if trimmed.is_empty() {
        bail!("guardrail profile must not be empty");
    }
    let profile_path = guardrails_profile_path(paths);
    if profile_path.is_file() {
        let file = GuardrailsFile::load_from_workspace(paths)?;
        file.get(trimmed)?;
        return Ok(trimmed.to_string());
    }
    if matches!(trimmed, "balanced" | "relaxed" | "active") {
        Ok(trimmed.to_string())
    } else {
        bail!("unknown guardrail profile '{trimmed}' (expected balanced, relaxed, or active)");
    }
}

pub fn validate_active_spec_relpath(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("active_spec must not be empty");
    }
    if trimmed.contains('\\') || trimmed.starts_with('/') {
        bail!(
            "invalid active_spec '{trimmed}': must be a relative path within the character folder"
        );
    }
    let mut parts = Vec::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) if !seg.is_empty() => {
                parts.push(seg.to_string_lossy().into_owned())
            }
            _ => bail!("invalid active_spec '{trimmed}': must not contain '.' or '..' traversal"),
        }
    }
    if parts.is_empty() {
        bail!("invalid active_spec '{trimmed}'");
    }
    Ok(parts.join("/"))
}

fn normalize_tags(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for tag in raw {
        let trimmed = tag.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn non_empty_trimmed(opt: Option<&str>) -> Option<&str> {
    opt.map(str::trim).filter(|s| !s.is_empty())
}

fn default_league() -> String {
    DEFAULT_LEAGUE.to_string()
}

fn default_level_one() -> u8 {
    1
}

fn default_milestone_act1() -> String {
    "act1".to_string()
}

fn default_guardrail_profile() -> String {
    DEFAULT_GUARDRAIL_PROFILE.to_string()
}

fn default_active_spec() -> String {
    DEFAULT_ACTIVE_SPEC.to_string()
}
