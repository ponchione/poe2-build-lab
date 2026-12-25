use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::time::Instant;

use anyhow::{Context, Result, bail};

use crate::config::{WorkspacePaths, utc_now_iso8601};

use super::bundles::{BundleArchive, discover_poe2_install_dir, normalize_virtual_path};
use super::dat64::{Dat64Table, DatSpecCatalog};
use super::game_assets_decode::extract_dds_icons_parallel;
use super::game_assets_manifest::{
    PendingMappings, bridge_poe2_db_aliases, finalize_manifest, map_if_absent, norm_key,
};

pub use super::game_assets_manifest::{
    ExtractAssetsOptions, ExtractAssetsReport, GAME_ASSETS_MANIFEST_VERSION, GameAssetsManifest,
    ItemArtEntry, SupportArtEntry, default_game_assets_dir, load_game_assets_manifest,
};

fn read_dat_bytes(archive: &BundleArchive, table_name: &str) -> Result<Vec<u8>> {
    let lower = table_name.to_ascii_lowercase();
    for path in [
        format!("data/balance/{lower}.datc64"),
        format!("data/{lower}.datc64"),
    ] {
        if let Some(entry) = archive.lookup(&path) {
            return archive.read_entry(entry);
        }
    }
    bail!("table '{table_name}.datc64' not found in PoE 2 Bundles2 archive");
}

fn is_equipment_dds(norm_dds: &str) -> bool {
    if !norm_dds.ends_with(".dds") || !norm_dds.starts_with("art/2ditems/") {
        return false;
    }
    ![
        "/microtransactions/",
        "/hideout/",
        "/questitems/",
        "/divination/",
        "/heist/",
        "/expedition/",
        "/maps/",
        "/currency/sanctum",
        "/effects/",
    ]
    .into_iter()
    .any(|skip| norm_dds.contains(skip))
}

fn parse_ui_images(archive: &BundleArchive) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(Ok(bytes)) = archive
        .lookup("art/uiimages1.txt")
        .map(|entry| archive.read_entry(entry))
    else {
        return map;
    };
    let text = if let Some(utf16) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = utf16
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(name), Some(path)) = (parts.next(), parts.next()) else {
            continue;
        };
        let norm_path = normalize_virtual_path(path);
        if norm_path.ends_with(".dds") {
            map.insert(norm_key(name), norm_path);
        }
    }
    map
}

fn resolve_dds_ref(raw: &str, ui_images: &HashMap<String, String>) -> Option<String> {
    let norm = normalize_virtual_path(raw);
    if norm.ends_with(".dds") {
        return Some(norm);
    }
    ui_images.get(&norm).cloned()
}

