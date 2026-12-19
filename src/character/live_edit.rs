use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::buildspec::{
    BuildSpec, CharacterSpec, MetaSpec, TreeSpec, lookup_ascendancy, lookup_ascendancy_by_name,
};
use crate::config::WorkspacePaths;
use crate::guardrails::{MilestoneProfile, derive_milestone_tree_only};
use crate::tree::{PassiveGraph, validate_tree_inferred};

use super::live::LIVE_SPEC;
use super::store::{
    CharacterProfile, character_dir, resolve_ascendancy_for_class, resolve_playable_class,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveInitMode {
    #[default]
    Fresh,
    FromPlanned,
}

pub fn live_spec_file_path(paths: &WorkspacePaths, slug: &str) -> Result<PathBuf> {
    Ok(character_dir(paths, slug)?.join(LIVE_SPEC))
}

pub fn load_live_spec(paths: &WorkspacePaths, slug: &str) -> Result<Option<BuildSpec>> {
    let path = live_spec_file_path(paths, slug)?;
    if !path.is_file() {
        return Ok(None);
    }
    let spec = BuildSpec::from_file(&path)
        .with_context(|| format!("failed to parse live spec {}", path.display()))?;
    Ok(Some(spec))
}

pub fn write_live_spec_atomic(
    paths: &WorkspacePaths,
    slug: &str,
    spec: &BuildSpec,
) -> Result<PathBuf> {
    let path = live_spec_file_path(paths, slug)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let toml_text = spec
        .to_toml_string()
        .context("failed to serialize live BuildSpec to TOML")?;
    let tmp = path.with_extension(format!("toml.tmp.{}", std::process::id()));
    fs::write(&tmp, &toml_text)
        .with_context(|| format!("failed to write temporary file {}", tmp.display()))?;
    if let Err(err) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(err)
            .with_context(|| format!("failed to atomically replace {}", path.display()));
    }
    Ok(path)
}

pub fn detect_ascendancy_internal_id(class_name: &str, event_class_raw: &str) -> Option<String> {
    let trimmed = event_class_raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(class_name.trim()) {
        return None;
    }
    let info = lookup_ascendancy(trimmed).or_else(|| lookup_ascendancy_by_name(trimmed))?;
    if info.class_name.eq_ignore_ascii_case(class_name.trim()) {
        Some(info.internal_id.to_string())
    } else {
        None
    }
}

pub fn sync_live_spec_profile_fields(
    paths: &WorkspacePaths,
    slug: &str,
    level: Option<u8>,
    ascendancy: Option<Option<&str>>,
    milestone: Option<&str>,
) -> Result<bool> {
    let Some(mut spec) = load_live_spec(paths, slug)? else {
        return Ok(false);
    };
    let mut changed = false;
    if let Some(lvl) = level
        && (1..=100).contains(&lvl)
        && spec.character.level != lvl
    {
        spec.character.level = lvl;
        changed = true;
    }
    if let Some(asc_opt) = ascendancy {
        let next_asc = match asc_opt.map(str::trim).filter(|s| !s.is_empty()) {
            None => String::new(),
            Some(raw) => {
                if let Ok(cls) = resolve_playable_class(&spec.character.class)
                    && let Ok(Some(info)) = resolve_ascendancy_for_class(cls, Some(raw))
                {
                    info.internal_id.to_string()
                } else {
                    raw.to_string()
                }
            }
        };
        if spec.character.ascendancy != next_asc {
            spec.character.ascendancy = next_asc;
            changed = true;
        }
    }
    if let Some(ms) = milestone.map(str::trim).filter(|s| !s.is_empty())
        && spec.meta.milestone != ms
    {
        spec.meta.milestone = ms.to_string();
        changed = true;
    }
    if changed {
        write_live_spec_atomic(paths, slug, &spec)?;
    }
    Ok(changed)
}

pub fn build_fresh_live_spec(
    profile: &CharacterProfile,
    planned_spec: Option<&BuildSpec>,
    milestone: &str,
) -> Result<BuildSpec> {
    let class_info = resolve_playable_class(&profile.class)?;
    let asc_info = resolve_ascendancy_for_class(class_info, profile.ascendancy.as_deref())?;
    let level = profile.current_level.clamp(1, 100);
    let mut meta = planned_spec
        .map(|s| s.meta.clone())
        .unwrap_or_else(|| MetaSpec {
            slug: profile.slug.clone(),
            ..Default::default()
        });
    meta.slug = profile.slug.clone();
    meta.milestone = milestone.to_string();
    meta.profile = profile.guardrail_profile.clone();

    Ok(BuildSpec {
        meta,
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
        runes: Default::default(),
        starter_gear: planned_spec
            .map(|s| s.starter_gear.clone())
            .unwrap_or_default(),
        objective: planned_spec
            .map(|s| s.objective.clone())
            .unwrap_or_default(),
        answers: Vec::new(),
        config: Default::default(),
        custom_modifier_blocks: Vec::new(),
        spectres: Vec::new(),
        beast_companions: Vec::new(),
        uptime_claims: Vec::new(),
    })
}

