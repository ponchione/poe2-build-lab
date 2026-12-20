use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use anyhow::Result;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde::{Deserialize, Serialize};

use crate::config::WorkspacePaths;
use crate::ingest::{
    GAME_ASSETS_MANIFEST_VERSION, GameAssetsManifest, default_game_assets_dir,
    load_game_assets_manifest,
};

use super::api::OverviewResponse;

/// Subset of `data/game-assets/` inlined into `--export-html` containing only icons used by the
/// exported characters and milestones.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineGameAssets {
    pub manifest: GameAssetsManifest,
    pub images: BTreeMap<String, String>,
}

fn norm(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

fn parse_item_names(raw: &str) -> (String, String) {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t == "--------" {
            if !lines.is_empty() {
                break;
            }
            continue;
        }
        if t.starts_with("Item Class:") || t.starts_with("Rarity:") {
            continue;
        }
        lines.push(t.to_string());
        if lines.len() >= 2 {
            break;
        }
    }
    match lines.len() {
        0 => (String::new(), String::new()),
        1 => (String::new(), lines[0].clone()),
        _ => (lines[0].clone(), lines[1].clone()),
    }
}

fn collect_overview_keys(
    ov: &OverviewResponse,
    item_names: &mut BTreeSet<String>,
    rune_names: &mut BTreeSet<String>,
    gem_keys: &mut BTreeSet<String>,
) {
    for item in &ov.spec.items {
        let (title, base) = parse_item_names(&item.raw);
        if !title.is_empty() {
            item_names.insert(norm(&title));
        }
        if !base.is_empty() {
            item_names.insert(norm(&base));
        }
    }
    for rune_name in ov.spec.runes.values() {
        if !rune_name.trim().is_empty() {
            rune_names.insert(norm(rune_name));
        }
    }
    for grp in &ov.spec.skills {
        for gem in &grp.gems {
            if !gem.id.trim().is_empty() {
                let k = norm(&gem.id);
                if k.contains("/gem/") {
                    gem_keys.insert(k.replace("/gem/", "/gems/"));
                }
                gem_keys.insert(k);
            }
            if let Some(sid) = gem.skill_id.as_deref()
                && !sid.trim().is_empty()
            {
                gem_keys.insert(norm(sid));
            }
            if let Some(ns) = gem.name_spec.as_deref()
                && !ns.trim().is_empty()
            {
                gem_keys.insert(norm(ns));
            }
        }
    }
    for grp in &ov.skill_roadmap.active_groups {
        gem_keys.insert(norm(&grp.active_id));
        gem_keys.insert(norm(&grp.active_name));
        for sup in &grp.supports {
            gem_keys.insert(norm(&sup.id));
            gem_keys.insert(norm(&sup.name));
        }
    }
    for entry in &ov.skill_roadmap.rank_order {
        gem_keys.insert(norm(&entry.name));
        gem_keys.insert(norm(&entry.gem_id));
    }
    for act in &ov.skill_roadmap.acts {
        for step in &act.steps {
            if let Some(gid) = step.gem_id.as_deref() {
                gem_keys.insert(norm(gid));
            }
            gem_keys.insert(norm(&step.main));
            for sup in &step.supports {
                gem_keys.insert(norm(sup));
            }
        }
    }
    for opt_act in &ov.skill_roadmap.optional_acts {
        for opt in &opt_act.options {
            let k = norm(&opt.gem_id);
            if k.contains("/gem/") {
                gem_keys.insert(k.replace("/gem/", "/gems/"));
            }
            gem_keys.insert(k);
            gem_keys.insert(norm(&opt.name));
        }
    }
    for loot in &ov.loot_evals {
        if !loot.item_name.trim().is_empty() {
            item_names.insert(norm(&loot.item_name));
        }
        if !loot.base_type.trim().is_empty() {
            item_names.insert(norm(&loot.base_type));
        }
    }
}