/// Extracts PoE 2 v1.0 2D item, unique, skill, support, and rune icons from a local Steam/client
/// `Bundles2` install into `data/game-assets/` as WebP files + `manifest.json`.
pub fn extract_game_assets(
    paths: &WorkspacePaths,
    options: &ExtractAssetsOptions,
) -> Result<ExtractAssetsReport> {
    let start = Instant::now();
    let game_dir = match options.game_dir.clone().or_else(discover_poe2_install_dir) {
        Some(dir) => dir,
        None => bail!(
            "Could not auto-detect Path of Exile 2 installation (checked POE2_GAME_DIR, Steam libraryfolders.vdf, and /mnt/*); pass --game-dir <path>"
        ),
    };
    let out_dir = options
        .out_dir
        .clone()
        .unwrap_or_else(|| default_game_assets_dir(paths));
    fs::create_dir_all(&out_dir)
        .with_context(|| format!("failed to create {}", out_dir.display()))?;

    let spec_path = paths.pob2_src_dir().join("Export").join("spec.lua");
    let specs = DatSpecCatalog::load_from_spec_lua(&spec_path)?;
    let archive = BundleArchive::open(&game_dir)?;
    let ui_images = parse_ui_images(&archive);

    let load_table = |name: &str| {
        let bytes = read_dat_bytes(&archive, name)?;
        Dat64Table::parse(bytes, specs.columns(name)?)
    };
    let t_ivi = load_table("itemvisualidentity")?;
    let t_bit = load_table("baseitemtypes")?;
    let t_usl = load_table("uniquestashlayout")?;
    let t_words = load_table("words")?;
    let t_act = load_table("activeskills")?;
    let t_ge = load_table("grantedeffects")?;
    let t_gemef = load_table("gemeffects")?;
    let t_sg = load_table("skillgems")?;
    let t_sup = load_table("supportgems")?;
    let t_supvis = load_table("supportgemsocketedvisualidentity")?;
    let t_sc = load_table("soulcores")?;

    let dds_cell = |table: &Dat64Table, row: usize, col: &str| {
        resolve_dds_ref(&table.string(row, col)?, &ui_images)
    };
    let ivi_dds = |idx: usize| dds_cell(&t_ivi, idx, "DDSFile");

    let mut pending = PendingMappings::default();
    let mut bit_info: Vec<(String, String, u8, u8, Option<String>)> =
        Vec::with_capacity(t_bit.row_count());
    for row in 0..t_bit.row_count() {
        let id = t_bit.string(row, "Id").unwrap_or_default();
        let name = t_bit.string(row, "Name").unwrap_or_default();
        let w = t_bit.int(row, "Width").unwrap_or(1).clamp(1, 4) as u8;
        let h = t_bit.int(row, "Height").unwrap_or(1).clamp(1, 6) as u8;
        let dds = t_bit.key(row, "ItemVisualIdentityKey").and_then(ivi_dds);
        if let Some(dds) = &dds
            && is_equipment_dds(dds)
        {
            let art = (dds.clone(), w, h);
            if !name.starts_with('[') {
                map_if_absent(&mut pending.bases, &name, &art);
            }
            map_if_absent(&mut pending.base_ids, &id, &art);
        }
        bit_info.push((id, name, w, h, dds));
    }

    for row in 0..t_sc.row_count() {
        let Some(bit_idx) = t_sc.key(row, "BaseItemTypes") else {
            continue;
        };
        if let Some((id, name, w, h, Some(dds))) = bit_info.get(bit_idx) {
            let art = (dds.clone(), *w, *h);
            map_if_absent(&mut pending.runes, name, dds);
            map_if_absent(&mut pending.bases, name, &art);
            map_if_absent(&mut pending.base_ids, id, &art);
        }
    }

    for row in 0..t_usl.row_count() {
        if t_usl.bool(row, "IsAlternateArt").unwrap_or(false) {
            continue;
        }
        let Some(word_idx) = t_usl.key(row, "WordsKey") else {
            continue;
        };
        let Some(ivi_idx) = t_usl.key(row, "ItemVisualIdentity") else {
            continue;
        };
        let Some(name) = t_words.string(word_idx, "Text") else {
            continue;
        };
        let Some(dds) = ivi_dds(ivi_idx) else {
            continue;
        };
        let w = t_usl.int(row, "OverrideWidth").unwrap_or(0).clamp(0, 4) as u8;
        let h = t_usl.int(row, "OverrideHeight").unwrap_or(0).clamp(0, 6) as u8;
        map_if_absent(&mut pending.uniques, &name, &(dds, w, h));
    }

    let mut act_icons: Vec<Option<String>> = Vec::with_capacity(t_act.row_count());
    for row in 0..t_act.row_count() {
        let icon = dds_cell(&t_act, row, "Icon");
        if let Some(dds) = &icon {
            let name = t_act.string(row, "DisplayName").unwrap_or_default();
            if !name.contains("DNT") && !name.contains("UNUSED") {
                map_if_absent(&mut pending.skills, &name, dds);
            }
            let id = t_act.string(row, "Id").unwrap_or_default();
            map_if_absent(&mut pending.skills, &id, dds);
        }
        act_icons.push(icon);
    }

    let mut granted_effects: Vec<(String, Option<String>)> = Vec::with_capacity(t_ge.row_count());
    for row in 0..t_ge.row_count() {
        let id = t_ge.string(row, "Id").unwrap_or_default();
        let icon = t_ge
            .key(row, "ActiveSkill")
            .and_then(|skill| act_icons.get(skill)?.clone());
        if let Some(dds) = &icon {
            map_if_absent(&mut pending.skills, &id, dds);
        }
        granted_effects.push((id, icon));
    }

    let mut support_by_sg: HashMap<usize, (Option<String>, bool)> = HashMap::new();
    for row in 0..t_sup.row_count() {
        let Some(sg_idx) = t_sup.key(row, "SkillGem") else {
            continue;
        };
        let lineage = t_sup.bool(row, "Lineage").unwrap_or(false);
        let dds = dds_cell(&t_sup, row, "DDS").or_else(|| {
            let visual = t_sup.key(row, "SocketVisual")?;
            dds_cell(&t_supvis, visual, "ItemIcon")
                .or_else(|| dds_cell(&t_supvis, visual, "BackingIcon"))
        });
        support_by_sg.insert(sg_idx, (dds, lineage));
    }

    for row in 0..t_sg.row_count() {
        let is_support =
            t_sg.bool(row, "IsSupport").unwrap_or(false) || support_by_sg.contains_key(&row);
        let bit_entry = t_sg
            .key(row, "BaseItemType")
            .and_then(|bi| bit_info.get(bi));

        let mut aliases: Vec<String> = Vec::new();
        let mut skill_dds: Option<String> = None;
        if let Some((bit_id, bit_name, _, _, _)) = bit_entry {
            aliases.push(bit_id.clone());
            aliases.push(bit_id.replace("/Gems/", "/Gem/"));
            aliases.push(bit_name.clone());
        }
        for eff_idx in t_sg.key_list(row, "GemEffects") {
            aliases.extend(t_gemef.string(eff_idx, "Name"));
            aliases.extend(t_gemef.string(eff_idx, "Id"));
            if let Some((ge_id, ge_icon)) = t_gemef
                .key(eff_idx, "GrantedEffect")
                .and_then(|idx| granted_effects.get(idx))
            {
                aliases.push(ge_id.clone());
                skill_dds = skill_dds.or_else(|| ge_icon.clone());
            }
        }
        let base_dds = bit_entry.and_then(|(_, _, _, _, dds)| dds.clone());

        if is_support {
            let (sup_dds, lineage) = support_by_sg.get(&row).cloned().unwrap_or_default();
            if let Some(dds) = sup_dds.or(base_dds).or(skill_dds) {
                let art = (dds, lineage);
                for alias in &aliases {
                    map_if_absent(&mut pending.supports, alias, &art);
                }
            }
        } else if let Some(dds) = skill_dds.or(base_dds) {
            for alias in &aliases {
                map_if_absent(&mut pending.skills, alias, &dds);
            }
        }
    }

    bridge_poe2_db_aliases(paths, &mut pending);

    let item_dds = [&pending.bases, &pending.base_ids, &pending.uniques]
        .into_iter()
        .flat_map(|items| items.values().map(|(dds, _, _)| dds));
    let dds_paths: BTreeSet<String> = item_dds
        .chain(pending.skills.values())
        .chain(pending.supports.values().map(|(dds, _)| dds))
        .chain(pending.runes.values())
        .cloned()
        .collect();
    let (resolved, decode_stats) =
        extract_dds_icons_parallel(&archive, dds_paths, &out_dir, options.force)?;

    let manifest = finalize_manifest(
        pending,
        &resolved,
        utc_now_iso8601(),
        game_dir.display().to_string(),
    );

    let manifest_path = out_dir.join("manifest.json");
    let tmp_path = out_dir.join(format!(".manifest.json.tmp.{}", std::process::id()));
    let manifest_json = serde_json::to_vec(&manifest)?;
    fs::write(&tmp_path, &manifest_json)
        .with_context(|| format!("failed to write {}", tmp_path.display()))?;
    fs::rename(&tmp_path, &manifest_path)
        .with_context(|| format!("failed to commit {}", manifest_path.display()))?;

    Ok(ExtractAssetsReport {
        out_dir: out_dir.display().to_string(),
        manifest_path: manifest_path.display().to_string(),
        source_dir: game_dir.display().to_string(),
        bundle_files_indexed: archive.file_count(),
        icons_decoded: decode_stats.decoded,
        icons_reused: decode_stats.reused,
        icons_missing: decode_stats.missing,
        icons_failed: decode_stats.failed,
        bytes_written: decode_stats.bytes_written,
        bases_mapped: manifest.bases.len(),
        uniques_mapped: manifest.uniques.len(),
        skills_mapped: manifest.skills.len(),
        supports_mapped: manifest.supports.len(),
        runes_mapped: manifest.runes.len(),
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}
