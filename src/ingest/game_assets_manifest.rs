use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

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
    let mut manifest = GameAssetsManifest {
        version: GAME_ASSETS_MANIFEST_VERSION,
        generated_at,
        source_dir,
        ..Default::default()
    };
    for (k, (dds, w, h)) in pending.bases {
        if let Some(icon) = resolved.get(&dds) {
            manifest.bases.insert(
                k,
                ItemArtEntry {
                    icon: icon.clone(),
                    w,
                    h,
                },
            );
        }
    }
    for (k, (dds, w, h)) in pending.base_ids {
        if let Some(icon) = resolved.get(&dds) {
            manifest.base_ids.insert(
                k,
                ItemArtEntry {
                    icon: icon.clone(),
                    w,
                    h,
                },
            );
        }
    }
    for (k, (dds, w, h)) in pending.uniques {
        if let Some(icon) = resolved.get(&dds) {
            manifest.uniques.insert(
                k,
                ItemArtEntry {
                    icon: icon.clone(),
                    w,
                    h,
                },
            );
        }
    }
    for (k, dds) in pending.skills {
        if let Some(icon) = resolved.get(&dds) {
            manifest.skills.insert(k, icon.clone());
        }
    }
    for (k, (dds, lineage)) in pending.supports {
        if let Some(icon) = resolved.get(&dds) {
            manifest.supports.insert(
                k,
                SupportArtEntry {
                    icon: icon.clone(),
                    lineage,
                },
            );
        }
    }
    for (k, dds) in pending.runes {
        if let Some(icon) = resolved.get(&dds) {
            manifest.runes.insert(k, icon.clone());
        }
    }
    manifest
}

pub(super) fn bridge_poe2_db_aliases(paths: &WorkspacePaths, pending: &mut PendingMappings) {
    let db_path = default_db_path(paths);
    let Ok(db) = IndexDb::open_readonly(&db_path) else {
        return;
    };
    let Ok(mut stmt) = db.connection().prepare(
        "SELECT kind, id, name, pob_id, json FROM entities \
         WHERE kind IN ('gem', 'support', 'skill') AND scope = ''",
    ) else {
        return;
    };
    let Ok(rows) = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    }) else {
        return;
    };

    for row in rows.flatten() {
        let (kind, id, name, pob_id, raw_json) = row;
        let val: JsonValue = serde_json::from_str(&raw_json).unwrap_or(JsonValue::Null);
        let id_k = norm_key(&id);
        let name_k = norm_key(&name);
        let pob_k = norm_key(&pob_id);
        let ge_k = val
            .get("granted_effect_id")
            .and_then(JsonValue::as_str)
            .map(norm_key)
            .unwrap_or_default();
        let base_k = val
            .get("base_type_name")
            .and_then(JsonValue::as_str)
            .map(norm_key)
            .unwrap_or_default();
        let direct_icon = val
            .get("icon")
            .and_then(JsonValue::as_str)
            .map(normalize_virtual_path)
            .filter(|s| s.ends_with(".dds"));
        let alt_gem_id = if id_k.contains("/gems/") {
            id_k.replace("/gems/", "/gem/")
        } else if id_k.contains("/gem/") {
            id_k.replace("/gem/", "/gems/")
        } else {
            String::new()
        };

        if kind == "support" {
            let found = [&id_k, &alt_gem_id, &pob_k, &ge_k, &name_k, &base_k]
                .into_iter()
                .filter(|k| !k.is_empty())
                .find_map(|k| pending.supports.get(k).cloned());
            if let Some(entry) = found {
                for alias in [id_k, alt_gem_id, pob_k, ge_k, name_k, base_k] {
                    if !alias.is_empty() {
                        pending
                            .supports
                            .entry(alias)
                            .or_insert_with(|| entry.clone());
                    }
                }
            }
        } else {
            let found = direct_icon.or_else(|| {
                [&id_k, &alt_gem_id, &pob_k, &ge_k, &name_k, &base_k]
                    .into_iter()
                    .filter(|k| !k.is_empty())
                    .find_map(|k| pending.skills.get(k).cloned())
            });
            if let Some(dds) = found {
                for alias in [id_k, alt_gem_id, pob_k, ge_k, name_k, base_k] {
                    if !alias.is_empty() {
                        pending.skills.entry(alias).or_insert_with(|| dds.clone());
                    }
                }
            }
        }
    }
}
