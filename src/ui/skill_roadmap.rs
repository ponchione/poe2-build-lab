use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::buildspec::{BuildSpec, BuildSpecOverride, SkillGroup};
use crate::db::IndexDb;
use crate::export::resolve_milestones_to_stage;
use crate::guardrails::{MilestoneProfile, MilestonesFile, canonical_milestone_rank};

use super::api::LoadedGameResources;
use super::skill_roadmap_acts::build_roadmap_acts;
use super::skill_roadmap_meta::{
    GemMeta, LiveSkillIndex, ResolvedGroup, build_current_group_lookup, build_group_options,
    build_live_index, lookup_gem_meta, pick_primary_active_gem, resolve_group,
};

pub use super::skill_roadmap_meta::{
    SkillRoadmapAct, SkillRoadmapGroupOption, SkillRoadmapRankEntry, SkillRoadmapStep,
    SkillRoadmapView,
};

/// Build the milestone-by-milestone Skill Gem Roadmap for the workbench UI.
pub fn build_skill_roadmap_sync(
    char_dir: &Path,
    loaded_spec: &BuildSpec,
    effective_milestone: &str,
    current_level: u8,
    res: &LoadedGameResources,
) -> Result<SkillRoadmapView> {
    let planned_path = char_dir.join("spec.toml");
    let base_spec = if planned_path.is_file() {
        BuildSpec::from_file(&planned_path).unwrap_or_else(|_| loaded_spec.clone())
    } else {
        loaded_spec.clone()
    };

    let live_path = char_dir.join("live.toml");
    let live_spec = live_path
        .is_file()
        .then(|| BuildSpec::from_file(&live_path).ok())
        .flatten();
    let has_live_spec = live_spec.is_some();

    let base_target = normalize_milestone(&base_spec.meta.milestone, &res.milestones);
    let current_ms = normalize_milestone(effective_milestone, &res.milestones);
    let stage_target =
        if canonical_milestone_rank(&current_ms) > canonical_milestone_rank(&base_target) {
            current_ms.as_str()
        } else {
            base_target.as_str()
        };
    let milestone_names = resolve_milestones_to_stage(&res.milestones, stage_target, None)?;

    let db = res.db_pool.checkout()?;
    let mut meta_cache: HashMap<String, GemMeta> = HashMap::new();
    let live_index = live_spec
        .as_ref()
        .map(|s| build_live_index(s, &db, &mut meta_cache));
    let current_lookup = build_current_group_lookup(loaded_spec, &db, &mut meta_cache);
    let group_options = build_group_options(loaded_spec, &db, &mut meta_cache);

    let mut stage_groups: Vec<(String, &MilestoneProfile, Vec<ResolvedGroup>)> =
        Vec::with_capacity(milestone_names.len());
    for ms_name in &milestone_names {
        let ms_prof = res.milestones.get(ms_name)?;
        let raw_skills = resolve_milestone_raw_skills(
            &planned_path,
            &base_spec,
            &base_target,
            ms_name,
            ms_prof,
            &db,
            &mut meta_cache,
        );
        let resolved: Vec<ResolvedGroup> = raw_skills
            .iter()
            .filter(|g| g.enabled)
            .filter_map(|g| resolve_group(g, &current_lookup, &db, &mut meta_cache))
            .collect();
        stage_groups.push((ms_name.clone(), ms_prof, resolved));
    }

    let final_groups = stage_groups
        .last()
        .map(|(_, _, g)| g.as_slice())
        .unwrap_or(&[]);
    let rank_order = build_rank_order(
        final_groups,
        &stage_groups,
        base_spec.character.main_socket_group as usize,
        res.milestones.get(stage_target)?.max_gem_level,
        live_index.as_ref(),
    );
    let jeweller_order = build_jeweller_order(&rank_order, final_groups);
    let quality_order = build_quality_order(&rank_order, final_groups);
    let acts = build_roadmap_acts(&stage_groups, &current_ms, &rank_order, live_index.as_ref());

    Ok(SkillRoadmapView {
        current_milestone: current_ms,
        current_level,
        has_live_spec,
        rank_order,
        jeweller_order,
        quality_order,
        group_options,
        acts,
    })
}

fn normalize_milestone(raw: &str, milestones: &MilestonesFile) -> String {
    let trimmed = raw.trim();
    if !trimmed.is_empty() && milestones.milestones.contains_key(trimmed) {
        trimmed.to_string()
    } else {
        milestones.default_milestone.clone()
    }
}

fn find_sibling_override_path(planned_path: &Path, milestone: &str) -> Option<PathBuf> {
    let parent = planned_path.parent()?;
    ["toml", "json"]
        .into_iter()
        .map(|ext| parent.join(format!("spec.{milestone}.{ext}")))
        .find(|p| p.is_file())
}

