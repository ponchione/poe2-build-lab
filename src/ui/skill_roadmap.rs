use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use anyhow::Result;

use crate::buildspec::{BuildSpec, GemSpec};
use crate::export::resolve_milestones_to_stage;
use crate::guardrails::{MilestoneProfile, MilestonesFile, canonical_milestone_rank};
use crate::pob::PobSupervisor;

use super::api::LoadedGameResources;
use super::skill_roadmap_acts::build_roadmap_acts;
use super::skill_roadmap_loadout::build_loadouts;
use super::skill_roadmap_meta::{
    GemMeta, LiveSkillIndex, ResolvedGroup, build_live_index, canonical_gem_key, lookup_gem_meta,
    pick_primary_active_gem, resolve_group,
};
use super::skill_roadmap_options::build_optional_acts;
use super::skill_roadmap_stage::{
    StageCtx, build_active_groups, build_current_group_lookup, resolve_milestone_skills,
};

pub use super::skill_roadmap_loadout::{
    SkillRoadmapGemRef, SkillRoadmapLoadout, SkillRoadmapLoadoutSkill, SkillRoadmapLoadoutSupport,
    SkillRoadmapNextChange,
};
pub use super::skill_roadmap_meta::{
    SkillRoadmapAct, SkillRoadmapOption, SkillRoadmapOptionalAct, SkillRoadmapRankEntry,
    SkillRoadmapStep, SkillRoadmapView,
};
pub use super::skill_roadmap_options::BuildOptionContext;
pub use super::skill_roadmap_stage::{SkillRoadmapActiveGroup, SkillRoadmapActiveSupport};