/// Builds a pruned, base64-inlined [`OfflineGameAssets`] bundle containing only the icons
/// referenced by `overviews` and `overviews_by_milestone`.
pub fn load_offline_game_assets(
    paths: &WorkspacePaths,
    overviews: &BTreeMap<String, OverviewResponse>,
    overviews_by_milestone: &BTreeMap<String, BTreeMap<String, OverviewResponse>>,
) -> Result<Option<OfflineGameAssets>> {
    let Some(full) = load_game_assets_manifest(paths) else {
        return Ok(None);
    };

    let mut item_names = BTreeSet::new();
    let mut rune_names = BTreeSet::new();
    let mut gem_keys = BTreeSet::new();
    for ov in overviews.values() {
        collect_overview_keys(ov, &mut item_names, &mut rune_names, &mut gem_keys);
    }
    for by_ms in overviews_by_milestone.values() {
        for ov in by_ms.values() {
            collect_overview_keys(ov, &mut item_names, &mut rune_names, &mut gem_keys);
        }
    }

    let mut pruned = GameAssetsManifest {
        version: GAME_ASSETS_MANIFEST_VERSION,
        generated_at: full.generated_at.clone(),
        source_dir: String::new(),
        ..Default::default()
    };
    let mut used_icons = BTreeSet::new();

    for name in &item_names {
        if let Some(entry) = full.uniques.get(name) {
            used_icons.insert(entry.icon.clone());
            pruned.uniques.insert(name.clone(), entry.clone());
        }
        if let Some(entry) = full.bases.get(name) {
            used_icons.insert(entry.icon.clone());
            pruned.bases.insert(name.clone(), entry.clone());
        } else if let Some((bkey, entry)) = full
            .bases
            .iter()
            .filter(|(k, _)| k.len() >= 4 && name.contains(k.as_str()))
            .max_by_key(|(k, _)| k.len())
        {
            used_icons.insert(entry.icon.clone());
            pruned.bases.insert(bkey.clone(), entry.clone());
        }
    }
    for r in &rune_names {
        if let Some(icon) = full.runes.get(r) {
            used_icons.insert(icon.clone());
            pruned.runes.insert(r.clone(), icon.clone());
        } else if let Some(entry) = full.bases.get(r) {
            used_icons.insert(entry.icon.clone());
            pruned.bases.insert(r.clone(), entry.clone());
        }
    }
    for gk in &gem_keys {
        if let Some(icon) = full.skills.get(gk) {
            used_icons.insert(icon.clone());
            pruned.skills.insert(gk.clone(), icon.clone());
        }
        if let Some(sup) = full.supports.get(gk) {
            used_icons.insert(sup.icon.clone());
            pruned.supports.insert(gk.clone(), sup.clone());
        }
    }

    let assets_dir = default_game_assets_dir(paths);
    let mut images = BTreeMap::new();
    for rel in used_icons {
        let full_path = assets_dir.join(&rel);
        if let Ok(bytes) = fs::read(&full_path) {
            images.insert(
                rel,
                format!("data:image/webp;base64,{}", BASE64_STANDARD.encode(&bytes)),
            );
        }
    }

    if images.is_empty() {
        return Ok(None);
    }
    Ok(Some(OfflineGameAssets {
        manifest: pruned,
        images,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buildspec::BuildSpec;
    use crate::character::CharacterProfile;
    use crate::ingest::{ItemArtEntry, SupportArtEntry};
    use crate::ui::api::{OverviewEvalBlock, OverviewTreeState};
    use crate::ui::skill_roadmap::SkillRoadmapView;

    #[test]
    fn offline_game_assets_prunes_unreferenced_icons() {
        let dir = tempfile::TempDir::new().unwrap();
        let paths = WorkspacePaths {
            root: dir.path().to_path_buf(),
        };
        let assets_dir = default_game_assets_dir(&paths);
        let icons_dir = assets_dir.join("icons");
        fs::create_dir_all(&icons_dir).unwrap();
        fs::write(icons_dir.join("bow.webp"), b"RIFF0000WEBPBOW").unwrap();
        fs::write(icons_dir.join("rune.webp"), b"RIFF0000WEBPRUNE").unwrap();
        fs::write(icons_dir.join("skill.webp"), b"RIFF0000WEBPSKILL").unwrap();
        fs::write(icons_dir.join("sup.webp"), b"RIFF0000WEBPSUP").unwrap();
        fs::write(icons_dir.join("unused.webp"), b"RIFF0000WEBPUNUSED").unwrap();

        let mut full = GameAssetsManifest {
            version: GAME_ASSETS_MANIFEST_VERSION,
            generated_at: "2026-12-19T00:00:00Z".to_string(),
            source_dir: "/fake".to_string(),
            ..Default::default()
        };
        full.bases.insert(
            "recurve bow".into(),
            ItemArtEntry {
                icon: "icons/bow.webp".into(),
                w: 2,
                h: 4,
            },
        );
        full.bases.insert(
            "unused club".into(),
            ItemArtEntry {
                icon: "icons/unused.webp".into(),
                w: 1,
                h: 3,
            },
        );
        full.runes
            .insert("iron rune".into(), "icons/rune.webp".into());
        full.skills.insert(
            "metadata/items/gems/skillgempoisonburstarrow".into(),
            "icons/skill.webp".into(),
        );
        full.supports.insert(
            "metadata/items/gems/supportgemmartialtempo".into(),
            SupportArtEntry {
                icon: "icons/sup.webp".into(),
                lineage: false,
            },
        );
        fs::write(
            assets_dir.join("manifest.json"),
            serde_json::to_vec(&full).unwrap(),
        )
        .unwrap();

        let spec = BuildSpec::from_toml_str(
            r#"
[character]
class = "Ranger"
level = 16

[runes]
"Weapon 1 Rune 1" = "Iron Rune"

[[items]]
key = "w1"
slot = "Weapon 1"
raw = """
Rarity: Magic
Serrated Recurve Bow of the Fox
"""

[[skills]]
gems = [
  { id = "Metadata/Items/Gem/SkillGemPoisonBurstArrow", level = 5 },
  { id = "Metadata/Items/Gems/SupportGemMartialTempo" },
]
"#,
        )
        .unwrap();

        let ov = OverviewResponse {
            character: CharacterProfile {
                schema_version: 1,
                slug: "ranger".into(),
                display_name: "Ranger".into(),
                in_game_name: None,
                class: "Ranger".into(),
                ascendancy: None,
                league: "Standard".into(),
                current_level: 16,
                current_milestone: "act1".into(),
                guardrail_profile: "balanced".into(),
                active_spec: "planned".into(),
                tags: Vec::new(),
                notes: None,
                quest_flags: BTreeMap::new(),
                quest_choices: BTreeMap::new(),
                passive_log_cursor: None,
                confirmed_attribute_nodes: Vec::new(),
                archived: false,
                created_at: String::new(),
                updated_at: String::new(),
            },
            milestone: "act1".into(),
            spec,
            tree_state: OverviewTreeState::default(),
            live_tree_diff: None,
            staged_milestones: Vec::new(),
            skill_roadmap: SkillRoadmapView::default(),
            tree_progression: crate::ui::tree_progression::TreeProgressionView::default(),
            eval: OverviewEvalBlock::default(),
            audit: None,
            deaths: Vec::new(),
            loot_evals: Vec::new(),
            quest_tracker: Default::default(),
            live_spirit_gap: None,
            unconfirmed_attributes: Vec::new(),
            live_tree_out_of_sync: None,
        };

        let mut overviews = BTreeMap::new();
        overviews.insert("ranger".into(), ov);
        let offline = load_offline_game_assets(&paths, &overviews, &BTreeMap::new())
            .unwrap()
            .expect("some offline game assets");
        assert!(offline.images.contains_key("icons/bow.webp"));
        assert!(offline.images.contains_key("icons/rune.webp"));
        assert!(offline.images.contains_key("icons/skill.webp"));
        assert!(offline.images.contains_key("icons/sup.webp"));
        assert!(!offline.images.contains_key("icons/unused.webp"));
        assert!(offline.images["icons/bow.webp"].starts_with("data:image/webp;base64,"));
    }
}
