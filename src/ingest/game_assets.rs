use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::time::Instant;

use anyhow::{Context, Result, bail};

use crate::config::{WorkspacePaths, utc_now_iso8601};

use super::bundles::{BundleArchive, discover_poe2_install_dir, normalize_virtual_path};
use super::dat64::{Dat64Table, DatSpecCatalog};
use super::game_assets_decode::extract_dds_icons_parallel;
use super::game_assets_manifest::{
    PendingMappings, bridge_poe2_db_aliases, finalize_manifest, norm_key,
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
        if archive.contains(&path) {
            return archive.read_file(&path);
        }
    }
    bail!("table '{table_name}.datc64' not found in PoE 2 Bundles2 archive");
}

fn is_equipment_dds(norm_dds: &str) -> bool {
    if !norm_dds.ends_with(".dds") || !norm_dds.starts_with("art/2ditems/") {
        return false;
    }
    for skip in [
        "/microtransactions/",
        "/hideout/",
        "/questitems/",
        "/divination/",
        "/heist/",
        "/expedition/",
        "/maps/",
        "/currency/sanctum",
        "/effects/",
    ] {
        if norm_dds.contains(skip) {
            return false;
        }
    }
    true
}

fn parse_ui_images(archive: &BundleArchive) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(bytes) = archive.read_file("art/uiimages1.txt") else {
        return map;
    };
    let text = if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let units: Vec<u16> = bytes[2..]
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
        let Some(name) = parts.next() else {
            continue;
        };
        let Some(path) = parts.next() else {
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
    if norm.is_empty() {
        return None;
    }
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

    let b_ivi = read_dat_bytes(&archive, "itemvisualidentity")?;
    let b_bit = read_dat_bytes(&archive, "baseitemtypes")?;
    let b_usl = read_dat_bytes(&archive, "uniquestashlayout")?;
    let b_words = read_dat_bytes(&archive, "words")?;
    let b_act = read_dat_bytes(&archive, "activeskills")?;
    let b_ge = read_dat_bytes(&archive, "grantedeffects")?;
    let b_gemef = read_dat_bytes(&archive, "gemeffects")?;
    let b_sg = read_dat_bytes(&archive, "skillgems")?;
    let b_sup = read_dat_bytes(&archive, "supportgems")?;
    let b_supvis = read_dat_bytes(&archive, "supportgemsocketedvisualidentity")?;
    let b_sc = read_dat_bytes(&archive, "soulcores")?;

    let t_ivi = Dat64Table::parse(&b_ivi, specs.columns("itemvisualidentity")?)?;
    let t_bit = Dat64Table::parse(&b_bit, specs.columns("baseitemtypes")?)?;
    let t_usl = Dat64Table::parse(&b_usl, specs.columns("uniquestashlayout")?)?;
    let t_words = Dat64Table::parse(&b_words, specs.columns("words")?)?;
    let t_act = Dat64Table::parse(&b_act, specs.columns("activeskills")?)?;
    let t_ge = Dat64Table::parse(&b_ge, specs.columns("grantedeffects")?)?;
    let t_gemef = Dat64Table::parse(&b_gemef, specs.columns("gemeffects")?)?;
    let t_sg = Dat64Table::parse(&b_sg, specs.columns("skillgems")?)?;
    let t_sup = Dat64Table::parse(&b_sup, specs.columns("supportgems")?)?;
    let t_supvis = Dat64Table::parse(
        &b_supvis,
        specs.columns("supportgemsocketedvisualidentity")?,
    )?;
    let t_sc = Dat64Table::parse(&b_sc, specs.columns("soulcores")?)?;

    let ivi_dds = |idx: usize| -> Option<String> {
        t_ivi
            .string(idx, "DDSFile")
            .and_then(|s| resolve_dds_ref(&s, &ui_images))
    };

    let mut pending = PendingMappings::default();
    let mut bit_info: Vec<(String, String, u8, u8, Option<String>)> =
        Vec::with_capacity(t_bit.row_count());
    for row in 0..t_bit.row_count() {
        let id = t_bit.string(row, "Id").unwrap_or_default();
        let name = t_bit.string(row, "Name").unwrap_or_default();
        let w = t_bit.int(row, "Width").unwrap_or(1).clamp(1, 4) as u8;
        let h = t_bit.int(row, "Height").unwrap_or(1).clamp(1, 6) as u8;
        let dds = t_bit.key(row, "ItemVisualIdentityKey").and_then(ivi_dds);
        if let Some(ref d) = dds
            && is_equipment_dds(d)
        {
            if !name.is_empty() && !name.starts_with('[') {
                pending
                    .bases
                    .entry(norm_key(&name))
                    .or_insert_with(|| (d.clone(), w, h));
            }
            if !id.is_empty() {
                pending
                    .base_ids
                    .entry(norm_key(&id))
                    .or_insert_with(|| (d.clone(), w, h));
            }
        }
        bit_info.push((id, name, w, h, dds));
    }

    for row in 0..t_sc.row_count() {
        let Some(bit_idx) = t_sc.key(row, "BaseItemTypes") else {
            continue;
        };
        if let Some((id, name, w, h, Some(dds))) = bit_info.get(bit_idx) {
            if !name.is_empty() {
                let k = norm_key(name);
                pending
                    .runes
                    .entry(k.clone())
                    .or_insert_with(|| dds.clone());
                pending
                    .bases
                    .entry(k)
                    .or_insert_with(|| (dds.clone(), *w, *h));
            }
            if !id.is_empty() {
                pending
                    .base_ids
                    .entry(norm_key(id))
                    .or_insert_with(|| (dds.clone(), *w, *h));
            }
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
        let Some(word_text) = t_words.string(word_idx, "Text").filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(dds) = ivi_dds(ivi_idx) else {
            continue;
        };
        let w = t_usl.int(row, "OverrideWidth").unwrap_or(0).clamp(0, 4) as u8;
        let h = t_usl.int(row, "OverrideHeight").unwrap_or(0).clamp(0, 6) as u8;
        pending
            .uniques
            .entry(norm_key(&word_text))
            .or_insert_with(|| (dds, w, h));
    }

    let mut act_icon: Vec<(String, String, Option<String>)> = Vec::with_capacity(t_act.row_count());
    for row in 0..t_act.row_count() {
        let id = t_act.string(row, "Id").unwrap_or_default();
        let disp = t_act.string(row, "DisplayName").unwrap_or_default();
        let icon = t_act
            .string(row, "Icon")
            .and_then(|s| resolve_dds_ref(&s, &ui_images));
        if let Some(ref dds) = icon {
            if !disp.is_empty() && !disp.contains("DNT") && !disp.contains("UNUSED") {
                pending
                    .skills
                    .entry(norm_key(&disp))
                    .or_insert_with(|| dds.clone());
            }
            if !id.is_empty() {
                pending
                    .skills
                    .entry(norm_key(&id))
                    .or_insert_with(|| dds.clone());
            }
        }
        act_icon.push((id, disp, icon));
    }

    let mut ge_to_icon: HashMap<usize, (String, Option<String>)> = HashMap::new();
    for row in 0..t_ge.row_count() {
        let ge_id = t_ge.string(row, "Id").unwrap_or_default();
        let icon = t_ge
            .key(row, "ActiveSkill")
            .and_then(|ai| act_icon.get(ai))
            .and_then(|(_, _, ic)| ic.clone());
        if let Some(ref dds) = icon
            && !ge_id.is_empty()
        {
            pending
                .skills
                .entry(norm_key(&ge_id))
                .or_insert_with(|| dds.clone());
        }
        ge_to_icon.insert(row, (ge_id, icon));
    }

    let mut support_by_sg: HashMap<usize, (Option<String>, bool)> = HashMap::new();
    for row in 0..t_sup.row_count() {
        let Some(sg_idx) = t_sup.key(row, "SkillGem") else {
            continue;
        };
        let lineage = t_sup.bool(row, "Lineage").unwrap_or(false);
        let dds = t_sup
            .string(row, "DDS")
            .and_then(|s| resolve_dds_ref(&s, &ui_images))
            .or_else(|| {
                t_sup.key(row, "SocketVisual").and_then(|sv| {
                    t_supvis
                        .string(sv, "ItemIcon")
                        .and_then(|s| resolve_dds_ref(&s, &ui_images))
                        .or_else(|| {
                            t_supvis
                                .string(sv, "BackingIcon")
                                .and_then(|s| resolve_dds_ref(&s, &ui_images))
                        })
                })
            });
        support_by_sg.insert(sg_idx, (dds, lineage));
    }

    for row in 0..t_sg.row_count() {
        let is_support =
            t_sg.bool(row, "IsSupport").unwrap_or(false) || support_by_sg.contains_key(&row);
        let bit_entry = t_sg
            .key(row, "BaseItemType")
            .and_then(|bi| bit_info.get(bi));
        let effect_idxs = t_sg.key_list(row, "GemEffects");

        let mut aliases: Vec<String> = Vec::new();
        let mut skill_dds: Option<String> = None;
        if let Some((bit_id, bit_name, _, _, _)) = bit_entry {
            if !bit_id.is_empty() {
                aliases.push(norm_key(bit_id));
                if bit_id.contains("/Gems/") {
                    aliases.push(norm_key(&bit_id.replace("/Gems/", "/Gem/")));
                }
            }
            if !bit_name.is_empty() {
                aliases.push(norm_key(bit_name));
            }
        }
        for eff_idx in effect_idxs {
            if let Some(en) = t_gemef.string(eff_idx, "Name").filter(|s| !s.is_empty()) {
                aliases.push(norm_key(&en));
            }
            if let Some(eid) = t_gemef.string(eff_idx, "Id").filter(|s| !s.is_empty()) {
                aliases.push(norm_key(&eid));
            }
            if let Some(ge_idx) = t_gemef.key(eff_idx, "GrantedEffect")
                && let Some((ge_id, ge_icon)) = ge_to_icon.get(&ge_idx)
            {
                if !ge_id.is_empty() {
                    aliases.push(norm_key(ge_id));
                }
                if skill_dds.is_none() {
                    skill_dds = ge_icon.clone();
                }
            }
        }

        if is_support {
            let (sup_dds, lineage) = support_by_sg.get(&row).cloned().unwrap_or((None, false));
            let chosen = sup_dds
                .or_else(|| bit_entry.and_then(|b| b.4.clone()))
                .or(skill_dds);
            if let Some(dds) = chosen {
                for a in aliases {
                    pending
                        .supports
                        .entry(a)
                        .or_insert_with(|| (dds.clone(), lineage));
                }
            }
        } else if let Some(dds) = skill_dds.or_else(|| bit_entry.and_then(|b| b.4.clone())) {
            for a in aliases {
                pending.skills.entry(a).or_insert_with(|| dds.clone());
            }
        }
    }

    bridge_poe2_db_aliases(paths, &mut pending);

    let mut dds_set: BTreeSet<String> = BTreeSet::new();
    for (d, _, _) in pending.bases.values() {
        dds_set.insert(d.clone());
    }
    for (d, _, _) in pending.base_ids.values() {
        dds_set.insert(d.clone());
    }
    for (d, _, _) in pending.uniques.values() {
        dds_set.insert(d.clone());
    }
    for d in pending.skills.values() {
        dds_set.insert(d.clone());
    }
    for (d, _) in pending.supports.values() {
        dds_set.insert(d.clone());
    }
    for d in pending.runes.values() {
        dds_set.insert(d.clone());
    }

    let dds_list: Vec<String> = dds_set.into_iter().collect();
    let (resolved, decode_stats) =
        extract_dds_icons_parallel(&archive, &dds_list, &out_dir, options.force)?;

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
        bundle_files_indexed: archive.len(),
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
