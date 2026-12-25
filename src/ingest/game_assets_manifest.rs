use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::config::WorkspacePaths;
use crate::db::{IndexDb, default_db_path};

use super::bundles::normalize_virtual_path;

pub const GAME_ASSETS_MANIFEST_VERSION: u32 = 1;

/// Icon and inventory grid size for an item base or unique item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemArtEntry {
    pub icon: String,
    #[serde(default = "default_dim")]
    pub w: u8,
    #[serde(default = "default_dim")]
    pub h: u8,
}

fn default_dim() -> u8 {
    1
}

/// Icon metadata for a support gem (with optional lineage flag).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupportArtEntry {
    pub icon: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub lineage: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Manifest written to `data/game-assets/manifest.json` and served at `/game-assets/manifest.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameAssetsManifest {
    pub version: u32,
    pub generated_at: String,
    pub source_dir: String,
    pub bases: BTreeMap<String, ItemArtEntry>,
    pub base_ids: BTreeMap<String, ItemArtEntry>,
    pub uniques: BTreeMap<String, ItemArtEntry>,
    pub skills: BTreeMap<String, String>,
    pub supports: BTreeMap<String, SupportArtEntry>,
    pub runes: BTreeMap<String, String>,
}

/// Options controlling `poe2lab extract-assets`.
#[derive(Debug, Clone, Default)]
pub struct ExtractAssetsOptions {
    pub game_dir: Option<PathBuf>,
    pub out_dir: Option<PathBuf>,
    pub force: bool,
}

/// Summary report returned by `extract_game_assets`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractAssetsReport {
    pub out_dir: String,
    pub manifest_path: String,
    pub source_dir: String,
    pub bundle_files_indexed: usize,
    pub icons_decoded: usize,
    pub icons_reused: usize,
    pub icons_missing: usize,
    pub icons_failed: usize,
    pub bytes_written: u64,
    pub bases_mapped: usize,
    pub uniques_mapped: usize,
    pub skills_mapped: usize,
    pub supports_mapped: usize,
    pub runes_mapped: usize,
    pub elapsed_ms: u64,
}

pub fn default_game_assets_dir(paths: &WorkspacePaths) -> PathBuf {
    paths.root.join("data").join("game-assets")
}

pub fn load_game_assets_manifest(paths: &WorkspacePaths) -> Option<GameAssetsManifest> {
    let manifest_path = default_game_assets_dir(paths).join("manifest.json");
    let bytes = fs::read(manifest_path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(super) fn norm_key(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

#[derive(Default)]
pub(super) struct PendingMappings {
    pub bases: BTreeMap<String, (String, u8, u8)>,
    pub base_ids: BTreeMap<String, (String, u8, u8)>,
    pub uniques: BTreeMap<String, (String, u8, u8)>,
    pub skills: BTreeMap<String, String>,
    pub supports: BTreeMap<String, (String, bool)>,
    pub runes: BTreeMap<String, String>,
}

pub(super) fn finalize_manifest(
    pending: PendingMappings,
    resolved: &BTreeMap<String, String>,
    generated_at: String,
    source_dir: String,
) -> GameAssetsManifest {
    let icon = |dds: &String| resolved.get(dds).cloned();
    let items = |src: BTreeMap<String, (String, u8, u8)>| {
        src.into_iter()
            .filter_map(|(k, (dds, w, h))| {
                let icon = icon(&dds)?;
                Some((k, ItemArtEntry { icon, w, h }))
            })
            .collect()
    };
    let icons = |src: BTreeMap<String, String>| {
        src.into_iter()
            .filter_map(|(k, dds)| Some((k, icon(&dds)?)))
            .collect()
    };
    GameAssetsManifest {
        version: GAME_ASSETS_MANIFEST_VERSION,
        generated_at,
        source_dir,
        bases: items(pending.bases),
        base_ids: items(pending.base_ids),
        uniques: items(pending.uniques),
        skills: icons(pending.skills),
        supports: pending
            .supports
            .into_iter()
            .filter_map(|(k, (dds, lineage))| {
                let icon = icon(&dds)?;
                Some((k, SupportArtEntry { icon, lineage }))
            })
            .collect(),
        runes: icons(pending.runes),
    }
}

/// Maps `name` to `art` unless `name` is blank or already mapped.
pub(super) fn map_if_absent<V: Clone>(map: &mut BTreeMap<String, V>, name: &str, art: &V) {
    let key = norm_key(name);
    if !key.is_empty() {
        map.entry(key).or_insert_with(|| art.clone());
    }
}

fn backfill_aliases<V: Clone>(
    map: &mut BTreeMap<String, V>,
    aliases: [String; 6],
    seed: Option<V>,
) {
    let found = seed.or_else(|| aliases.iter().find_map(|k| map.get(k).cloned()));
    if let Some(art) = found {
        for alias in &aliases {
            map_if_absent(map, alias, &art);
        }
    }
}

pub(super) fn bridge_poe2_db_aliases(paths: &WorkspacePaths, pending: &mut PendingMappings) {
    let db_path = default_db_path(paths);
    let Ok(db) = IndexDb::open_readonly(&db_path) else {
        return;
    };
    type GemAliasRow = (
        String,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let Ok(rows) = db.rows::<GemAliasRow>(
        "SELECT kind, id, name, pob_id, \
         json_extract(json, '$.granted_effect_id'), \
         json_extract(json, '$.base_type_name'), \
         json_extract(json, '$.icon') \
         FROM entities WHERE kind IN ('gem', 'support', 'skill') AND scope = ''",
        [],
    ) else {
        return;
    };

    for (kind, id, name, pob_id, ge_opt, base_opt, icon_opt) in rows {
        let id_k = norm_key(&id);
        let name_k = norm_key(&name);
        let pob_k = norm_key(&pob_id);
        let ge_k = ge_opt.as_deref().map(norm_key).unwrap_or_default();
        let base_k = base_opt.as_deref().map(norm_key).unwrap_or_default();
        let direct_icon = icon_opt
            .as_deref()
            .map(normalize_virtual_path)
            .filter(|s| s.ends_with(".dds"));
        let alt_gem_id = if id_k.contains("/gems/") {
            id_k.replace("/gems/", "/gem/")
        } else if id_k.contains("/gem/") {
            id_k.replace("/gem/", "/gems/")
        } else {
            String::new()
        };

        let aliases = [id_k, alt_gem_id, pob_k, ge_k, name_k, base_k];
        if kind == "support" {
            backfill_aliases(&mut pending.supports, aliases, None);
        } else {
            backfill_aliases(&mut pending.skills, aliases, direct_icon);
        }
    }
}