fn resolve_milestone_raw_skills(
    planned_path: &Path,
    base_spec: &BuildSpec,
    base_target: &str,
    ms_name: &str,
    ms_prof: &MilestoneProfile,
    db: &IndexDb,
    meta_cache: &mut HashMap<String, GemMeta>,
) -> Vec<SkillGroup> {
    if let Some(ov_path) = find_sibling_override_path(planned_path, ms_name)
        && let Ok(ov) = BuildSpecOverride::from_file(&ov_path)
        && let Some(skills) = ov.skills
    {
        return skills;
    }
    if ms_name == base_target {
        return base_spec.skills.clone();
    }

    let max_gem = ms_prof.max_gem_level.max(1);
    let max_sup = ms_prof.max_support_gems as usize;
    let mut staged = Vec::new();
    for group in &base_spec.skills {
        if !group.enabled {
            continue;
        }
        let Some(active) = pick_primary_active_gem(group, db, meta_cache) else {
            continue;
        };
        let active_meta = lookup_gem_meta(active, db, meta_cache);
        if active_meta.tier > 0 && active_meta.tier > max_gem {
            continue;
        }
        let mut cloned = group.clone();
        let mut kept_sups = 0usize;
        let mut filtered = Vec::with_capacity(cloned.gems.len());
        for mut gem in cloned.gems.drain(..) {
            if !gem.enabled {
                continue;
            }
            let gm = lookup_gem_meta(&gem, db, meta_cache);
            if gm.is_support {
                if kept_sups >= max_sup {
                    continue;
                }
                kept_sups += 1;
            } else {
                gem.level = gem.level.min(max_gem);
            }
            filtered.push(gem);
        }
        cloned.gems = filtered;
        if !cloned.gems.is_empty() {
            staged.push(cloned);
        }
    }
    staged
}

fn rank_tier_and_note(
    group: &ResolvedGroup,
    is_main_group: bool,
    target_max_gem: u32,
) -> (u8, bool, String) {
    let role_base = group
        .role
        .split(':')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if target_max_gem >= 10 && group.active_level <= 5 && !group.full_dps {
        return (5, true, format!("Park @ L{}", group.active_level));
    }
    if group.full_dps
        && matches!(
            role_base.as_str(),
            "clear_primary" | "clear" | "clear_secondary"
        )
    {
        return (0, false, "Always max first".to_string());
    }
    if group.full_dps || is_main_group {
        return (1, false, "Max next".to_string());
    }
    if matches!(role_base.as_str(), "movement" | "travel" | "utility") {
        return (5, true, format!("Park @ L{}", group.active_level.min(5)));
    }
    if group.is_spirit {
        return (3, false, "Spare Spirit gems".to_string());
    }
    if matches!(
        role_base.as_str(),
        "curse" | "mark" | "debuff" | "warcry" | "maintenance_buff" | "buff"
    ) {
        return (4, false, "Watch attr/mana".to_string());
    }
    (2, false, "Keep near cap".to_string())
}

fn build_rank_order(
    final_groups: &[ResolvedGroup],
    stage_groups: &[(String, &MilestoneProfile, Vec<ResolvedGroup>)],
    main_socket_group: usize,
    target_max_gem: u32,
    live_index: Option<&LiveSkillIndex>,
) -> Vec<SkillRoadmapRankEntry> {
    let mut seen = BTreeSet::new();
    let mut ordered: Vec<(u8, usize, SkillRoadmapRankEntry)> = Vec::new();
    let mut seq = 0usize;

    let mut push_group = |g: &ResolvedGroup, is_final: bool| {
        if !seen.insert(g.active_key.clone()) {
            return;
        }
        let is_main = g.group_index == Some(main_socket_group);
        let (tier, park, note) = if is_final {
            rank_tier_and_note(g, is_main, target_max_gem)
        } else {
            (5, true, format!("Park @ L{}", g.active_level))
        };
        let live_level = live_index.and_then(|li| li.active_levels.get(&g.active_key).copied());
        ordered.push((
            tier,
            seq,
            SkillRoadmapRankEntry {
                name: g.active_name.clone(),
                gem_id: g.active_key.clone(),
                attr: g.active_attr.clone(),
                is_spirit: g.is_spirit,
                park,
                note,
                target_level: g.active_level,
                live_level,
                group_index: g.group_index,
            },
        ));
        seq += 1;
    };

    for g in final_groups {
        push_group(g, true);
    }
    for (_, _, groups) in stage_groups {
        for g in groups {
            push_group(g, false);
        }
    }

    ordered.sort_by_key(|(tier, idx, _)| (*tier, *idx));
    ordered.into_iter().map(|(_, _, entry)| entry).collect()
}