/// Build the milestone-by-milestone Skill Gem Roadmap for the workbench UI.
///
/// Without `sup`, or when PoB2 rejects a stage, its Spirit gems are listed without a budget check.
pub fn build_skill_roadmap_sync(
    char_dir: &Path,
    loaded_spec: &BuildSpec,
    effective_milestone: &str,
    current_level: u8,
    res: &LoadedGameResources,
    option_ctx: Option<&BuildOptionContext>,
    mut sup: Option<&mut PobSupervisor>,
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
    let active_groups = build_active_groups(loaded_spec, &db, &mut meta_cache);

    let mut stage_groups: Vec<(String, &MilestoneProfile, Vec<ResolvedGroup>)> =
        Vec::with_capacity(milestone_names.len());
    let mut prev_supports: HashMap<String, Vec<GemSpec>> = HashMap::new();
    let stage_ctx = StageCtx {
        planned_path: planned_path.is_file().then_some(planned_path.as_path()),
        base_spec: &base_spec,
        res,
        db: &db,
    };
    for (stage_index, ms_name) in milestone_names.iter().enumerate() {
        let ms_prof = res.milestones.get(ms_name)?;
        let raw_skills = resolve_milestone_skills(
            &stage_ctx,
            stage_index,
            ms_prof,
            &prev_supports,
            sup.as_deref_mut(),
            &mut meta_cache,
        )?;
        prev_supports.clear();
        for grp in &raw_skills {
            if !grp.enabled {
                continue;
            }
            if let Some(active) = pick_primary_active_gem(grp, &db, &mut meta_cache) {
                let key = canonical_gem_key(active, &db, &mut meta_cache);
                let sups: Vec<GemSpec> = grp
                    .gems
                    .iter()
                    .filter(|g| {
                        g.enabled
                            && !std::ptr::eq(*g, active)
                            && lookup_gem_meta(g, &db, &mut meta_cache).is_support
                    })
                    .cloned()
                    .collect();
                prev_supports.insert(key, sups);
            }
        }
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
    let (acts, swaps) =
        build_roadmap_acts(&stage_groups, &current_ms, &rank_order, live_index.as_ref());
    let loadouts = build_loadouts(&stage_groups, &rank_order, &swaps, live_index.as_ref());
    let optional_acts = build_optional_acts(
        &base_spec,
        loaded_spec,
        &stage_groups,
        &current_ms,
        live_index.as_ref(),
        option_ctx,
        &db,
    );

    Ok(SkillRoadmapView {
        current_milestone: current_ms,
        current_level,
        has_live_spec,
        rank_order,
        jeweller_order,
        quality_order,
        active_groups,
        loadouts,
        acts,
        optional_acts,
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

fn rank_tier_and_note(
    group: &ResolvedGroup,
    is_main_group: bool,
    target_max_gem: u32,
) -> (u8, bool, String) {
    if group.is_default_attack() {
        return (5, true, "Levels with you".to_string());
    }
    let role = group.role.to_ascii_lowercase();
    let role_base = role.split(':').next().unwrap_or("").trim();
    if target_max_gem >= 10 && group.active_level <= 5 && !group.full_dps {
        return (5, true, format!("Park @ L{}", group.active_level));
    }
    if group.full_dps && matches!(role_base, "clear_primary" | "clear" | "clear_secondary") {
        return (0, false, "Always max first".to_string());
    }
    if group.full_dps || is_main_group {
        return (1, false, "Max next".to_string());
    }
    if matches!(role_base, "movement" | "travel" | "utility") {
        return (5, true, format!("Park @ L{}", group.active_level.min(5)));
    }
    if group.is_spirit {
        return (3, false, "Spare Spirit gems".to_string());
    }
    if matches!(
        role_base,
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
    fn skill_roadmap_gates_support_tiers_preserves_same_family_and_checks_live_tier() {
        let paths = WorkspacePaths::discover(None).expect("discover workspace");
        let res = LoadedGameResources::load(&paths).expect("load game resources");
        let dir = TempDir::new().expect("tempdir");

        let act6_toml = r#"
[meta]
slug = "poison-ranger"
milestone = "act6"

[character]
class = "Ranger"
ascendancy = "Ranger1"
level = 62
main_socket_group = 1

[[skills]]
role = "clear_primary"
sets = [1]
full_dps = true
gems = [
  { id = "Metadata/Items/Gem/SkillGemPoisonBurstArrow", level = 14 },
  { id = "Metadata/Items/Gem/SupportGemHeft" },
  { id = "Metadata/Items/Gems/SupportGemLongshotTwo" },
  { id = "Metadata/Items/Gems/SupportGemMartialTempoTwo" },
]

[[skills]]
role = "aura_reservation"
sets = [1]
gems = [
  { id = "Metadata/Items/Gem/SkillGemAttrition", level = 14 },
]
"#;
        let act1_override = r#"
[[skills]]
role = "clear_primary"
sets = [1]
full_dps = true
gems = [
  { id = "Metadata/Items/Gem/SkillGemPoisonBurstArrow", level = 5 },
  { id = "Metadata/Items/Gems/SupportGemFireInfusion" },
  { id = "Metadata/Items/Gems/SupportGemMartialTempo" },
]

[[skills]]
role = "aura_reservation"
sets = [1]
gems = [
  { id = "Metadata/Items/Gem/SkillGemAttrition", level = 4 },
]
"#;
        let live_toml = format!("[character]\nclass = \"Ranger\"\nlevel = 15\n{act1_override}");
        fs::write(dir.path().join("spec.toml"), act6_toml).unwrap();
        fs::write(dir.path().join("spec.act1.toml"), act1_override).unwrap();
        fs::write(dir.path().join("live.toml"), live_toml).unwrap();

        let act1_loaded = BuildSpec::from_toml_str(&format!(
            "[character]\nclass = \"Ranger\"\nlevel = 16\n{act1_override}"
        ))
        .unwrap();
        let view = build_skill_roadmap_sync(dir.path(), &act1_loaded, "act1", 15, &res, None, None)
            .expect("build roadmap");

        assert!(view.has_live_spec);
        assert_eq!(view.rank_order[0].name, "Poisonburst Arrow");
        assert_eq!(view.rank_order[1].name, "Attrition");
        assert_eq!(view.jeweller_order, vec!["Poisonburst Arrow 3L"]);
        assert_eq!(view.active_groups[0].active_name, "Poisonburst Arrow");
        let active_sup_names: Vec<&str> = view.active_groups[0]
            .supports
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(active_sup_names, vec!["Fire Attunement", "Rapid Attacks I"]);
        let stat_set_labels: Vec<&str> = view.active_groups[0]
            .stat_sets
            .iter()
            .map(|s| s.label.as_str())
            .collect();
        assert_eq!(stat_set_labels, vec!["Arrow", "Poison Burst"]);

        let milestones: Vec<&str> = view.acts.iter().map(|a| a.milestone.as_str()).collect();
        assert_eq!(milestones, vec!["act1", "act3", "act4", "act5"]);

        let pba_act1 = &view.acts[0].steps[0];
        assert!(pba_act1.live_done);
        assert!(pba_act1.detail.contains("Fire Attunement"));
        assert!(pba_act1.detail.contains("Rapid Attacks I"));

        let act3_step = &view.acts[1].steps[0];
        assert_eq!(act3_step.kind, "3-Link");
        assert!(act3_step.main.contains("Longshot II"));
        assert!(!act3_step.live_done);

        let act4_step = &view.acts[2].steps[0];
        assert_eq!(act4_step.kind, "Swap");
        assert_eq!(act4_step.main, "Rapid Attacks I → Rapid Attacks II");
        assert!(!act4_step.live_done);

        let act5_step = &view.acts[3].steps[0];
        assert_eq!(act5_step.kind, "Swap");
        assert_eq!(act5_step.main, "Fire Attunement → Heft");
        assert!(!act5_step.live_done);

        let live_act5_pob_ids = r#"
[character]
class = "Ranger"
level = 60

[[skills]]
role = "clear_primary"
sets = [1]
full_dps = true
gems = [
  { id = "Metadata/Items/Gems/SkillGemPoisonBurstArrow", level = 14 },
  { id = "Metadata/Items/Gems/SkillGemHeftSupport" },
  { id = "Metadata/Items/Gems/SkillGemFarCombatSupportTwo" },
  { id = "Metadata/Items/Gems/SkillGemRapidAttacksSupportTwo" },
]
"#;
        fs::write(dir.path().join("live.toml"), live_act5_pob_ids).unwrap();
        let loaded = BuildSpec::from_toml_str(act6_toml).unwrap();
        let view_act5 = build_skill_roadmap_sync(dir.path(), &loaded, "act5", 60, &res, None, None)
            .expect("act5 roadmap");
        assert!(view_act5.acts[0].steps[0].live_done);
        assert!(!view_act5.acts[0].steps[1].live_done);
        assert!(view_act5.acts[1].steps[0].live_done);
        assert!(view_act5.acts[2].steps[0].live_done);
        assert!(view_act5.acts[3].steps[0].live_done);
    }
}