pub fn build_from_planned_live_spec(
    profile: &CharacterProfile,
    planned_milestone_spec: &BuildSpec,
    ms_profile: &MilestoneProfile,
    graph: &PassiveGraph,
) -> Result<BuildSpec> {
    let mut spec = planned_milestone_spec.clone();
    let level = profile.current_level.clamp(1, 100);
    spec.meta.slug = profile.slug.clone();
    spec.meta.milestone = ms_profile.name.clone();
    spec.meta.profile = profile.guardrail_profile.clone();
    spec.character.level = level;

    if let Ok(class_info) = resolve_playable_class(&profile.class)
        && let Ok(asc_opt) = resolve_ascendancy_for_class(class_info, profile.ascendancy.as_deref())
    {
        spec.character.ascendancy = asc_opt.map_or_else(String::new, |a| a.internal_id.to_string());
    }

    let ms_ctx = ms_profile.to_milestone_context();
    let (_, validation) = validate_tree_inferred(graph, &spec, &ms_ctx, false);
    if !validation.legal {
        let mut clamped = ms_profile.clone();
        clamped.level = level;
        if level < ms_profile.level && level < 22 {
            clamped.ascendancy_points = 0;
        }
        if spec.character.ascendancy.is_empty() {
            clamped.ascendancy_points = 0;
        }
        let derived = derive_milestone_tree_only(&spec, None, &clamped, graph, false, 0)?;
        spec.tree = derived.spec.tree;
        let (_, recheck) = validate_tree_inferred(graph, &spec, &ms_ctx, false);
        if !recheck.legal && clamped.quest_weapon_set_points > 0 {
            clamped.quest_weapon_set_points = 0;
            clamped.ascendancy_points = 0;
            let derived2 = derive_milestone_tree_only(&spec, None, &clamped, graph, false, 0)?;
            spec.tree = derived2.spec.tree;
        }
    }
    Ok(spec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buildspec::{ConfigValue, load_buildspec_input};
    use crate::character::{CreateCharacterOptions, create_character};
    use std::path::Path;

    #[test]
    fn live_spec_ignores_sibling_act_override_and_preserves_quest_config() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let workspace = WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
            .expect("workspace");
        let profiles_src = workspace.root.join("profiles");
        let profiles_dst = root.join("profiles");
        fs::create_dir_all(&profiles_dst).expect("mkdir profiles");
        for entry in fs::read_dir(&profiles_src).expect("read profiles") {
            let entry = entry.expect("dir entry");
            if entry.path().is_file() {
                fs::copy(entry.path(), profiles_dst.join(entry.file_name())).expect("copy profile");
            }
        }
        let temp_paths = WorkspacePaths { root: root.clone() };

        let profile = create_character(
            &temp_paths,
            CreateCharacterOptions {
                slug: "live-iso".to_string(),
                display_name: Some("Live Isolation".to_string()),
                class: Some("Ranger".to_string()),
                ascendancy: None,
                league: None,
                current_level: Some(9),
                current_milestone: Some("act1".to_string()),
                guardrail_profile: Some("balanced".to_string()),
                from: None,
                tags: Vec::new(),
                notes: None,
                activate: true,
            },
        )
        .expect("create char");

        let char_dir = character_dir(&temp_paths, &profile.slug).expect("char dir");
        fs::write(char_dir.join("spec.act1.toml"), "[character]\nlevel = 16\n")
            .expect("write spec.act1.toml");

        let mut live_spec = build_fresh_live_spec(&profile, None, "act1").expect("fresh live");
        live_spec
            .config
            .insert("resistancePenalty".to_string(), ConfigValue::Int(-60));
        live_spec.config.insert(
            "enemyIsBoss".to_string(),
            ConfigValue::String("Pinnacle".to_string()),
        );
        live_spec.config.insert(
            "conditionKilledKingInTheMists".to_string(),
            ConfigValue::Bool(true),
        );
        let live_path = write_live_spec_atomic(&temp_paths, &profile.slug, &live_spec)
            .expect("write live.toml");

        let loaded = load_buildspec_input(
            &live_path.display().to_string(),
            Some("act1"),
            Some(&temp_paths),
        )
        .expect("load live.toml");
        assert_eq!(loaded.spec.character.level, 9);
        assert!(!loaded.spec.config.contains_key("resistancePenalty"));
        assert!(!loaded.spec.config.contains_key("enemyIsBoss"));
        assert_eq!(
            loaded.spec.config.get("conditionKilledKingInTheMists"),
            Some(&ConfigValue::Bool(true))
        );

        assert_eq!(
            detect_ascendancy_internal_id("Ranger", "Deadeye").as_deref(),
            Some("Ranger1")
        );
        assert_eq!(detect_ascendancy_internal_id("Ranger", "Ranger"), None);

        let changed = sync_live_spec_profile_fields(
            &temp_paths,
            &profile.slug,
            Some(12),
            Some(Some("Deadeye")),
            Some("act1"),
        )
        .expect("sync live fields");
        assert!(changed);
        let reloaded = load_live_spec(&temp_paths, &profile.slug)
            .expect("reload")
            .expect("exists");
        assert_eq!(reloaded.character.level, 12);
        assert_eq!(reloaded.character.ascendancy, "Ranger1");
    }
}