fn build_jeweller_order(
    rank_order: &[SkillRoadmapRankEntry],
    final_groups: &[ResolvedGroup],
) -> Vec<String> {
    let sup_counts: HashMap<&str, usize> = final_groups
        .iter()
        .map(|g| (g.active_key.as_str(), g.supports.len()))
        .collect();
    let mut out = Vec::new();
    for (min_sups, label) in [(3usize, "3L"), (4usize, "4L"), (5usize, "5L")] {
        for entry in rank_order {
            if !entry.park
                && sup_counts.get(entry.gem_id.as_str()).copied().unwrap_or(0) >= min_sups
            {
                out.push(format!("{} {label}", entry.name));
            }
        }
    }
    out
}

fn build_quality_order(
    rank_order: &[SkillRoadmapRankEntry],
    final_groups: &[ResolvedGroup],
) -> Vec<String> {
    let has_explicit_q = final_groups.iter().any(|g| g.active_quality > 0);
    let qual_map: HashMap<&str, u32> = final_groups
        .iter()
        .map(|g| (g.active_key.as_str(), g.active_quality))
        .collect();
    let mut out = Vec::new();
    for entry in rank_order {
        if entry.park {
            continue;
        }
        let q = qual_map.get(entry.gem_id.as_str()).copied().unwrap_or(0);
        if !has_explicit_q || q > 0 {
            out.push(entry.name.clone());
        }
        if out.len() >= 4 {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    use crate::config::WorkspacePaths;

    #[test]
    fn skill_roadmap_resolves_db_names_milestone_swaps_and_live_progress() {
        let paths = WorkspacePaths::discover(None).expect("discover workspace");
        let res = LoadedGameResources::load(&paths).expect("load game resources");
        let dir = TempDir::new().expect("tempdir");

        let endgame_toml = r#"
[meta]
slug = "poison-ranger"
milestone = "endgame"

[character]
class = "Ranger"
ascendancy = "Ranger3"
level = 92
main_socket_group = 1

[[skills]]
role = "clear_primary"
sets = [1]
full_dps = true
gems = [
  { id = "Metadata/Items/Gems/SkillGemPoisonburstArrow", level = 20, quality = 20 },
  { id = "Metadata/Items/Gems/SupportGemMartialTempo" },
  { id = "Metadata/Items/Gems/SupportGemBurstingPlague" },
  { id = "Metadata/Items/Gems/SupportGemEscalatingPoison" },
]

[[skills]]
role = "aura"
sets = [1]
gems = [
  { id = "Metadata/Items/Gems/SkillGemAttrition", level = 20 },
]
"#;
        let act1_override = r#"
[[skills]]
role = "clear_primary"
sets = [1]
full_dps = true
gems = [
  { id = "Metadata/Items/Gems/SkillGemPoisonburstArrow", level = 5 },
  { id = "Metadata/Items/Gems/SupportGemMartialTempo" },
  { id = "Metadata/Items/Gems/SupportGemFireInfusion" },
]

[[skills]]
role = "aura"
sets = [1]
gems = [
  { id = "Metadata/Items/Gems/SkillGemAttrition", level = 4 },
]
"#;
        let live_toml = format!("[character]\nclass = \"Ranger\"\nlevel = 15\n{act1_override}");
        fs::write(dir.path().join("spec.toml"), endgame_toml).unwrap();
        fs::write(dir.path().join("spec.act1.toml"), act1_override).unwrap();
        fs::write(dir.path().join("live.toml"), live_toml).unwrap();

        let loaded = BuildSpec::from_toml_str(endgame_toml).unwrap();
        let view =
            build_skill_roadmap_sync(dir.path(), &loaded, "act1", 15, &res).expect("build roadmap");

        assert!(view.has_live_spec);
        assert_eq!(view.current_milestone, "act1");
        assert_eq!(view.rank_order[0].name, "Poisonburst Arrow");
        assert_eq!(view.rank_order[1].name, "Attrition");
        assert_eq!(view.jeweller_order, vec!["Poisonburst Arrow 3L"]);

        let act1 = view
            .acts
            .iter()
            .find(|a| a.milestone == "act1")
            .expect("act1");
        assert!(act1.is_current);
        let pba_step = act1
            .steps
            .iter()
            .find(|s| s.main == "Poisonburst Arrow")
            .unwrap();
        assert!(pba_step.live_done);
        assert!(
            pba_step.detail.contains("Rapid Attacks I"),
            "detail={}",
            pba_step.detail
        );
        assert!(
            pba_step.detail.contains("Fire Attunement"),
            "detail={}",
            pba_step.detail
        );

        let swap_step = view
            .acts
            .iter()
            .flat_map(|a| a.steps.iter())
            .find(|s| s.kind == "Swap" && s.main.contains("Fire Attunement"))
            .expect("support swap step");
        assert!(!swap_step.live_done);
        assert!(swap_step.main.contains("Bursting Plague"));

        let link3_step = view
            .acts
            .iter()
            .flat_map(|a| a.steps.iter())
            .find(|s| s.kind == "3-Link")
            .expect("3-link step");
        assert!(link3_step.meta.contains("Lesser Jeweller"));
        assert!(!link3_step.live_done);
    }
}
